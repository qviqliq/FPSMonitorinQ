//! Окно настроек. Любое изменение сразу видно на оверлее, кнопки «ОК» нет.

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

use crate::hotkeys::{self, Hotkey, Pressed, ACTIONS};
use crate::paint::*;
use crate::settings::{Corner, Group, Item, Settings, ITEMS, OPACITY, REFRESH, SIZE};
use crate::stats::{Hardware, TempSensor};
use crate::{with_app, App};

const WIDTH: f32 = 800.0;
const HEIGHT: f32 = 568.0;
const COLUMN: f32 = 236.0;
const ROW: f32 = 25.0;
/// Правая колонка: вид и поведение.
const RIGHT: f32 = 552.0;
const RIGHT_W: f32 = 224.0;
/// Мини-экран для выбора угла.
const SCREEN: Rect = Rect { x: RIGHT, y: 122.0, w: 112.0, h: 66.0 };
/// Горячие клавиши: полоса под колонками.
const KEYS: f32 = 402.0;
const KEY_W: f32 = 179.0;
const KEY_STEP: f32 = 191.0;
const FOOTER: f32 = 504.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Control {
    /// Показатель на подробной панели.
    Panel(Item),
    /// Показатель в компактной строке.
    Line(Item),
    Compact(bool),
    Place(Corner),
    Size,
    Opacity,
    Refresh(u32),
    OnlyInGame,
    /// Сочетание для действия с таким номером.
    Key(usize),
    Reset,
}

struct Placed {
    control: Control,
    area: Rect,
}

fn groups() -> [(Group, &'static str, f32, f32); 4] {
    let below = |count: usize| 20.0 + 30.0 + ROW * count as f32 + 16.0;
    let count = |g: Group| ITEMS.iter().filter(|i| i.group == g).count();
    [
        (Group::Frames, "Кадры", 24.0, 20.0),
        (Group::Other, "Остальное", 24.0, below(count(Group::Frames))),
        (Group::Gpu, "Видеокарта", 288.0, 20.0),
        (Group::Cpu, "Процессор", 288.0, below(count(Group::Gpu))),
    ]
}

/// Все элементы в порядке обхода клавишей Tab.
fn layout() -> Vec<Placed> {
    let mut out = Vec::new();
    let mut put = |control, area| out.push(Placed { control, area });
    for (group, _, x, y) in groups() {
        for (i, info) in ITEMS.iter().filter(|i| i.group == group).enumerate() {
            let y = y + 30.0 + ROW * i as f32;
            // Подпись тоже нажимается: попасть в неё легче, чем в квадратик.
            put(Control::Panel(info.item), rect(x, y, COLUMN - 48.0, ROW));
            if info.fits_line {
                put(Control::Line(info.item), rect(x + COLUMN - 48.0, y, 48.0, ROW));
            }
        }
    }
    put(Control::Compact(false), rect(RIGHT, 50.0, RIGHT_W / 2.0, 30.0));
    put(Control::Compact(true), rect(RIGHT + RIGHT_W / 2.0, 50.0, RIGHT_W / 2.0, 30.0));
    for (corner, _, _) in Corner::ALL {
        let (w, h) = (SCREEN.w / 2.0, SCREEN.h / 2.0);
        let (x, y) = (if corner.at_right() { w } else { 0.0 }, if corner.at_bottom() { h } else { 0.0 });
        put(Control::Place(corner), rect(SCREEN.x + x, SCREEN.y + y, w, h));
    }
    put(Control::Size, rect(RIGHT, 222.0, RIGHT_W, 24.0));
    put(Control::Opacity, rect(RIGHT, 270.0, RIGHT_W, 24.0));
    for (i, ms) in REFRESH.into_iter().enumerate() {
        let w = RIGHT_W / REFRESH.len() as f32;
        put(Control::Refresh(ms), rect(RIGHT + w * i as f32, 324.0, w, 28.0));
    }
    put(Control::OnlyInGame, rect(RIGHT, 364.0, RIGHT_W, ROW));
    for i in 0..ACTIONS.len() {
        put(Control::Key(i), rect(24.0 + KEY_STEP * i as f32, KEYS + 58.0, KEY_W, 30.0));
    }
    put(Control::Reset, rect(RIGHT + RIGHT_W - 160.0, FOOTER + 16.0, 160.0, 32.0));
    out
}

impl Control {
    fn is_slider(self) -> bool {
        matches!(self, Control::Size | Control::Opacity)
    }

    /// Нажатие мышью в точке `x` или пробелом (`x` — `None`).
    fn press(self, s: &mut Settings, x: Option<f32>) {
        let slide = |(min, max): (u32, u32), old: u32| match x {
            Some(x) => {
                let part = ((x - RIGHT - KNOB) / (RIGHT_W - 2.0 * KNOB)).clamp(0.0, 1.0);
                let value = min as f32 + part * (max - min) as f32;
                (value / 5.0).round() as u32 * 5
            }
            None => old,
        };
        match self {
            Control::Panel(item) => s.panel.toggle(item),
            Control::Line(item) => s.line.toggle(item),
            Control::Compact(compact) => s.compact = compact,
            Control::Place(corner) => s.corner = corner,
            Control::Size => s.size = slide(SIZE, s.size),
            Control::Opacity => s.opacity = slide(OPACITY, s.opacity),
            Control::Refresh(ms) => s.refresh_ms = ms,
            Control::OnlyInGame => s.only_in_game = !s.only_in_game,
            Control::Key(_) => {} // ждёт нажатия, см. App::ask_key
            Control::Reset => *s = Settings::default(),
        }
    }

    /// Стрелки влево и вправо двигают ползунок.
    fn nudge(self, s: &mut Settings, up: bool) {
        let step = |v: u32, (min, max): (u32, u32)| if up { v + 5 } else { v.saturating_sub(5) }.clamp(min, max);
        match self {
            Control::Size => s.size = step(s.size, SIZE),
            Control::Opacity => s.opacity = step(s.opacity, OPACITY),
            _ => {}
        }
    }
}

const KNOB: f32 = 7.0;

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
        Item::GpuFan => gpu.is_some_and(|g| g.fan_rpm.is_some()),
        Item::CpuTemp => hw.cpu.temp.is_some(),
        Item::CpuPower => hw.cpu.power_w.is_some(),
        Item::CpuClock => hw.cpu.clock_mhz.is_some(),
        Item::CpuCore => hw.cpu.core_load.is_some(),
        _ => true,
    }
}

