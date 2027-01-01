//! Окно настроек. Любое изменение сразу видно на оверлее, кнопки «ОК» нет.

mod access;
mod controls;

use std::sync::Once;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::autostart;
use crate::hotkeys::{self, Hotkey, Pressed, ACTIONS};
use crate::paint::*;
use crate::settings::{Item, Settings, ITEMS, OPACITY, SIZE};
use crate::stats::{Hardware, TempSensor};
use crate::updates;
use crate::{with_app, App};
use access::News;
use controls::*;

/// Сообщение самому себе: рассказать новость диктору, когда `App` освободится.
const TELL: u32 = WM_APP + 1;

/// Есть ли на этом компьютере такие данные.
fn available(item: Item, hw: &Hardware) -> bool {
    if !hw.ready() {
        return true; // датчики ещё запускаются
    }
    let gpu = hw.gpu.as_ref();
    match item {
        Item::GpuLoad => gpu.is_some_and(|g| g.load.is_some()),
        Item::GpuMemory => gpu.is_some_and(|g| g.mem_used.is_some()),
        Item::GpuTemp => gpu.is_some_and(|g| g.temp.is_some()),
        Item::GpuClock => gpu.is_some_and(|g| g.clock_mhz.is_some()),
        Item::GpuPower => gpu.is_some_and(|g| g.power_w.or(g.power_share).is_some()),
        Item::GpuFan => gpu.is_some_and(|g| g.fan_rpm.or(g.fan_share).is_some()),
        Item::CpuTemp => hw.cpu.temp.is_some(),
        Item::CpuPower => hw.cpu.power_w.is_some(),
        Item::CpuClock => hw.cpu.clock_mhz.is_some(),
        Item::CpuCore => hw.cpu.core_load.is_some(),
        _ => true,
    }
}

/// Надпись на кнопке сброса, пока его можно отменить.
const UNDO: &str = "Вернуть как было";

/// Что с элементом делает мышь.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Touch {
    #[default]
    None,
    Hover,
    Pressed,
}

fn check(p: &Painter, x: f32, y: f32, on: bool) -> Result<()> {
    let area = rect(x, y, 16.0, 16.0);
    if !on {
        return p.outline(area, 4.0, 1.2, INK_DIM, 0.8);
    }
    p.fill(area, 4.0, ACCENT_FILL, 1.0)?;
    p.line(&[(x + 4.0, y + 8.4), (x + 7.0, y + 11.4), (x + 12.2, y + 5.2)], 1.8, ON_ACCENT)
}

fn segment(p: &Painter, area: Rect, text: &str, on: bool, touch: Touch) -> Result<()> {
    button(p, area, text, on, if on { ON_ACCENT } else { INK }, touch)
}

fn button(p: &Painter, area: Rect, text: &str, on: bool, ink: u32, touch: Touch) -> Result<()> {
    let inner = rect(area.x + 1.5, area.y + 1.5, area.w - 3.0, area.h - 3.0);
    let (rgb, alpha) = match (on, touch) {
        (true, Touch::None) => (ACCENT_FILL, 1.0),
        (true, Touch::Hover) => (ACCENT_HOVER, 1.0),
        (true, Touch::Pressed) => (ACCENT_PRESSED, 1.0),
        (false, Touch::None) => (INK, 0.1),
        (false, Touch::Hover) => (INK, 0.22),
        (false, Touch::Pressed) => (INK, 0.04),
    };
    p.fill(inner, 6.0, rgb, alpha)?;
    let y = area.y + area.h / 2.0 - 8.5;
    p.text(text, Font::Small, Align::Center, rect(area.x, y, area.w, 18.0), ink)
}

fn slider(p: &Painter, area: Rect, (min, max): (u32, u32), value: u32) -> Result<()> {
    let part = (value.clamp(min, max) - min) as f32 / (max - min) as f32;
    let (x, y) = (area.x + KNOB + part * (area.w - 2.0 * KNOB), area.y + area.h / 2.0);
    p.fill(rect(area.x, y - 2.0, area.w, 4.0), 2.0, ACCENT, 0.25)?;
    p.fill(rect(area.x, y - 2.0, x - area.x, 4.0), 2.0, ACCENT, 1.0)?;
    p.fill(rect(x - KNOB, y - KNOB, 2.0 * KNOB, 2.0 * KNOB), KNOB, INK, 1.0)
}

