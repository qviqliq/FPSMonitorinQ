//! FPSMonitorinQ: понятный оверлей поверх игр.

#![windows_subsystem = "windows"]
// Имя программы пишется так: FPSMonitorinQ.
#![allow(non_snake_case)]

mod autostart;
mod demo;
mod etw;
mod hotkeys;
mod options;
mod overlay;
mod paint;
mod sensors;
mod settings;
mod stats;
mod updates;

use std::cell::RefCell;
use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{w, Result, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use etw::Trust;
use hotkeys::{Hotkey, ACTIONS};
use overlay::{Overlay, View};
use paint::{pcwstr, wide};
use settings::Settings;
use stats::{FrameStats, Hardware};
use updates::{Updates, Version};

const NAME: PCWSTR = w!("FPSMonitorinQ");
const TRAY: u32 = WM_APP + 1;


const CMD_TOGGLE: usize = 1;
const CMD_MODE: usize = 2;
const CMD_CORNER_NEXT: usize = 3;
const CMD_SETTINGS: usize = 4;
const CMD_EXIT: usize = 5;



#[derive(Default)]
struct Args {
    demo: bool,
    /// Сразу открыть настройки.
    settings: bool,
    /// Нас уже перезапустили с правами администратора, второй раз не пробуем.
    elevated: bool,
    log: Option<String>,
    exit_after: Option<u64>,
}

impl Args {
    fn parse(mut args: impl Iterator<Item = String>) -> Self {
        let mut out = Args::default();
        while let Some(a) = args.next() {
            match a.as_str() {
                "--demo" => out.demo = true,
                "--settings" => out.settings = true,
                "--elevated" => out.elevated = true,
                "--log" => out.log = args.next(),
                "--exit-after" => out.exit_after = args.next().and_then(|v| v.parse().ok()),
                _ => {}
            }
        }
        out
    }
}

enum Source {
    Live(etw::Session),
    Demo,
    /// Сессию остановили снаружи; скоро попробуем начать новую.
    Lost,
    /// Windows не дала доступ к событиям; железо при этом показываем.
    Unavailable(&'static str),
}

/// Активное окно, за которым следим.
#[derive(Clone, Copy, Default)]
struct Target {
    pid: u32,
    window: HWND,
    /// Рабочий стол, Пуск, поиск: это никогда не игра.
    shell: bool,
    /// Занимает весь монитор, как обычно делают игры.
    fullscreen: bool,
    /// Когда на него переключились.
    since: i64,
}

impl Target {
    /// Кадров нет, но это та самая игра `playing`: она замерла или грузится, и ждать игру
    /// незачем. Обычное окно через 10 секунд тишины игрой уже не считаем.
    fn has_frozen(&self, playing: u32, quiet: Duration) -> bool {
        self.pid != 0 && self.pid == playing && (self.fullscreen || quiet < Duration::from_secs(10))
    }
}

const SHELL: [&str; 4] = ["explorer", "SearchHost", "StartMenuExperienceHost", "ShellExperienceHost"];

struct App {
    window: HWND,
    source: Source,
    hardware: Arc<sensors::Shared>,
    overlay: Overlay,
    settings: Settings,
    /// Окно настроек, пока оно открыто.
    options: Option<options::Window>,
    visible: bool,
    target: Target,
    /// Последнее окно, которое не рабочий стол: его держим, пока открыты настройки.
    game: Target,
    /// Последнее окно, где были кадры, и когда мы их видели.
    playing: Target,
    played: Instant,
    /// До этого момента Windows уже отдала нам все кадры.
    flushed: i64,
    restarted: Option<Instant>,
    /// Файл настроек не записался.
    save_failed: bool,
    /// Windows не дала изменить автозапуск.
    autostart_failed: bool,
    updates: Updates,
    /// Действия, чьи сочетания Windows нам отдала: остальные заняты другой программой.
    hotkeys: Vec<usize>,
    icon: HICON,
    log: Option<File>,
    started: Instant,
    next_log: Instant,
    exit_after: Option<Duration>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Окно может получить сообщение, пока мы уже в `App` (так делает сама Windows).
/// Такие вложенные вызовы безопасно пропустить: следующий тик всё обновит.
fn with_app(f: impl FnOnce(&mut App)) {
    APP.with(|cell| {
        if let Ok(mut app) = cell.try_borrow_mut() {
            if let Some(app) = app.as_mut() {
                f(app);
            }
        }
    });
}

fn main() {
    if let Err(e) = run() {
        message(&format!("Не удалось запустить FPSMonitorinQ.\n\n{}", e.message()), MB_ICONERROR);
    }
}

fn message(text: &str, icon: MESSAGEBOX_STYLE) {
    unsafe { MessageBoxW(None, pcwstr(&wide(text)), NAME, MB_OK | icon) };
}

fn run() -> Result<()> {
    let args = Args::parse(std::env::args().skip(1));
    unsafe {
        // Нужно диктору: иначе Windows спрашивала бы об окне из чужого потока.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Вторая копия отобрала бы сессию у первой, поэтому проверяем до захвата кадров.
    // Режим примера кадры не считает, и ему можно работать рядом.
    let mutex = if args.demo { Some(HANDLE::default()) } else { only_copy()? };
    let Some(mutex) = mutex else {
        message(
            "FPSMonitorinQ уже запущен.\n\nЕго значок возле часов, возможно, под стрелкой «^». Закрыть: правый клик по значку, «Выход».",
            MB_ICONINFORMATION,
        );
        return Ok(());
    };

    let source = if args.demo {
        Source::Demo
    } else {
        match etw::Session::start() {
            Ok(session) => Source::Live(session),
            Err(etw::Error::AccessDenied) if args.elevated => Source::Unavailable("Windows не даёт считать кадры"),
            Err(etw::Error::AccessDenied) => {
                unsafe { CloseHandle(mutex)? };
                if restart_as_admin() || only_copy()?.is_none() {
                    return Ok(());
                }
                Source::Unavailable("Нужен запуск от администратора")
            }
            Err(etw::Error::Windows(code)) => {
                message(
                    &format!("Windows не дала считать кадры (ошибка {}).\nНагрузка на железо будет видна, FPS — нет.", code.0),
                    MB_ICONWARNING,
                );
                Source::Unavailable("Счётчик кадров недоступен")
            }
        }
    };

    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: w!("FpsMonitorOverlay"),
            ..Default::default()
        };
        RegisterClassW(&class);
        // Поверх всего, без фокуса и «прозрачно» для мыши: клики уходят в игру.
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.lpszClassName,
            NAME,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )?;

        let icon = load_icon(SM_CXSMICON, GetDpiForSystem());

        let now = Instant::now();
        let mut app = App {
            window,
            source,
            hardware: sensors::spawn(),
            overlay: Overlay::new()?,
            settings: Settings::load(),
            options: None,
            visible: true,
            target: Default::default(),
            game: Default::default(),
            playing: Default::default(),
            played: now,
            flushed: 0,
            restarted: None,
            save_failed: false,
            autostart_failed: false,
            updates: Updates::new(),
            hotkeys: Vec::new(),
            icon,
            // Только новый файл: с правами администратора чужой затирать нельзя.
            log: args.log.and_then(|p| File::create_new(p).ok()),
            started: now,
            next_log: now,
            exit_after: args.exit_after.map(Duration::from_secs),
        };
        app.register_hotkeys();
        app.tray(NIM_ADD, Some(app.greeting()));
        SetTimer(window, 1, app.settings.refresh_ms, None);
        // Обычный Проводник должен достучаться до нас, даже если мы запущены от администратора.
        let _ = ChangeWindowMessageFilterEx(window, taskbar_created(), MSGFLT_ALLOW, None);
        APP.with(|cell| *cell.borrow_mut() = Some(app));
        with_app(App::tick);
        if args.settings {
            options::open();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // Drop сессии останавливает захват кадров в Windows.
        if let Some(app) = APP.with(|cell| cell.borrow_mut().take()) {
            app.tray(NIM_DELETE, None);
        }
    }
    Ok(())
}

/// Замок «программа запущена», он держится до выхода. `None` — его уже держит другая копия.
fn only_copy() -> Result<Option<HANDLE>> {
    unsafe {
        // Имя осталось от прежнего названия: по нему узнаём и старые версии.
        match CreateMutexW(None, false, w!("FpsMonitorRust")) {
            Ok(mutex) if GetLastError() == ERROR_ALREADY_EXISTS => {
                CloseHandle(mutex)?;
                Ok(None)
            }
            Ok(mutex) => Ok(Some(mutex)),
            // Первая копия запущена от администратора, и нам её замок трогать нельзя.
            Err(e) if e.code() == E_ACCESSDENIED => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Значок программы в том размере, который Windows ждёт при таком масштабе экрана.
fn load_icon(size: SYSTEM_METRICS_INDEX, dpi: u32) -> HICON {
    unsafe {
        let side = GetSystemMetricsForDpi(size, dpi);
        GetModuleHandleW(None)
            .and_then(|exe| LoadImageW(exe, PCWSTR(1 as *const u16), IMAGE_ICON, side, side, LR_DEFAULTCOLOR))
            .map(|icon| HICON(icon.0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
    }
}

fn restart_as_admin() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = std::env::args().skip(1).chain(["--elevated".into()]).map(|a| quote(&a)).collect();
    let (exe, args) = (wide(&exe.to_string_lossy()), wide(&args.join(" ")));
    let code = unsafe { ShellExecuteW(None, w!("runas"), pcwstr(&exe), pcwstr(&args), None, SW_SHOWNORMAL) };
    code.0 as isize > 32
}

/// Косую черту перед закрывающей кавычкой Windows поняла бы как «кавычка внутри».
fn quote(arg: &str) -> String {
    let tail = arg.len() - arg.trim_end_matches('\\').len();
    format!("\"{arg}{}\"", "\\".repeat(tail))
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => with_app(App::tick),
        WM_HOTKEY => command(window, wparam.0),
        TRAY => match lparam.0 as u32 {
            WM_LBUTTONUP | NIN_BALLOONUSERCLICK => options::open(),
            WM_RBUTTONUP => menu(window),
            _ => {}
        },
        WM_DESTROY => PostQuitMessage(0),
        // Проводник перезапустился и забыл все значки: без этого программой не управлять.
        _ if msg == taskbar_created() => with_app(|app| app.tray(NIM_ADD, None)),
        _ => return DefWindowProcW(window, msg, wparam, lparam),
    }
    LRESULT(0)
}

fn taskbar_created() -> u32 {
    thread_local!(static ID: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    ID.with(|id| *id)
}

fn command(window: HWND, id: usize) {
    match id {
        CMD_EXIT => unsafe {
            let _ = DestroyWindow(window);
        },
        CMD_SETTINGS => options::open(),
        CMD_TOGGLE => with_app(|app| {
            app.visible = !app.visible;
            app.tick();
        }),
        _ => with_app(|app| {
            let mut s = app.settings;
            match id {
                CMD_MODE => s.compact = !s.compact,
                CMD_CORNER_NEXT => s.corner = s.corner.next(),
                _ => return,
            }
            app.apply(s, true);
        }),
    }
}

fn menu(window: HWND) {
    let mut state = None;
    with_app(|app| {
        let keys: Vec<_> = ACTIONS.iter().filter_map(|a| Some((a.command, app.hotkey(a.command)?))).collect();
        state = Some((app.settings.compact, app.visible, keys));
    });
    let Some((compact, visible, keys)) = state else { return };

    let build = || -> Result<HMENU> {
        unsafe {
            let menu = CreatePopupMenu()?;
            let add = |id: usize, text: &str, checked: bool| {
                let key = keys.iter().find(|(command, _)| *command == id);
                let text = key.map_or(text.to_string(), |(_, key)| format!("{text}\t{key}"));
                AppendMenuW(menu, if checked { MF_CHECKED } else { MF_STRING }, id, pcwstr(&wide(&text)))
            };
            add(CMD_SETTINGS, "Настройки…", false)?;
            add(CMD_TOGGLE, if visible { "Скрыть" } else { "Показать" }, false)?;
            add(CMD_MODE, "Компактная строка", compact)?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            add(CMD_EXIT, "Выход", false)?;
            SetMenuDefaultItem(menu, CMD_SETTINGS as u32, 0)?;
            Ok(menu)
        }
    };
    let Ok(menu) = build() else { return };
    let chosen = unsafe {
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Без этого меню не закроется по клику мимо него.
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, 0, window, None);
        let _ = DestroyMenu(menu);
        chosen.0
    };
    if chosen > 0 {
        command(window, chosen as usize);
    }
}

impl App {
    /// Принимает новые настройки и, если просят, сразу пишет их в файл.
    fn apply(&mut self, mut settings: Settings, save: bool) {
        if settings.autostart != self.settings.autostart {
            self.autostart_failed = autostart::set(settings.autostart).is_err();
            if self.autostart_failed {
                settings.autostart = self.settings.autostart;
            }
        }
        if settings.refresh_ms != self.settings.refresh_ms {
            unsafe { SetTimer(self.window, 1, settings.refresh_ms, None) };
        }
        let new_keys = settings.keys != self.settings.keys;
        self.settings = settings;
        if new_keys {
            self.register_hotkeys();
        }
        if save {
            self.save();
        }
        self.tick();
    }

    fn save(&mut self) {
        self.save_failed = !self.settings.save();
    }

    /// Сочетание клавиш для команды, если его не заняла другая программа.
    fn hotkey(&self, command: usize) -> Option<Hotkey> {
        let i = ACTIONS.iter().position(|a| a.command == command)?;
        self.settings.keys[i].filter(|_| self.hotkeys.contains(&command))
    }

    fn register_hotkeys(&mut self) {
        self.release_hotkeys();
        self.hotkeys.clear();
        for (action, key) in ACTIONS.iter().zip(self.settings.keys) {
            if key.is_some_and(|key| self.claim(action.command, key)) {
                self.hotkeys.push(action.command);
            }
        }
    }

    /// Отдаёт клавиши Windows, чтобы их можно было нажать в окне настроек как обычные.
    fn release_hotkeys(&self) {
        for action in &ACTIONS {
            unsafe {
                let _ = UnregisterHotKey(self.window, action.command as i32);
            }
        }
    }

    fn claim(&self, command: usize, key: Hotkey) -> bool {
        let mut modifiers = MOD_NOREPEAT;
        for (on, modifier) in [(key.ctrl, MOD_CONTROL), (key.alt, MOD_ALT), (key.shift, MOD_SHIFT)] {
            if on {
                modifiers |= modifier;
            }
        }
        unsafe { RegisterHotKey(self.window, command as i32, modifiers, key.key as u32) }.is_ok()
    }

    /// Можно ли назначить сочетание действию номер `index`. Если нет — почему.
    /// Вызывать, пока свои клавиши отданы.
    fn refuse_key(&self, index: usize, key: Hotkey) -> Option<String> {
        let mut others = ACTIONS.iter().zip(self.settings.keys).enumerate();
        if let Some((_, (action, _))) = others.find(|(i, (_, other))| *i != index && *other == Some(key)) {
            return Some(format!("{key} уже стоит на «{}»", action.label));
        }
        if !self.claim(ACTIONS[index].command, key) {
            return Some(format!("{key} занято другой программой, выберите другое"));
        }
        self.release_hotkeys();
        None
    }

    fn greeting(&self) -> (String, String) {
        let toggle = self.hotkey(CMD_TOGGLE).map_or(String::new(), |key| format!("{key} — скрыть или показать. "));
        ("FPSMonitorinQ запущен".into(), format!("{toggle}Настройки: клик по этому значку."))
    }

    fn announce(&self, version: Version) {
        let title = format!("Вышла версия {version}");
        self.tray(NIM_MODIFY, Some((title, "Нажмите, чтобы открыть настройки: там её можно поставить.".into())));
    }

    /// Значок у часов и, если есть что сказать, уведомление: заголовок и текст.
    fn tray(&self, action: NOTIFY_ICON_MESSAGE, news: Option<(String, String)>) {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: self.icon,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        copy(&mut data.szTip, "FPSMonitorinQ");
        if let Some((title, text)) = news {
            data.uFlags |= NIF_INFO;
            copy(&mut data.szInfoTitle, &title);
            copy(&mut data.szInfo, &text);
        }
        unsafe {
            let _ = Shell_NotifyIconW(action, &data);
        }
    }

    /// Если сессию остановили (так делает и копия программы у другого пользователя),
    /// начинаем новую, но не чаще раза в минуту: иначе две копии отбирали бы её друг у друга.
    fn keep_session(&mut self) {
        match &self.source {
            Source::Live(session) if session.ended() => {}
            Source::Lost => {}
            _ => return,
        }
        self.source = Source::Lost;
        if self.restarted.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            self.restarted = Some(Instant::now());
            if let Ok(session) = etw::Session::start() {
                self.source = Source::Live(session);
            }
        }
    }

    fn frames_of(&self, target: Target) -> Option<FrameStats> {
        let Source::Live(session) = &self.source else { return None };
        if target.shell {
            return None;
        }
        // Окну на весь экран верим сразу, остальные должны рисовать непрерывно.
        let trust = match target.fullscreen {
            true if target.pid == self.playing.pid => Trust::Game,
            true => Trust::Screen,
            false => Trust::Window,
        };
        session.frames(target.pid, self.flushed, target.since, trust)
    }

    /// Игра на весь экран осталась на другом мониторе, пока щёлкают по чему-то ещё.
    fn playing_beside(&self, target: Target) -> bool {
        let monitor = |t: Target| unsafe { MonitorFromWindow(t.window, MONITOR_DEFAULTTONEAREST) };
        let game = self.playing;
        game.pid != 0 && game.pid != target.pid && monitor(game) != monitor(target) && unsafe { covers_monitor(game.window) }
    }

    fn tick(&mut self) {
        if self.exit_after.is_some_and(|limit| self.started.elapsed() >= limit) {
            unsafe {
                let _ = PostMessageW(self.window, WM_CLOSE, None, None);
            }
        }
        self.keep_session();
        if let Some(version) = self.updates.tick(self.settings.check_updates) {
            self.announce(version);
        }
        let now = etw::now();
        if let Some(mut target) = foreground() {
            // Свёрнутая игра рисует реже, и после возвращения это не должно считаться просадкой.
            target.since = if target.pid == self.target.pid { self.target.since } else { now };
            if !target.shell {
                self.game = target;
            }
            self.target = target;
        }
        let configuring = self.options.as_ref().is_some_and(options::Window::in_use);
        // К настройкам идут через панель задач, но настраивают-то вид в игре.
        let mut target = if configuring { self.game } else { self.target };
        let mut frames = self.frames_of(target);
        if (frames.is_none() || !target.fullscreen) && self.playing_beside(target) {
            if let Some(f) = self.frames_of(self.playing) {
                (target, frames) = (self.playing, Some(f));
            }
        }
        if frames.is_some() {
            (self.playing, self.played) = (target, Instant::now());
        }
        let hw = self.hardware.latest();
        let Target { pid, window: game, .. } = target;
        self.hardware.game.store(pid, Ordering::Relaxed);

        let mut problem = match &self.source {
            Source::Live(_) | Source::Demo => None,
            Source::Lost => Some("Счётчик кадров прервали"),
            Source::Unavailable(why) => Some(*why),
        };
        let counting = problem.is_none();
        if counting && frames.is_none() && target.has_frozen(self.playing.pid, self.played.elapsed()) {
            problem = Some("Новых кадров нет");
        }
        self.write_log(&hw, frames.as_ref(), problem);

        // Без игры настраивать вид не на чем, поэтому в настройках показываем пример.
        let sample = frames.is_none() && (configuring || matches!(self.source, Source::Demo));
        if sample {
            frames = Some(demo::stats_at(now, 144.0, false));
        }
        let hint = match (&frames, problem) {
            (Some(f), _) => stats::hint(f, &hw, refresh_rate(game)),
            (None, Some(why)) => why,
            (None, None) => "Откройте игру: FPS появится сам",
        };
        let title = match &frames {
            Some(_) if sample => "Пример, не игра".into(),
            Some(_) => title(game, pid),
            None if !counting => "FPS недоступен".into(),
            None if problem.is_some() => title(game, pid),
            None => "Жду игру".into(),
        };
        let shown = self.visible && (frames.is_some() || problem.is_some() || !self.settings.only_in_game);
        let time = unsafe { GetLocalTime() };
        let view = View {
            title,
            frames,
            hw,
            hint: hint.into(),
            sample,
            problem: problem.is_some(),
            clock: format!("{:02}:{:02}", time.wHour, time.wMinute),
            compact: self.settings.compact,
            corner: self.settings.corner,
            show: self.settings.shown(),
            opacity: self.settings.opacity as f32 / 100.0,
        };
        if !shown {
            unsafe {
                let _ = ShowWindow(self.window, SW_HIDE);
            }
        } else if let Err(e) = self.draw(&view, target) {
            // Например, драйвер перезапустился: рисуем заново с чистого листа.
            if let Ok(overlay) = Overlay::new() {
                self.overlay = overlay;
            }
            if let Some(log) = &mut self.log {
                let _ = writeln!(log, "# ошибка рисования: {e}");
            }
        }
        self.refresh_options();
        // Просим Windows отдать накопленное к следующему тику.
        if let Source::Live(session) = &self.source {
            self.flushed = etw::now();
            session.refresh();
        }
    }

    fn draw(&mut self, view: &View, target: Target) -> Result<()> {
        unsafe {
            // Оверлей живёт на том же мониторе, что и игра.
            let monitor = MonitorFromWindow(target.window, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(monitor, &mut info);
            let (mut dpi, mut dpi_y) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
            let dpi = dpi as f32 / 96.0;
            let scale = dpi * self.settings.size as f32 / 100.0;

            // В обычном окне не накрываем панель задач: там часы и наш собственный значок.
            let area = if target.fullscreen { info.rcMonitor } else { info.rcWork };
            let limit = ((area.right - area.left).max(200), (area.bottom - area.top).max(200));
            let (dc, w, h) = self.overlay.render(view, scale, limit)?;
            let at = POINT {
                x: if view.corner.at_right() { area.right - w } else { area.left },
                y: if view.corner.at_bottom() { area.bottom - h } else { area.top },
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            UpdateLayeredWindow(
                self.window,
                None,
                Some(&at),
                Some(&SIZE { cx: w, cy: h }),
                dc,
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
            // Игра без рамки тоже бывает «поверх всех», поэтому место наверху подтверждаем.
            SetWindowPos(self.window, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW)
        }
    }

    /// Раз в секунду: строка на каждый процесс, который рисует кадры.
    fn write_log(&mut self, hw: &Hardware, shown: Option<&FrameStats>, problem: Option<&str>) {
        let (Some(log), Source::Live(session)) = (&mut self.log, &self.source) else { return };
        if Instant::now() < self.next_log {
            return;
        }
        self.next_log += Duration::from_secs(1);

        let seconds = self.started.elapsed().as_secs();
        let shown = shown.map(|f| (f.fps, stats::verdict(f).1, stats::hint(f, hw, refresh_rate(self.playing.window))));
        let _ = writeln!(
            log,
            "{seconds}s foreground={} fullscreen={} shown={shown:.1?} problem={problem:?} enabled={} overlay={}\n  {:?}\n  {:?}",
            process_name(self.target.pid),
            self.target.fullscreen,
            self.visible,
            overlay_state(self.window),
            hw.cpu,
            hw.gpu,
        );
        for (pid, api, s) in session.everyone(self.flushed) {
            let low = s.low_fps.map_or("-".into(), |v| format!("{v:.1}"));
            let _ = writeln!(
                log,
                "  {} pid={pid} {api:?} fps={:.2} low={low} spread={:.2} hitches={}",
                process_name(pid),
                s.fps,
                s.spread,
                s.hitches
            );
        }
        let _ = log.flush();
    }
}

/// Где оверлей на самом деле, по мнению Windows.
fn overlay_state(window: HWND) -> String {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(window, &mut r);
        let shown = IsWindowVisible(window).as_bool();
        let topmost = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
        format!("visible:{shown} topmost:{topmost} {}x{}@{},{}", r.right - r.left, r.bottom - r.top, r.left, r.top)
    }
}

fn copy(to: &mut [u16], text: &str) {
    let last = to.len() - 1;
    for (slot, c) in to[..last].iter_mut().zip(text.encode_utf16()) {
        *slot = c;
    }
}

/// Активное окно и его процесс. `None` — активны мы сами (открыто меню).
fn foreground() -> Option<Target> {
    unsafe {
        let window = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        // Игры из Microsoft Store сидят внутри чужого окна-рамки.
        let name = process_name(pid);
        if name.eq_ignore_ascii_case("ApplicationFrameHost") {
            let mut search = (pid, 0u32);
            let _ = EnumChildWindows(window, Some(other_process), LPARAM(&mut search as *mut _ as isize));
            if search.1 != 0 {
                pid = search.1;
            }
        }
        let shell = SHELL.iter().any(|s| name.eq_ignore_ascii_case(s));
        Some(Target { pid, window, shell, fullscreen: covers_monitor(window), since: 0 })
    }
}

/// Частота монитора, на котором открыто окно, Гц.
fn refresh_rate(window: HWND) -> Option<f32> {
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY);
        // MONITORINFOEXW начинается с MONITORINFO, размер выше говорит, что место есть.
        if !GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return None;
        }
        let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        let known = EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool();
        // 0 и 1 значат «по умолчанию», а не герцы.
        Some(mode.dmDisplayFrequency as f32).filter(|hz| known && *hz > 1.0)
    }
}

/// Развёрнутое окно с заголовком не в счёт: это обычная программа.
unsafe fn covers_monitor(window: HWND) -> bool {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let mut r = RECT::default();
    let known = GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
        && GetWindowRect(window, &mut r).is_ok();
    let m = info.rcMonitor;
    known
        && !IsZoomed(window).as_bool()
        && r.left <= m.left
        && r.top <= m.top
        && r.right >= m.right
        && r.bottom >= m.bottom
}

unsafe extern "system" fn other_process(child: HWND, search: LPARAM) -> BOOL {
    let search = &mut *(search.0 as *mut (u32, u32));
    let mut pid = 0;
    GetWindowThreadProcessId(child, Some(&mut pid));
    if pid != 0 && pid != search.0 {
        search.1 = pid;
        return false.into();
    }
    true.into()
}

fn title(window: HWND, pid: u32) -> String {
    let mut buffer = [0u16; 128];
    let len = unsafe { GetWindowTextW(window, &mut buffer) } as usize;
    let text = String::from_utf16_lossy(&buffer[..len]).trim().to_string();
    if text.is_empty() {
        process_name(pid)
    } else {
        text
    }
}

fn process_name(pid: u32) -> String {
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return format!("процесс {pid}");
        };
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        if ok.is_err() {
            return format!("процесс {pid}");
        }
    }
    let path = String::from_utf16_lossy(&buffer[..len as usize]);
    let file = path.rsplit('\\').next().unwrap_or_default();
    file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_game_is_not_forgotten() {
        let window = Target { pid: 7, ..Default::default() };
        let screen = Target { fullscreen: true, ..window };
        let (soon, late) = (Duration::from_secs(3), Duration::from_secs(60));
        assert!(window.has_frozen(7, soon) && !window.has_frozen(7, late));
        assert!(screen.has_frozen(7, late), "долгая загрузка на весь экран");
        assert!(!screen.has_frozen(8, soon), "играли в другую игру");
        assert!(!Target::default().has_frozen(0, soon), "игры ещё не было");
    }

    #[test]
    fn arguments_survive_the_restart() {
        assert_eq!(quote(r"D:\logs\"), r#""D:\logs\\""#);
        assert_eq!(quote("--demo"), r#""--demo""#);
        let args = Args::parse(["--log", "a b.txt", "--exit-after", "5", "--elevated"].into_iter().map(String::from));
        assert!(args.elevated && !args.demo);
        assert_eq!((args.log.as_deref(), args.exit_after), (Some("a b.txt"), Some(5)));
    }

    #[test]
    fn monitor_reports_its_refresh_rate() {
        let hz = refresh_rate(HWND::default());
        println!("частота монитора: {hz:?}");
        assert!(hz.is_none_or(|hz| (20.0..1000.0).contains(&hz)));
    }
}