fn check(p: &Painter, x: f32, y: f32, on: bool) -> Result<()> {
    let area = rect(x, y, 16.0, 16.0);
    if !on {
        return p.outline(area, 4.0, 1.2, INK_DIM, 0.8);
    }
    p.fill(area, 4.0, ACCENT, 1.0)?;
    p.line(&[(x + 4.0, y + 8.4), (x + 7.0, y + 11.4), (x + 12.2, y + 5.2)], 1.8, 0xffffff)
}

fn segment(p: &Painter, area: Rect, text: &str, on: bool) -> Result<()> {
    button(p, area, text, on, if on { 0xffffff } else { INK })
}

fn button(p: &Painter, area: Rect, text: &str, on: bool, ink: u32) -> Result<()> {
    let inner = rect(area.x + 1.5, area.y + 1.5, area.w - 3.0, area.h - 3.0);
    p.fill(inner, 6.0, if on { ACCENT } else { INK }, if on { 1.0 } else { 0.1 })?;
    let y = area.y + area.h / 2.0 - 8.5;
    p.text(text, Font::Small, Align::Center, rect(area.x, y, area.w, 18.0), ink)
}

fn slider(p: &Painter, area: Rect, (min, max): (u32, u32), value: u32) -> Result<()> {
    let part = (value.clamp(min, max) - min) as f32 / (max - min) as f32;
    let (x, y) = (area.x + KNOB + part * (area.w - 2.0 * KNOB), area.y + area.h / 2.0);
    p.fill(rect(area.x, y - 2.0, area.w, 4.0), 2.0, ACCENT, 0.25)?;
    p.fill(rect(area.x, y - 2.0, x - area.x, 4.0), 2.0, ACCENT, 1.0)?;
    p.fill(rect(x - KNOB, y - KNOB, 2.0 * KNOB, 2.0 * KNOB), KNOB, 0xffffff, 1.0)
}

/// Что окну нужно знать о программе, кроме самих настроек.
struct Facts {
    hw: Hardware,
    save_failed: bool,
    /// Сочетания, которые Windows нам не отдала.
    taken: [bool; ACTIONS.len()],
    /// Для какого действия ждём новое сочетание.
    asking: Option<usize>,
    /// Почему предыдущее нажатие не подошло.
    complaint: Option<String>,
    /// Ctrl, Alt и Shift, которые держат прямо сейчас.
    held: Hotkey,
}