/// Что окну нужно знать о программе, кроме самих настроек.
struct Facts {
    hw: Hardware,
    updates: updates::State,
    save_failed: bool,
    /// Windows не дала включить или выключить автозапуск.
    autostart_failed: bool,
    /// Сочетания, которые Windows нам не отдала.
    taken: [bool; ACTIONS.len()],
    /// Для какого действия ждём новое сочетание.
    asking: Option<usize>,
    /// Почему предыдущее нажатие не подошло.
    complaint: Option<String>,
    /// Ctrl, Alt и Shift, которые держат прямо сейчас.
    held: Hotkey,
    /// Настройки только что сбросили, и их ещё можно вернуть.
    undo: bool,
}

impl Facts {
    fn of(app: &App) -> Self {
        let options = app.options.as_ref();
        Facts {
            hw: app.hardware.latest(),
            updates: app.updates.state(),
            save_failed: app.save_failed,
            autostart_failed: app.autostart_failed,
            taken: std::array::from_fn(|i| app.settings.keys[i].is_some() && app.hotkey(ACTIONS[i].command).is_none()),
            asking: options.and_then(|o| o.asking),
            complaint: options.and_then(|o| o.complaint.clone()),
            held: held(0),
            undo: options.is_some_and(|o| o.undo.is_some()),
        }
    }

    /// Текст пояснения и нужно ли его выделить.
    fn note(&self, note: Note, s: &Settings) -> (String, bool) {
        match note {
            Note::Updates => self.updates.note(),
            Note::Keys => self.about_keys(s),
            // Важнее, чем название видеокарты.
            Note::Gpu if self.save_failed => ("Настройки не сохраняются: нет доступа к папке программы".into(), true),
            Note::Gpu if self.autostart_failed => ("Автозапуск не изменился: нужен запуск от имени администратора".into(), true),
            Note::Gpu => {
                let name = match &self.hw.gpu {
                    Some(gpu) => &gpu.name,
                    None if self.hw.ready() => "не найдена",
                    None => "проверяю…",
                };
                (format!("Видеокарта: {name}"), false)
            }
            Note::Cpu => {
                let (text, bright) = match self.hw.cpu.sensor {
                    TempSensor::Works => ("работает", false),
                    TempSensor::Unknown => ("проверяю…", false),
                    TempSensor::NoDriver => ("нужен бесплатный драйвер PawnIO с сайта pawnio.eu", true),
                    TempSensor::NoAccess => ("нужен запуск от имени администратора", true),
                    TempSensor::Unsupported => ("эта модель пока не поддерживается", true),
                };
                (format!("Датчик процессора: {text}"), bright)
            }
        }
    }

    /// Имя элемента для диктора вместе с тем, что зрячие видят по цвету.
    fn name(&self, control: Control, s: &Settings) -> String {
        let name = control.name(s);
        match control {
            Control::Panel(item) | Control::Line(item) if !available(item, &self.hw) => format!("{name}, нет данных"),
            Control::Key(i) if self.asking == Some(i) => format!("{name}, жду новое сочетание"),
            Control::Key(i) if self.taken[i] => format!("{name}, занято другой программой"),
            Control::Update => format!("{name}: {}", self.updates.action()),
            Control::Reset if self.undo => UNDO.into(),
            _ => name,
        }
    }

    /// Строка рядом с заголовком клавиш: что делать или что не так.
    fn about_keys(&self, s: &Settings) -> (String, bool) {
        if let Some(complaint) = &self.complaint {
            return (complaint.clone(), true);
        }
        if self.asking.is_some() {
            return ("Нажмите новое сочетание. Esc — отмена, Delete — убрать".into(), true);
        }
        let taken = s.keys.iter().zip(self.taken).find(|(_, taken)| *taken).and_then(|(key, _)| *key);
        match taken {
            Some(key) => (format!("{key} занято другой программой, выберите другое"), true),
            None => ("Щёлкните по сочетанию, чтобы его сменить".into(), false),
        }
    }

