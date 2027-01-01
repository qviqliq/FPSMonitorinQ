//! Элементы окна настроек: где стоят, как называются, что меняют и как между ними ходят
//! клавишами. Рисует их и принимает нажатия `options`.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::hotkeys::ACTIONS;
use crate::paint::{rect, Rect};
use crate::settings::{Corner, Group, Item, Settings, ITEMS, OPACITY, REFRESH, SIZE};

pub const WIDTH: f32 = 800.0;
pub const HEIGHT: f32 = 662.0;
pub const COLUMN: f32 = 236.0;
const ROW: f32 = 25.0;
/// Правая колонка: вид и поведение.
pub const RIGHT: f32 = 552.0;
pub const RIGHT_W: f32 = 224.0;
/// Мини-экран для выбора угла.
pub const SCREEN: Rect = Rect { x: RIGHT, y: 122.0, w: 112.0, h: 66.0 };
/// Запуск, закрытие и обновление программы: полоса под колонками.
pub const PROGRAM: f32 = 402.0;
const CLOSE_W: f32 = 132.0;
/// Горячие клавиши: ещё ниже.
pub const KEYS: f32 = 496.0;
const KEY_W: f32 = 179.0;
const KEY_STEP: f32 = 191.0;
pub const FOOTER: f32 = 598.0;
/// Радиус кружка на ползунке.
pub const KNOB: f32 = 7.0;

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
    Autostart,
    /// Крестик закрывает программу (`true`) или прячет в трей.
    OnClose(bool),
    /// Проверять обновления без просьбы.
    CheckUpdates,
    /// Проверить сейчас или поставить найденное.
    Update,
    /// Сочетание для действия с таким номером.
    Key(usize),
    Reset,
}

/// Чем элемент является и в каком он положении.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Check(bool),
    /// Один вариант из нескольких.
    Choice(bool),
    Range { value: u32, min: u32, max: u32 },
    Button,
}

/// Строки с пояснениями: нажать на них нельзя, но диктор должен их прочесть.
#[derive(Clone, Copy, PartialEq)]
pub enum Note {
    Updates,
    Keys,
    Gpu,
    Cpu,
}

impl Note {
    pub const ALL: [Note; 4] = [Note::Updates, Note::Keys, Note::Gpu, Note::Cpu];

    pub fn area(self) -> Rect {
        match self {
            Note::Updates => rect(288.0, PROGRAM + 58.0, 316.0, 18.0),
            Note::Keys => rect(160.0, KEYS + 12.0, WIDTH - 184.0, 18.0),
            Note::Gpu => rect(24.0, FOOTER + 12.0, 560.0, 18.0),
            Note::Cpu => rect(24.0, FOOTER + 32.0, 560.0, 18.0),
        }
    }
}