impl Facts {
    fn of(app: &App) -> Self {
        let options = app.options.as_ref();
        Facts {
            hw: app.hardware.latest(),
            save_failed: app.save_failed,
            taken: std::array::from_fn(|i| app.settings.keys[i].is_some() && app.hotkey(ACTIONS[i].command).is_none()),
            asking: options.and_then(|o| o.asking),
            complaint: options.and_then(|o| o.complaint.clone()),
            held: held(0),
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

    fn paint(&self, p: &Painter, s: &Settings, hover: Option<Control>, focus: Option<Control>) -> Result<()> {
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

        p.fill(rect(24.0, KEYS, WIDTH - 48.0, 1.0), 0.0, INK, 0.14)?;
        p.text("Горячие клавиши", Font::Strong, Align::Left, rect(24.0, KEYS + 12.0, 130.0, 18.0), INK)?;
        let (about, bright) = self.about_keys(s);
        p.text(&about, Font::Small, Align::Right, rect(160.0, KEYS + 12.0, WIDTH - 184.0, 18.0), if bright { INK } else { INK_DIM })?;

        for Placed { control, area } in layout() {
            if hover == Some(control) && !control.is_slider() {
                p.fill(area, 5.0, INK, 0.07)?;
            }
            match control {
                Control::Panel(item) => {
                    check(p, area.x + COLUMN - 80.0, area.y + 4.5, s.panel.has(item))?;
                    let info = ITEMS.iter().find(|i| i.item == item).map_or("", |i| i.label);
                    let known = available(item, hw);
                    let text = if known { info.to_string() } else { format!("{info} (нет данных)") };
                    let area = rect(area.x, area.y + 4.0, COLUMN - 88.0, 18.0);
                    p.text(&text, Font::Small, Align::Left, area, if known { INK } else { INK_DIM })?;
                }
                Control::Line(item) => check(p, area.x + 16.0, area.y + 4.5, s.line.has(item))?,
                Control::Compact(compact) => {
                    let text = if compact { "Строка" } else { "Панель" };
                    segment(p, area, text, s.compact == compact)?;
                }
                Control::Place(corner) => {
                    let on = s.corner == corner;
                    let (w, h) = (area.w - 14.0, area.h - 14.0);
                    p.fill(rect(area.x + 7.0, area.y + 7.0, w, h), 3.0, if on { ACCENT } else { INK }, if on { 1.0 } else { 0.16 })?;
                }
                Control::Size => slider(p, area, SIZE, s.size)?,
                Control::Opacity => slider(p, area, OPACITY, s.opacity)?,
                Control::Refresh(ms) => segment(p, area, &(1000 / ms).to_string(), s.refresh_ms == ms)?,
                Control::OnlyInGame => {
                    check(p, area.x, area.y + 4.5, s.only_in_game)?;
                    p.text("Показывать только в игре", Font::Small, Align::Left, rect(area.x + 26.0, area.y + 4.0, 190.0, 18.0), INK)?;
                }
                Control::Key(i) => {
                    p.text(ACTIONS[i].label, Font::Small, Align::Left, rect(area.x, area.y - 20.0, area.w, 18.0), INK)?;
                    if self.asking == Some(i) {
                        let held = self.held.to_string();
                        button(p, area, &if held.is_empty() { "Нажмите…".into() } else { format!("{held}…") }, true, 0xffffff)?;
                    } else {
                        let text = s.keys[i].map_or("не задано".into(), |key| key.to_string());
                        button(p, area, &text, false, if s.keys[i].is_none() || self.taken[i] { INK_DIM } else { INK })?;
                    }
                }
                Control::Reset => segment(p, area, "Сбросить настройки", false)?,
            }
            if focus == Some(control) {
                p.outline(rect(area.x + 0.5, area.y + 0.5, area.w - 1.0, area.h - 1.0), 5.0, 1.5, INK, 1.0)?;
            }
        }

        p.fill(rect(24.0, FOOTER, WIDTH - 48.0, 1.0), 0.0, INK, 0.14)?;
        let row = |i: f32| rect(24.0, FOOTER + 12.0 + 20.0 * i, 560.0, 18.0);
        let gpu = match &hw.gpu {
            Some(gpu) => &gpu.name,
            None if hw.ready() => "не найдена",
            None => "проверяю…",
        };
        if self.save_failed {
            // Важнее, чем название видеокарты.
            p.text("Настройки не сохраняются: нет доступа к папке программы", Font::Small, Align::Left, row(0.0), INK)?;
        } else {
            p.text(&format!("Видеокарта: {gpu}"), Font::Small, Align::Left, row(0.0), INK_DIM)?;
        }
        let cpu = match hw.cpu.sensor {
            TempSensor::Works => "Датчик процессора: работает",
            TempSensor::Unknown => "Датчик процессора: проверяю…",
            TempSensor::NoDriver => "Датчик процессора: нужен бесплатный драйвер PawnIO с сайта pawnio.eu",
            TempSensor::NoAccess => "Датчик процессора: нужен запуск от имени администратора",
            TempSensor::Unsupported => "Датчик процессора: эта модель пока не поддерживается",
        };
        let calm = matches!(hw.cpu.sensor, TempSensor::Works | TempSensor::Unknown);
        p.text(cpu, Font::Small, Align::Left, row(1.0), if calm { INK_DIM } else { INK })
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
            return self.repaint_options();
        }
        self.stop_asking();
        if s != self.settings {
            self.apply(s, true);
        }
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
    focus: Option<Control>,
    /// Ползунок, который сейчас тянут.
    drag: Option<Control>,
    /// Ждём новое сочетание для действия с этим номером.
    asking: Option<usize>,
    complaint: Option<String>,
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

    /// Рамку «в фокусе» показываем только тем, кто ходит по окну клавишами.
    fn move_focus(&mut self, back: bool) {
        let all = layout();
        let last = all.len() - 1;
        let next = match self.focus.and_then(|f| all.iter().position(|c| c.control == f)) {
            Some(0) if back => last,
            Some(i) if back => i - 1,
            Some(i) if i < last => i + 1,
            None if back => last,
            _ => 0,
        };
        self.focus = Some(all[next].control);
    }
}

fn hit(x: f32, y: f32) -> Option<Control> {
    layout().into_iter().find(|c| c.area.contains(x, y)).map(|c| c.control)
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
            w!("Настройки — FPS Монитор"),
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
            let (hover, focus, drag, asking, complaint) = (None, None, None, None, None);
            app.options = Some(Window { handle: window, painter, hover, focus, drag, asking, complaint, icons });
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
                let (hover, focus) = (o.hover, o.focus);
                match o.painter.draw(WIDTH, HEIGHT, scale, |p| facts.paint(p, &settings, hover, focus)) {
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
            o.focus = None;
            if let Control::Key(i) = control {
                return app.ask_key(i);
            }
            let slider = control.is_slider();
            if slider {
                o.drag = Some(control);
                SetCapture(window);
            }
            let mut s = app.settings;
            control.press(&mut s, Some(x));
            app.apply(s, !slider);
        }),
        WM_MOUSEMOVE => with_app(|app| {
            let Some(o) = &mut app.options else { return };
            if let Some(control) = o.drag {
                let mut s = app.settings;
                control.press(&mut s, Some(x));
                if s != app.settings {
                    app.apply(s, false);
                }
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
                o.hover = None;
                let _ = InvalidateRect(window, None, false);
            }
        }),
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let mut dragged = false;
            with_app(|app| {
                dragged = app.options.as_mut().is_some_and(|o| o.drag.take().is_some());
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
            with_app(|app| {
                let Some(o) = &mut app.options else { return };
                let mut s = app.settings;
                match (key, o.focus) {
                    (VK_TAB, _) => o.move_focus(GetKeyState(VK_SHIFT.0 as i32) < 0),
                    (VK_DOWN, _) => o.move_focus(false),
                    (VK_UP, _) => o.move_focus(true),
                    (VK_SPACE | VK_RETURN, Some(Control::Key(i))) if !repeated => return app.ask_key(i),
                    (VK_SPACE | VK_RETURN, Some(control)) if !repeated => control.press(&mut s, None),
                    (VK_LEFT, Some(control)) => control.nudge(&mut s, false),
                    (VK_RIGHT, Some(control)) => control.nudge(&mut s, true),
                    _ => return,
                }
                let _ = InvalidateRect(window, None, false);
                if s != app.settings {
                    app.apply(s, true);
                }
            });
        }
        // Иначе Windows пищит на Alt с буквой. Пробел открывает меню окна, его оставляем.
        WM_SYSCHAR if wparam.0 != 0x20 => {}
        WM_KEYUP | WM_SYSKEYUP => {
            with_app(|app| app.repaint_options());
            return DefWindowProcW(window, msg, wparam, lparam);
        }
        WM_DPICHANGED => {
            let r = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(window, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = InvalidateRect(window, None, true);
        }
        WM_DESTROY => with_app(|app| {
            app.stop_asking();
            app.save();
            app.options = None;
        }),
        _ => return DefWindowProcW(window, msg, wparam, lparam),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::sheet::Sheet;
    use crate::settings::Items;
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

    fn center(a: Rect) -> (f32, f32) {
        (a.x + a.w / 2.0, a.y + a.h / 2.0)
    }

    #[test]
    fn controls_fit_and_do_not_overlap() {
        let all = layout();
        for (i, a) in all.iter().enumerate() {
            assert!(a.area.x >= 0.0 && a.area.x + a.area.w <= WIDTH && a.area.y + a.area.h <= HEIGHT, "{:?}", a.control);
            let (x, y) = center(a.area);
            assert_eq!(hit(x, y), Some(a.control));
            for b in &all[i + 1..] {
                let (a, b) = (a.area, b.area);
                let apart = a.x + a.w <= b.x + 0.01 || b.x + b.w <= a.x + 0.01 || a.y + a.h <= b.y + 0.01 || b.y + b.h <= a.y + 0.01;
                assert!(apart, "{a:?} и {b:?}");
            }
        }
        assert_eq!(hit(5.0, 5.0), None);
    }

    #[test]
    fn every_item_can_be_switched() {
        for i in &ITEMS {
            let mut s = Settings::default();
            let before = s.panel.has(i.item);
            Control::Panel(i.item).press(&mut s, None);
            assert_eq!(s.panel.has(i.item), !before);
            assert_eq!(s.line, Settings::default().line, "строка живёт отдельно");
            assert_eq!(layout().iter().any(|c| c.control == Control::Line(i.item)), i.fits_line);
        }
    }

    #[test]
    fn sliders_reach_both_ends_and_stay_inside() {
        let mut s = Settings::default();
        for (x, size, opacity) in [(RIGHT - 50.0, SIZE.0, OPACITY.0), (RIGHT + RIGHT_W + 50.0, SIZE.1, OPACITY.1)] {
            Control::Size.press(&mut s, Some(x));
            Control::Opacity.press(&mut s, Some(x));
            assert_eq!((s.size, s.opacity), (size, opacity));
        }
        Control::Size.nudge(&mut s, true);
        assert_eq!(s.size, SIZE.1);
        Control::Size.nudge(&mut s, false);
        assert_eq!(s.size, SIZE.1 - 5);
        Control::Reset.press(&mut s, None);
        assert_eq!(s, Settings::default());
    }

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
        let facts = |hw: Hardware| Facts { hw, save_failed: false, taken: [false; 4], asking: None, complaint: None, held: Hotkey::default() };
        let hw = Hardware {
            cpu: Cpu { temp: Some(50.0), sensor: TempSensor::Works, core_load: Some(1.0), clock_mhz: Some(1), power_w: Some(1.0), ..Default::default() },
            mem_total: 1,
            gpu: Some(Gpu { name: "NVIDIA GeForce RTX 4060".into(), load: Some(1.0), mem_used: Some(1), temp: Some(1.0), clock_mhz: Some(1), power_w: Some(1.0), fan_rpm: Some(1), ..Default::default() }),
            ..Default::default()
        };
        let mut painter = Painter::new().unwrap();
        let mut sheet = Sheet::new(2460, 1760);
        let other = Settings { compact: true, corner: Corner::BottomRight, size: 60, opacity: 100, only_in_game: true, refresh_ms: 1000, panel: Items::default(), ..Default::default() };
        for (s, facts, hover, focus) in [
            (Settings::default(), facts(hw.clone()), Some(Control::Panel(Item::Low)), None),
            (
                other,
                Facts { save_failed: true, taken: [true, false, false, false], ..facts(Hardware { cpu: NO_DRIVER, mem_total: 1, ..Default::default() }) },
                None,
                Some(Control::Size),
            ),
            (
                Settings { keys: [Hotkey::parse("Ctrl+Alt+Shift+ScrollLock"), Hotkey::parse("F9"), None, None], ..Default::default() },
                Facts { asking: Some(3), held: Hotkey { ctrl: true, alt: true, ..Default::default() }, ..facts(hw.clone()) },
                None,
                None,
            ),
            (
                Settings::default(),
                Facts {
                    asking: Some(1),
                    complaint: Some("Добавьте Ctrl или Alt, иначе эта клавиша перестанет работать в других программах".into()),
                    ..facts(hw)
                },
                Some(Control::Key(0)),
                None,
            ),
        ] {
            painter.draw(WIDTH, HEIGHT, 1.5, |p| facts.paint(p, &s, hover, focus)).unwrap();
            sheet.add(painter.pixels());
        }
        sheet.save("fps-monitor-settings.bmp");
    }
}