    fn paint(&self, p: &Painter, s: &Settings, touched: Option<(Control, Touch)>, focus: Option<Control>) -> Result<()> {
        let hw = &self.hw;
        p.fill(rect(0.0, 0.0, WIDTH + 2.0, HEIGHT + 2.0), 0.0, SURFACE, 1.0)?;

        for (_, title, x, y) in groups() {
            p.text(title, Font::Strong, Align::Left, rect(x, y, 120.0, 18.0), INK)?;
            // Ярче тот столбец, который сейчас на экране.
            let ink = |on: bool| if on { INK } else { INK_DIM };
            let font = |on: bool| if on { Font::Strong } else { Font::Small };
            p.text("панель", font(!s.compact), Align::Center, rect(x + COLUMN - 98.0, y, 52.0, 18.0), ink(!s.compact))?;
            p.text("строка", font(s.compact), Align::Center, rect(x + COLUMN - 50.0, y, 52.0, 18.0), ink(s.compact))?;
            p.fill(rect(x, y + 24.0, COLUMN, 1.0), 0.0, INK, 0.14)?;
        }
        let label = |text: &str, y: f32| p.text(text, Font::Strong, Align::Left, rect(RIGHT, y, RIGHT_W, 18.0), INK);
        let value = |text: &str, y: f32| p.text(text, Font::Strong, Align::Right, rect(RIGHT, y, RIGHT_W, 18.0), INK_DIM);
        label("Вид", 20.0)?;
        label("Место на экране", 96.0)?;
        label("Размер", 202.0)?;
        value(&format!("{}%", s.size), 202.0)?;
        label("Непрозрачность фона", 250.0)?;
        value(&format!("{}%", s.opacity), 250.0)?;
        label("Обновлений цифр в секунду", 300.0)?;
        p.fill(SCREEN, 6.0, INK, 0.1)?;
        p.text(s.corner.title(), Font::Small, Align::Left, rect(RIGHT + 126.0, 146.0, 98.0, 18.0), INK)?;

        p.fill(rect(24.0, PROGRAM, WIDTH - 48.0, 1.0), 0.0, INK, 0.14)?;
        p.text("Крестик в этом окне", Font::Strong, Align::Left, rect(288.0, PROGRAM + 18.0, 200.0, 18.0), INK)?;
        p.fill(rect(24.0, KEYS, WIDTH - 48.0, 1.0), 0.0, INK, 0.14)?;
        p.text("Горячие клавиши", Font::Strong, Align::Left, rect(24.0, KEYS + 12.0, 130.0, 18.0), INK)?;
        for note in Note::ALL {
            let (text, bright) = self.note(note, s);
            let align = if note == Note::Keys { Align::Right } else { Align::Left };
            p.text(&text, Font::Small, align, note.area(), if bright { INK } else { INK_DIM })?;
        }

        for (control, area) in layout() {
            let touch = touched.filter(|(c, _)| *c == control).map_or(Touch::None, |(_, touch)| touch);
            if touch != Touch::None && matches!(control.state(s), State::Check(_)) {
                p.fill(area, 5.0, INK, if touch == Touch::Hover { 0.14 } else { 0.05 })?;
            }
            match control {
                Control::Panel(item) => {
                    check(p, area.x + COLUMN - 80.0, area.y + 4.5, s.panel.has(item))?;
                    let info = ITEMS.iter().find(|i| i.item == item).map_or("", |i| i.label);
                    let known = available(item, hw);
                    let text = if known { info.to_string() } else { format!("{info} —") };
                    let area = rect(area.x, area.y + 4.0, COLUMN - 88.0, 18.0);
                    p.text(&text, Font::Small, Align::Left, area, if known { INK } else { INK_DIM })?;
                }
                Control::Line(item) => check(p, area.x + 16.0, area.y + 4.5, s.line.has(item))?,
                Control::Compact(compact) => {
                    let text = if compact { "Строка" } else { "Панель" };
                    segment(p, area, text, s.compact == compact, touch)?;
                }
                Control::Place(corner) => {
                    let on = s.corner == corner;
                    let (w, h) = (area.w - 14.0, area.h - 14.0);
                    p.fill(rect(area.x + 7.0, area.y + 7.0, w, h), 3.0, if on { ACCENT } else { INK }, match touch {
                        _ if on => 1.0,
                        Touch::None => 0.16,
                        Touch::Hover => 0.34,
                        Touch::Pressed => 0.08,
                    })?;
                }
                Control::Size => slider(p, area, SIZE, s.size)?,
                Control::Opacity => slider(p, area, OPACITY, s.opacity)?,
                Control::Refresh(ms) => segment(p, area, &(1000 / ms).to_string(), s.refresh_ms == ms, touch)?,
                Control::OnlyInGame | Control::Autostart | Control::CheckUpdates => {
                    let (on, text) = match control {
                        Control::Autostart => (s.autostart, "Запускать вместе с Windows"),
                        Control::CheckUpdates => (s.check_updates, "Проверять обновления"),
                        _ => (s.only_in_game, "Показывать только в игре"),
                    };
                    check(p, area.x, area.y + 4.5, on)?;
                    p.text(text, Font::Small, Align::Left, rect(area.x + 26.0, area.y + 4.0, 190.0, 18.0), INK)?;
                }
                Control::OnClose(exits) => {
                    let text = if exits { "Закрыть полностью" } else { "Свернуть в трей" };
                    segment(p, area, text, s.close_exits == exits, touch)?;
                }
                // Яркая, только когда есть что ставить.
                Control::Update => segment(p, area, &self.updates.action(), matches!(self.updates, updates::State::Available(_)), touch)?,
                Control::Key(i) => {
                    p.text(ACTIONS[i].label, Font::Small, Align::Left, rect(area.x, area.y - 20.0, area.w, 18.0), INK)?;
                    if self.asking == Some(i) {
                        let held = self.held.to_string();
                        button(p, area, &if held.is_empty() { "Нажмите…".into() } else { format!("{held}…") }, true, ON_ACCENT, touch)?;
                    } else {
                        let text = s.keys[i].map_or("не задано".into(), |key| key.to_string());
                        button(p, area, &text, false, if s.keys[i].is_none() || self.taken[i] { INK_DIM } else { INK }, touch)?;
                    }
                }
                Control::Reset => segment(p, area, if self.undo { UNDO } else { "Сбросить настройки" }, false, touch)?,
            }
            if focus == Some(control) {
                p.outline(rect(area.x + 0.5, area.y + 0.5, area.w - 1.0, area.h - 1.0), 5.0, 1.5, INK, 1.0)?;
            }
        }

        p.fill(rect(24.0, FOOTER, WIDTH - 48.0, 1.0), 0.0, INK, 0.14)
    }
}