pub fn groups() -> [(Group, &'static str, f32, f32); 4] {
    let below = |count: usize| 20.0 + 30.0 + ROW * count as f32 + 16.0;
    let count = |g: Group| ITEMS.iter().filter(|i| i.group == g).count();
    [
        (Group::Frames, "Кадры", 24.0, 20.0),
        (Group::Other, "Остальное", 24.0, below(count(Group::Frames))),
        (Group::Gpu, "Видеокарта", 288.0, 20.0),
        (Group::Cpu, "Процессор", 288.0, below(count(Group::Gpu))),
    ]
}

/// Все элементы в порядке обхода.
pub fn layout() -> Vec<(Control, Rect)> {
    let mut out = Vec::new();
    let mut put = |control, area| out.push((control, area));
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
    put(Control::Autostart, rect(24.0, PROGRAM + 15.0, COLUMN, ROW));
    for (i, exits) in [false, true].into_iter().enumerate() {
        put(Control::OnClose(exits), rect(RIGHT + RIGHT_W - CLOSE_W * (2 - i) as f32, PROGRAM + 12.0, CLOSE_W, 30.0));
    }
    put(Control::CheckUpdates, rect(24.0, PROGRAM + 55.0, COLUMN, ROW));
    put(Control::Update, rect(RIGHT + RIGHT_W - 160.0, PROGRAM + 52.0, 160.0, 30.0));
    for i in 0..ACTIONS.len() {
        put(Control::Key(i), rect(24.0 + KEY_STEP * i as f32, KEYS + 58.0, KEY_W, 30.0));
    }
    put(Control::Reset, rect(RIGHT + RIGHT_W - 160.0, FOOTER + 16.0, 160.0, 32.0));
    out
}

pub fn hit(x: f32, y: f32) -> Option<Control> {
    layout().into_iter().find(|(_, area)| area.contains(x, y)).map(|(control, _)| control)
}

fn sections() -> u8 {
    Control::Reset.section() + 1
}

/// Куда ведёт Tab: сразу в следующую группу, внутри неё ходят стрелками. Встаём на
/// выбранный вариант, если он в группе один.
pub fn tab(from: Option<Control>, back: bool, s: &Settings) -> Control {
    let all = sections();
    let next = match from {
        Some(c) => (c.section() + if back { all - 1 } else { 1 }) % all,
        None if back => all - 1,
        None => 0,
    };
    let inside: Vec<Control> = layout().into_iter().map(|(c, _)| c).filter(|c| c.section() == next).collect();
    inside.iter().copied().find(|c| c.state(s) == State::Choice(true)).unwrap_or(inside[0])
}

impl Control {
    pub fn is_slider(self) -> bool {
        matches!(self, Control::Size | Control::Opacity)
    }

    /// Номер группы, по которым шагает Tab.
    fn section(self) -> u8 {
        match self {
            Control::Panel(item) | Control::Line(item) => {
                let group = ITEMS.iter().find(|i| i.item == item).map(|i| i.group);
                groups().iter().position(|(g, ..)| Some(*g) == group).unwrap_or(0) as u8
            }
            Control::Compact(_) => 4,
            Control::Place(_) => 5,
            Control::Size => 6,
            Control::Opacity => 7,
            Control::Refresh(_) => 8,
            Control::OnlyInGame => 9,
            Control::Autostart => 10,
            Control::OnClose(_) => 11,
            Control::CheckUpdates => 12,
            Control::Update => 13,
            Control::Key(_) => 14,
            Control::Reset => 15,
        }
    }

    /// Сосед по группе в сторону стрелки. Если там никого, остаёмся на месте.
    pub fn step(self, (dx, dy): (f32, f32)) -> Control {
        let center = |a: Rect| (a.x + a.w / 2.0, a.y + a.h / 2.0);
        let all = layout();
        let Some((x, y)) = all.iter().find(|(c, _)| *c == self).map(|(_, a)| center(*a)) else { return self };
        all.iter()
            .filter(|(c, _)| c.section() == self.section())
            .filter_map(|(c, area)| {
                let (cx, cy) = center(*area);
                let along = (cx - x) * dx + (cy - y) * dy;
                let aside = ((cx - x) * dy).abs() + ((cy - y) * dx).abs();
                (along > 1.0).then_some((c, along + 4.0 * aside))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(self, |(c, _)| *c)
    }

    pub fn state(self, s: &Settings) -> State {
        let range = |value, (min, max)| State::Range { value, min, max };
        match self {
            Control::Panel(item) => State::Check(s.panel.has(item)),
            Control::Line(item) => State::Check(s.line.has(item)),
            Control::Compact(compact) => State::Choice(s.compact == compact),
            Control::Place(corner) => State::Choice(s.corner == corner),
            Control::Size => range(s.size, SIZE),
            Control::Opacity => range(s.opacity, OPACITY),
            Control::Refresh(ms) => State::Choice(s.refresh_ms == ms),
            Control::OnlyInGame => State::Check(s.only_in_game),
            Control::Autostart => State::Check(s.autostart),
            Control::OnClose(exits) => State::Choice(s.close_exits == exits),
            Control::CheckUpdates => State::Check(s.check_updates),
            Control::Update | Control::Key(_) | Control::Reset => State::Button,
        }
    }

    /// Полное имя для программ чтения с экрана: они не видят, что стоит рядом.
    pub fn name(self, s: &Settings) -> String {
        let item = |item: Item, place: &str| {
            let info = ITEMS.iter().find(|i| i.item == item);
            let group = groups().into_iter().find(|(g, ..)| info.is_some_and(|i| i.group == *g)).map_or("", |g| g.1);
            format!("{group}: {}, {place}", info.map_or("", |i| i.label))
        };
        match self {
            Control::Panel(i) => item(i, "панель"),
            Control::Line(i) => item(i, "строка"),
            Control::Compact(false) => "Вид: панель".into(),
            Control::Compact(true) => "Вид: строка".into(),
            Control::Place(corner) => format!("Место на экране: {}", corner.title()),
            Control::Size => "Размер, проценты".into(),
            Control::Opacity => "Непрозрачность фона, проценты".into(),
            Control::Refresh(ms) => format!("Обновлений цифр в секунду: {}", 1000 / ms),
            Control::OnlyInGame => "Показывать только в игре".into(),
            Control::Autostart => "Запускать вместе с Windows".into(),
            Control::OnClose(false) => "Крестик в этом окне: свернуть в трей".into(),
            Control::OnClose(true) => "Крестик в этом окне: закрыть полностью".into(),
            Control::CheckUpdates => "Проверять обновления".into(),
            Control::Update => "Обновление".into(),
            Control::Key(i) => {
                let key = s.keys[i].map_or("не задано".into(), |key| key.to_string());
                format!("Горячая клавиша, {}: {key}", ACTIONS[i].label)
            }
            Control::Reset => "Сбросить настройки".into(),
        }
    }

    /// Нажатие мышью в точке `x` или пробелом (`x` — `None`).
    pub fn press(self, s: &mut Settings, x: Option<f32>) {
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
            Control::Autostart => s.autostart = !s.autostart,
            Control::OnClose(exits) => s.close_exits = exits,
            Control::CheckUpdates => s.check_updates = !s.check_updates,
            Control::Update | Control::Key(_) => {} // настроек не меняют, см. App::press
            Control::Reset => *s = Settings::default(),
        }
    }

    /// Ставит ползунок на значение. Остальные элементы не трогает.
    pub fn set(self, s: &mut Settings, value: u32) {
        match self {
            Control::Size => s.size = value.clamp(SIZE.0, SIZE.1),
            Control::Opacity => s.opacity = value.clamp(OPACITY.0, OPACITY.1),
            _ => {}
        }
    }

    /// Клавиша на ползунке. `false` — это не ползунок или клавиша не про него.
    pub fn slide(self, s: &mut Settings, key: VIRTUAL_KEY) -> bool {
        let State::Range { value, min, max } = self.state(s) else { return false };
        let value = match key {
            VK_LEFT | VK_DOWN => value.saturating_sub(5),
            VK_RIGHT | VK_UP => value + 5,
            VK_NEXT => value.saturating_sub(20),
            VK_PRIOR => value + 20,
            VK_HOME => min,
            VK_END => max,
            _ => return false,
        };
        self.set(s, value);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn center(a: Rect) -> (f32, f32) {
        (a.x + a.w / 2.0, a.y + a.h / 2.0)
    }

    #[test]
    fn controls_fit_and_do_not_overlap() {
        let all = layout();
        for (i, (control, a)) in all.iter().enumerate() {
            assert!(a.x >= 0.0 && a.x + a.w <= WIDTH && a.y + a.h <= HEIGHT, "{control:?}");
            let (x, y) = center(*a);
            assert_eq!(hit(x, y), Some(*control));
            for (_, b) in &all[i + 1..] {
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
            assert_eq!(layout().iter().any(|(c, _)| *c == Control::Line(i.item)), i.fits_line);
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
        for (key, size) in [(VK_UP, SIZE.1), (VK_LEFT, SIZE.1 - 5), (VK_NEXT, SIZE.1 - 25), (VK_HOME, SIZE.0), (VK_DOWN, SIZE.0), (VK_END, SIZE.1)] {
            assert!(Control::Size.slide(&mut s, key));
            assert_eq!(s.size, size, "{key:?}");
        }
        assert!(!Control::Size.slide(&mut s, VK_TAB));
        assert!(!Control::Reset.slide(&mut s, VK_LEFT));
        Control::Reset.press(&mut s, None);
        assert_eq!(s, Settings::default());
    }

    /// Tab обходит все группы по кругу, а стрелками внутри группы достижим каждый элемент.
    #[test]
    fn keyboard_reaches_everything() {
        let s = Settings { corner: Corner::BottomRight, ..Default::default() };
        let mut focus = None;
        let mut stops = Vec::new();
        for _ in 0..sections() {
            let next = tab(focus, false, &s);
            assert_eq!(tab(Some(tab(Some(next), false, &s)), true, &s), next, "Shift+Tab возвращает");
            stops.push(next);
            focus = Some(next);
        }
        assert_eq!(tab(focus, false, &s), stops[0], "по кругу");
        assert_eq!(tab(None, true, &s), Control::Reset);
        assert!(stops.contains(&Control::Place(Corner::BottomRight)), "встаём на выбранный угол");
        assert!(stops.len() <= 16);

        let mut seen = stops;
        let mut i = 0;
        while i < seen.len() {
            for way in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                let next = seen[i].step(way);
                assert_eq!(next.section(), seen[i].section());
                if !seen.contains(&next) {
                    seen.push(next);
                }
            }
            i += 1;
        }
        assert_eq!(seen.len(), layout().len());
    }

    #[test]
    fn names_are_unique() {
        let s = Settings::default();
        let mut names: Vec<String> = layout().into_iter().map(|(c, _)| c.name(&s)).collect();
        assert!(names.contains(&"Видеокарта: Температура, строка".to_string()));
        assert!(names.contains(&"Горячая клавиша, Скрыть или показать: Ctrl+Alt+F".to_string()));
        names.sort();
        names.dedup();
        assert_eq!(names.len(), layout().len());
    }
}