fn ask<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    let mut answer = None;
    with_app(|app| answer = app.options.is_some().then(|| f(app)));
    answer
}

/// Открытое окно глазами диктора.
struct ForNarrator;

impl access::Page for ForNarrator {
    fn state(&self, control: Control) -> Option<State> {
        ask(|app| control.state(&app.settings))
    }

    fn name(&self, control: Control) -> Option<String> {
        ask(|app| Facts::of(app).name(control, &app.settings))
    }

    fn note(&self, note: Note) -> Option<String> {
        ask(|app| Facts::of(app).note(note, &app.settings).0)
    }

    fn focused(&self) -> Option<Control> {
        ask(|app| app.options.as_ref().filter(|o| o.in_use()).and_then(|o| o.focus)).flatten()
    }

    fn focus(&self, control: Control) {
        let window = ask(|app| {
            app.focus_on(control);
            app.options.as_ref().map(|o| o.handle)
        });
        if let Some(window) = window.flatten() {
            let _ = unsafe { SetForegroundWindow(window) };
        }
    }

    fn press(&self, control: Control) {
        ask(|app| {
            app.stop_asking();
            app.press(control, None);
        });
    }

    fn set_value(&self, control: Control, value: u32) {
        ask(|app| {
            let mut s = app.settings;
            control.set(&mut s, value);
            app.change(s, true);
        });
    }

    fn to_screen(&self, window: HWND, area: Rect) -> (f64, f64, f64, f64) {
        let scale = scale_of(window);
        let mut corner = POINT::default();
        let _ = unsafe { ClientToScreen(window, &mut corner) };
        let size = |v: f32| (v * scale) as f64;
        (corner.x as f64 + size(area.x), corner.y as f64 + size(area.y), size(area.w), size(area.h))
    }

    fn from_screen(&self, window: HWND, x: f64, y: f64) -> (f32, f32) {
        let scale = scale_of(window);
        let mut corner = POINT::default();
        let _ = unsafe { ClientToScreen(window, &mut corner) };
        ((x as f32 - corner.x as f32) / scale, (y as f32 - corner.y as f32) / scale)
    }
}

/// Нажатая клавиша вместе с Ctrl, Alt и Shift, которые держат в этот момент.
fn held(key: u16) -> Hotkey {
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0 as i32) } < 0;
    Hotkey { ctrl: down(VK_CONTROL), alt: down(VK_MENU), shift: down(VK_SHIFT), key }
}

impl App {
    /// Начинает ждать новое сочетание для действия.
    fn ask_key(&mut self, index: usize) {
        self.release_hotkeys();
        if let Some(o) = &mut self.options {
            (o.asking, o.complaint) = (Some(index), None);
        }
        self.repaint_options();
        self.tell(News::Keys);
    }

    fn stop_asking(&mut self) {
        let Some(o) = &mut self.options else { return };
        if o.asking.take().is_some() {
            o.complaint = None;
            self.register_hotkeys();
            self.repaint_options();
        }
    }

    /// Нажатие, пока ждём сочетание для действия `index`.
    fn answer_key(&mut self, index: usize, pressed: Hotkey) {
        let mut s = self.settings;
        let complaint = match hotkeys::read(pressed) {
            Pressed::Wait => return self.repaint_options(),
            Pressed::Cancel => return self.stop_asking(),
            Pressed::Clear => {
                s.keys[index] = None;
                None
            }
            Pressed::Take(key) => {
                s.keys[index] = Some(key);
                self.refuse_key(index, key)
            }
            Pressed::Refuse(why) => Some(why.into()),
        };
        if complaint.is_some() {
            if let Some(o) = &mut self.options {
                o.complaint = complaint;
            }
            self.tell(News::Keys);
            return self.repaint_options();
        }
        self.stop_asking();
        self.change(s, true);
        self.tell(News::Changed);
    }

    /// Новые настройки из окна. После них отменить прошлый сброс уже нельзя.
    fn change(&mut self, s: Settings, save: bool) {
        if s == self.settings {
            return;
        }
        if let Some(o) = &mut self.options {
            o.undo = None;
        }
        self.apply(s, save);
    }

    /// Сбрасывает настройки, а повторное нажатие возвращает их обратно.
    fn reset(&mut self) {
        let Some(o) = &mut self.options else { return };
        let next = match o.undo.take() {
            Some(old) => old,
            None => {
                o.undo = Some(self.settings).filter(|s| *s != Settings::default());
                Settings::default()
            }
        };
        self.apply(next, true);
    }

    /// Нажатие на элемент мышью в точке `x`, клавишей или диктором.
    fn press(&mut self, control: Control, x: Option<f32>) {
        match control {
            Control::Key(i) => self.ask_key(i),
            Control::Update => {
                self.updates.press();
                self.refresh_options();
            }
            Control::Reset => self.reset(),
            _ => {
                let mut s = self.settings;
                control.press(&mut s, x);
                // Ползунок пишем в файл, когда его отпустят.
                self.change(s, !(control.is_slider() && x.is_some()));
            }
        }
    }

    fn focus_on(&mut self, control: Control) {
        if let Some(o) = &mut self.options {
            o.focus = Some(control);
        }
        self.repaint_options();
        self.tell(News::Focus);
    }

    /// Клавиша в окне, когда новое сочетание не ждём.
    fn key(&mut self, key: VIRTUAL_KEY, repeated: bool) {
        let Some(focus) = self.options.as_ref().map(|o| o.focus) else { return };
        let way = match key {
            VK_LEFT => Some((-1.0, 0.0)),
            VK_RIGHT => Some((1.0, 0.0)),
            VK_UP => Some((0.0, -1.0)),
            VK_DOWN => Some((0.0, 1.0)),
            _ => None,
        };
        let mut s = self.settings;
        match focus {
            _ if key == VK_TAB => self.focus_on(tab(focus, unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0, &s)),
            Some(control) if control.slide(&mut s, key) => {
                self.change(s, true);
                self.tell(News::Changed);
            }
            Some(control) if matches!(key, VK_SPACE | VK_RETURN) && !repeated => {
                self.press(control, None);
                if !matches!(control, Control::Key(_)) {
                    self.tell(News::Changed);
                }
            }
            Some(control) => {
                if let Some(way) = way {
                    self.focus_on(control.step(way));
                }
            }
            None if way.is_some() => self.focus_on(tab(None, false, &s)),
            None => {}
        }
    }

    fn tell(&self, news: News) {
        if let Some(o) = &self.options {
            unsafe {
                let _ = PostMessageW(o.handle, TELL, WPARAM(news as usize), None);
            }
        }
    }

    /// Показывает в окне свежие данные.
    pub fn refresh_options(&mut self) {
        let (note, _) = self.updates.state().note();
        let Some(o) = &mut self.options else { return };
        if o.update_note != note {
            o.update_note = note;
            self.tell(News::Updates);
        }
        self.repaint_options();
    }

    fn repaint_options(&self) {
        if let Some(o) = &self.options {
            unsafe {
                let _ = InvalidateRect(o.handle, None, false);
            }
        }
    }
}

pub struct Window {
    pub handle: HWND,
    painter: Painter,
    hover: Option<Control>,
    /// Рамку показываем только тем, кто ходит по окну клавишами.
    focus: Option<Control>,
    /// Элемент, на котором держат кнопку мыши.
    pressed: Option<Control>,
    /// Ползунок, который сейчас тянут.
    drag: Option<Control>,
    /// Ждём новое сочетание для действия с этим номером.
    asking: Option<usize>,
    complaint: Option<String>,
    /// Настройки до сброса, пока их можно вернуть.
    undo: Option<Settings>,
    /// Последнее, что сказали об обновлении.
    update_note: String,
    icons: [HICON; 2],
}

impl Drop for Window {
    fn drop(&mut self) {
        for icon in self.icons {
            unsafe {
                let _ = DestroyIcon(icon);
            }
        }
    }
}

impl Window {
    /// С окном работают прямо сейчас, а не свернули и ушли в игру.
    pub fn in_use(&self) -> bool {
        unsafe { GetForegroundWindow() == self.handle }
    }
}

/// Открывает окно или поднимает уже открытое.
pub fn open() {
    let mut existing = None;
    with_app(|app| {
        existing = app.options.as_ref().map(|o| o.handle);
        // Настраивать спрятанное бессмысленно.
        app.visible = true;
    });
    if let Some(window) = existing {
        unsafe {
            let _ = ShowWindow(window, SW_RESTORE);
            let _ = SetForegroundWindow(window);
        }
        return;
    }
    // Автозапуск могли поменять установщик или Планировщик заданий.
    let autostart = autostart::enabled();
    with_app(|app| (app.settings.autostart, app.autostart_failed) = (autostart, false));
    if let Err(e) = create() {
        crate::message(&format!("Не удалось открыть настройки.\n\n{}", e.message()), MB_ICONERROR);
    }
}

/// Масштаб по размеру окна, а не по монитору: на маленьком экране окно меньше обычного.
fn scale_of(window: HWND) -> f32 {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(window, &mut client) };
    (client.right as f32 / WIDTH).min(client.bottom as f32 / HEIGHT).max(0.1)
}

/// Левый край окна: по центру, но не под оверлеем `overlay`, иначе подписей не прочесть.
fn left_edge(area: (i32, i32), width: i32, overlay: Option<(i32, i32)>) -> i32 {
    const GAP: i32 = 12;
    let center = (area.0 + area.1 - width) / 2;
    let left = match overlay {
        Some((from, to)) if from + to < area.0 + area.1 => center.max(to + GAP),
        Some((from, _)) => center.min(from - GAP - width),
        None => center,
    };
    left.min(area.1 - width).max(area.0)
}

fn create() -> Result<()> {
    const CLASS: PCWSTR = w!("FpsMonitorSettings");
    static REGISTER: Once = Once::new();
    let painter = Painter::new()?;
    unsafe {
        let instance = GetModuleHandleW(None)?;
        REGISTER.call_once(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: CreateSolidBrush(COLORREF(SURFACE)),
                ..Default::default()
            });
        });

        // Открываемся на том мониторе, где сейчас мышь.
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        let monitor = MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut frame = RECT::default();
        AdjustWindowRectExForDpi(&mut frame, style, false, WINDOW_EX_STYLE(0), dpi)?;
        let (frame_w, frame_h) = (frame.right - frame.left, frame.bottom - frame.top);
        let area = info.rcWork;
        let scale = (dpi as f32 / 96.0)
            .min((area.right - area.left - frame_w) as f32 / WIDTH)
            .min((area.bottom - area.top - frame_h) as f32 / HEIGHT);
        let (w, h) = ((WIDTH * scale).ceil() as i32 + frame_w, (HEIGHT * scale).ceil() as i32 + frame_h);
        let mut overlay = None;
        with_app(|app| {
            let mut r = RECT::default();
            let here = MonitorFromWindow(app.window, MONITOR_DEFAULTTONEAREST) == monitor;
            if here && !app.settings.compact && GetWindowRect(app.window, &mut r).is_ok() {
                overlay = Some((r.left, r.right)).filter(|(from, to)| to > from);
            }
        });
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Настройки — FPSMonitorinQ"),
            style,
            left_edge((area.left, area.right), w, overlay),
            area.top + ((area.bottom - area.top - h) / 2).max(0),
            w,
            h,
            None,
            None,
            instance,
            None,
        )?;
        let icons = [SM_CXSMICON, SM_CXICON].map(|size| crate::load_icon(size, dpi));
        for (kind, icon) in [ICON_SMALL, ICON_BIG].into_iter().zip(icons) {
            SendMessageW(window, WM_SETICON, WPARAM(kind as usize), LPARAM(icon.0 as isize));
        }
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        with_app(|app| {
            app.options = Some(Window {
                handle: window,
                painter,
                hover: None,
                focus: None,
                pressed: None,
                drag: None,
                asking: None,
                complaint: None,
                undo: None,
                update_note: app.updates.state().note().0,
                icons,
            });
            app.tick();
        });
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
    }
    Ok(())
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let scale = scale_of(window);
    let x = (lparam.0 & 0xffff) as i16 as f32 / scale;
    let y = (lparam.0 >> 16 & 0xffff) as i16 as f32 / scale;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut ps);
            with_app(|app| {
                let facts = Facts::of(app);
                let settings = app.settings;
                let Some(o) = &mut app.options else { return };
                let touched = o.pressed.map(|c| (c, Touch::Pressed)).or(o.hover.map(|c| (c, Touch::Hover)));
                let focus = o.focus;
                match o.painter.draw(WIDTH, HEIGHT, scale, |p| facts.paint(p, &settings, touched, focus)) {
                    Ok((from, w, h)) => {
                        let _ = BitBlt(dc, 0, 0, w, h, from, 0, 0, SRCCOPY);
                    }
                    Err(_) => {
                        if let Ok(painter) = Painter::new() {
                            o.painter = painter;
                        }
                    }
                }
            });
            let _ = EndPaint(window, &ps);
        }
        WM_LBUTTONDOWN => with_app(|app| {
            app.stop_asking();
            let (Some(control), Some(o)) = (hit(x, y), &mut app.options) else { return };
            (o.focus, o.pressed) = (None, Some(control));
            if control.is_slider() {
                o.drag = Some(control);
                SetCapture(window);
            }
            app.press(control, Some(x));
            app.repaint_options();
        }),
        WM_MOUSEMOVE => with_app(|app| {
            let Some(o) = &mut app.options else { return };
            if let Some(control) = o.drag {
                let mut s = app.settings;
                control.press(&mut s, Some(x));
                app.change(s, false);
                return;
            }
            let over = hit(x, y);
            if o.hover != over {
                o.hover = over;
                let _ = InvalidateRect(window, None, false);
            }
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
        }),
        WM_MOUSELEAVE => with_app(|app| {
            if let Some(o) = &mut app.options {
                (o.hover, o.pressed) = (None, None);
                let _ = InvalidateRect(window, None, false);
            }
        }),
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let mut dragged = false;
            with_app(|app| {
                let Some(o) = &mut app.options else { return };
                o.pressed = None;
                dragged = o.drag.take().is_some();
                app.repaint_options();
                if dragged {
                    app.save();
                }
            });
            if dragged && msg == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
        }
        // Ушли в другое окно: клавиши должны снова работать.
        WM_KILLFOCUS => with_app(App::stop_asking),
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = VIRTUAL_KEY(wparam.0 as u16);
            let repeated = lparam.0 & 1 << 30 != 0;
            let mut asking = false;
            with_app(|app| {
                let Some(index) = app.options.as_ref().and_then(|o| o.asking) else { return };
                asking = true;
                if !repeated {
                    app.answer_key(index, held(key.0));
                }
            });
            if asking {
                return LRESULT(0);
            }
            // Alt и F10 вне выбора сочетания — дело Windows.
            if msg == WM_SYSKEYDOWN {
                return DefWindowProcW(window, msg, wparam, lparam);
            }
            if key == VK_ESCAPE {
                let _ = DestroyWindow(window);
                return LRESULT(0);
            }
            with_app(|app| app.key(key, repeated));
        }
        // Иначе Windows пищит на Alt с буквой. Пробел открывает меню окна, его оставляем.
        WM_SYSCHAR if wparam.0 != 0x20 => {}
        WM_KEYUP | WM_SYSKEYUP => {
            with_app(|app| app.repaint_options());
            return DefWindowProcW(window, msg, wparam, lparam);
        }
        WM_GETOBJECT => {
            return access::answer(&ForNarrator, window, wparam, lparam).unwrap_or_else(|| DefWindowProcW(window, msg, wparam, lparam));
        }
        TELL => {
            for news in [News::Focus, News::Changed, News::Keys, News::Updates] {
                if news as usize == wparam.0 {
                    access::tell(&ForNarrator, window, news);
                }
            }
        }
        WM_DPICHANGED => {
            let r = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(window, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = InvalidateRect(window, None, true);
        }
        WM_CLOSE => {
            let mut program = None;
            with_app(|app| program = Some(app.window).filter(|_| app.settings.close_exits));
            let _ = DestroyWindow(window);
            if let Some(program) = program {
                let _ = PostMessageW(program, WM_CLOSE, None, None);
            }
        }
        WM_DESTROY => {
            access::forget(window);
            with_app(|app| {
                app.stop_asking();
                app.save();
                app.options = None;
            });
        }
        _ => return DefWindowProcW(window, msg, wparam, lparam),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::sheet::Sheet;
    use crate::settings::{Corner, Items};
    use crate::stats::{Cpu, Gpu};

    const NO_DRIVER: Cpu = Cpu {
        load: 0.0,
        core_load: None,
        clock_mhz: None,
        temp: None,
        temp_limit: None,
        power_w: None,
        sensor: TempSensor::NoDriver,
    };

    #[test]
    fn window_does_not_hide_under_overlay() {
        assert_eq!(left_edge((0, 2560), 1006, Some((20, 385))), 777, "места хватает: по центру");
        assert_eq!(left_edge((0, 1920), 1212, Some((24, 462))), 474, "оверлей слева");
        assert_eq!(left_edge((0, 1920), 1212, Some((1458, 1896))), 234, "оверлей справа");
        assert_eq!(left_edge((0, 1920), 1612, Some((32, 616))), 308, "совсем тесно: хотя бы целиком на экране");
        assert_eq!(left_edge((-1920, 0), 1000, None), -1460);
    }

    #[test]
    fn preview_of_window() {
        let facts = |hw: Hardware| Facts { hw, updates: updates::State::Idle, save_failed: false, autostart_failed: false, taken: [false; 4], asking: None, complaint: None, held: Hotkey::default(), undo: false };
        let hw = Hardware {
            cpu: Cpu { temp: Some(50.0), sensor: TempSensor::Works, core_load: Some(1.0), clock_mhz: Some(1), power_w: Some(1.0), ..Default::default() },
            mem_total: 1,
            gpu: Some(Gpu { name: "NVIDIA GeForce".into(), load: Some(1.0), mem_used: Some(1), temp: Some(1.0), clock_mhz: Some(1), power_w: Some(1.0), fan_rpm: Some(1), ..Default::default() }),
            ..Default::default()
        };
        let mut painter = Painter::new().unwrap();
        let mut sheet = Sheet::new(2460, 3060);
        let other = Settings { compact: true, corner: Corner::BottomRight, size: 60, opacity: 100, only_in_game: true, autostart: true, close_exits: true, refresh_ms: 1000, panel: Items::default(), ..Default::default() };
        for (s, facts, touched, focus) in [
            (Settings::default(), facts(hw.clone()), Some((Control::Panel(Item::Low), Touch::Hover)), None),
            (
                other,
                Facts { updates: updates::State::Failed("Файл скачался с ошибкой, попробуйте ещё раз"), save_failed: true, taken: [true, false, false, false], ..facts(Hardware { cpu: NO_DRIVER, mem_total: 1, ..Default::default() }) },
                None,
                Some(Control::Size),
            ),
            (
                Settings { keys: [Hotkey::parse("Ctrl+Alt+Shift+ScrollLock"), Hotkey::parse("F9"), None, None], ..Default::default() },
                Facts { updates: updates::State::Downloading(45), asking: Some(3), held: Hotkey { ctrl: true, alt: true, ..Default::default() }, ..facts(hw.clone()) },
                None,
                None,
            ),
            (
                Settings::default(),
                Facts {
                    asking: Some(1),
                    complaint: Some("Добавьте Ctrl или Alt, иначе эта клавиша перестанет работать в других программах".into()),
                    ..facts(hw.clone())
                },
                Some((Control::Key(0), Touch::Hover)),
                None,
            ),
        ] {
            painter.draw(WIDTH, HEIGHT, 1.5, |p| facts.paint(p, &s, touched, focus)).unwrap();
            sheet.add(painter.pixels());
        }
        // После сброса с нажатой кнопкой и то же окно в высокой контрастности.
        let undone = Facts { updates: updates::State::Installing, undo: true, autostart_failed: true, ..facts(hw) };
        for contrast in [false, true] {
            if contrast {
                painter.pretend_high_contrast();
            }
            let touched = Some((Control::Compact(true), if contrast { Touch::Hover } else { Touch::Pressed }));
            painter.draw(WIDTH, HEIGHT, 1.5, |p| undone.paint(p, &Settings::default(), touched, Some(Control::Reset))).unwrap();
            sheet.add(painter.pixels());
        }
        sheet.save("FPSMonitorinQ-settings.bmp");
    }
}
