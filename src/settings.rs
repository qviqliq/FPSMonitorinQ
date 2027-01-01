//! Настройки в простом текстовом файле рядом с программой.

use std::path::{Path, PathBuf};

use crate::hotkeys::{self, Hotkey, Keys, ACTIONS};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [(Corner, &'static str, &'static str); 4] = [
        (Corner::TopLeft, "top-left", "слева сверху"),
        (Corner::TopRight, "top-right", "справа сверху"),
        (Corner::BottomRight, "bottom-right", "справа снизу"),
        (Corner::BottomLeft, "bottom-left", "слева снизу"),
    ];

    /// Следующий угол по часовой стрелке.
    pub fn next(self) -> Corner {
        let i = Self::ALL.iter().position(|c| c.0 == self).unwrap_or(0);
        Self::ALL[(i + 1) % 4].0
    }

    pub fn at_right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }

    pub fn at_bottom(self) -> bool {
        matches!(self, Corner::BottomLeft | Corner::BottomRight)
    }

    pub fn title(self) -> &'static str {
        Self::ALL.iter().find(|c| c.0 == self).map_or("", |c| c.2)
    }
}

/// Всё, что умеет показывать оверлей.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Title,
    Verdict,
    Fps,
    Low,
    Average,
    FrameTime,
    Graph,
    Memory,
    Hint,
    Clock,
    GpuLoad,
    GpuTemp,
    GpuClock,
    GpuPower,
    GpuFan,
    GpuMemory,
    CpuLoad,
    CpuTemp,
    CpuCore,
    CpuClock,
    CpuPower,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Group {
    Frames,
    Other,
    Gpu,
    Cpu,
}

pub struct ItemInfo {
    pub item: Item,
    pub group: Group,
    /// Имя в файле настроек.
    key: &'static str,
    pub label: &'static str,
    /// Помещается ли в компактную строку.
    pub fits_line: bool,
}

const fn info(item: Item, group: Group, key: &'static str, label: &'static str, fits_line: bool) -> ItemInfo {
    ItemInfo { item, group, key, label, fits_line }
}

pub const ITEMS: [ItemInfo; 21] = [
    info(Item::Fps, Group::Frames, "fps", "FPS", true),
    info(Item::Verdict, Group::Frames, "verdict", "Оценка плавности", true),
    info(Item::Low, Group::Frames, "low", "Просадки (худший 1%)", true),
    info(Item::Average, Group::Frames, "average", "Средний FPS за 30 с", true),
    info(Item::FrameTime, Group::Frames, "frame_time", "Время кадра", true),
    info(Item::Graph, Group::Frames, "graph", "График плавности", false),
    info(Item::Title, Group::Frames, "title", "Название игры", false),
    info(Item::Memory, Group::Other, "memory", "Оперативная память", true),
    info(Item::Hint, Group::Other, "hint", "Подсказка, что мешает", false),
    info(Item::Clock, Group::Other, "clock", "Часы", true),
    info(Item::GpuLoad, Group::Gpu, "gpu_load", "Загрузка", true),
    info(Item::GpuTemp, Group::Gpu, "gpu_temp", "Температура", true),
    info(Item::GpuMemory, Group::Gpu, "gpu_memory", "Видеопамять", true),
    info(Item::GpuClock, Group::Gpu, "gpu_clock", "Частота", true),
    info(Item::GpuPower, Group::Gpu, "gpu_power", "Потребление", true),
    info(Item::GpuFan, Group::Gpu, "gpu_fan", "Вентилятор", true),
    info(Item::CpuLoad, Group::Cpu, "cpu_load", "Загрузка", true),
    info(Item::CpuTemp, Group::Cpu, "cpu_temp", "Температура", true),
    info(Item::CpuCore, Group::Cpu, "cpu_core", "Самое занятое ядро", true),
    info(Item::CpuClock, Group::Cpu, "cpu_clock", "Частота", true),
    info(Item::CpuPower, Group::Cpu, "cpu_power", "Потребление", true),
];

/// Набор включённых показателей.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Items(u32);

impl Items {
    pub fn of(items: &[Item]) -> Self {
        Items(items.iter().fold(0, |bits, i| bits | 1 << *i as u32))
    }

    pub fn has(self, item: Item) -> bool {
        self.0 & 1 << item as u32 != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn toggle(&mut self, item: Item) {
        self.0 ^= 1 << item as u32;
    }

    fn parse(text: &str) -> Self {
        let on: Vec<Item> = text
            .split(',')
            .filter_map(|key| ITEMS.iter().find(|i| i.key == key.trim()))
            .map(|i| i.item)
            .collect();
        Self::of(&on)
    }

    fn to_text(self) -> String {
        ITEMS.iter().filter(|i| self.has(i.item)).map(|i| i.key).collect::<Vec<_>>().join(",")
    }
}

pub const SIZE: (u32, u32) = (60, 200);
pub const OPACITY: (u32, u32) = (20, 100);
/// Раз в сколько миллисекунд меняются цифры.
pub const REFRESH: [u32; 3] = [250, 500, 1000];

/// Так в файле записано «сочетание не задано».
const NO_KEY: &str = "none";

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub compact: bool,
    pub corner: Corner,
    pub size: u32,
    pub opacity: u32,
    pub refresh_ms: u32,
    pub only_in_game: bool,
    /// Запускать вместе с Windows. Это знает сама Windows, в наш файл не пишем.
    pub autostart: bool,
    /// Крестик в окне настроек закрывает программу целиком, а не прячет в трей.
    pub close_exits: bool,
    /// Раз в день смотреть, не вышла ли новая версия.
    pub check_updates: bool,
    /// Что показывать на подробной панели.
    pub panel: Items,
    /// Что показывать в компактной строке.
    pub line: Items,
    pub keys: Keys,
}

impl Default for Settings {
    fn default() -> Self {
        use Item::*;
        Settings {
            compact: false,
            corner: Corner::TopLeft,
            size: 100,
            opacity: 90,
            refresh_ms: REFRESH[0],
            only_in_game: false,
            autostart: false,
            close_exits: false,
            check_updates: true,
            panel: Items::of(&[
                Title, Verdict, Fps, Low, FrameTime, Graph, GpuLoad, GpuTemp, GpuMemory, CpuLoad, CpuTemp, Memory, Hint,
            ]),
            line: Items::of(&[Verdict, Fps, Low, GpuTemp, CpuTemp]),
            keys: hotkeys::DEFAULT,
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        Some(std::env::current_exe().ok()?.with_extension("ini"))
    }

    pub fn load() -> Self {
        Self::path().and_then(|p| std::fs::read_to_string(p).ok()).map_or_else(Self::default, |t| Self::parse(&t))
    }

    /// `false` — записать не удалось, например папка только для чтения.
    pub fn save(&self) -> bool {
        Self::path().is_some_and(|path| self.save_to(&path).is_ok())
    }

    /// Сначала пишем рядом, потом подменяем: оборванная запись не испортит прежний файл.
    fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let fresh = path.with_extension("ini.new");
        std::fs::write(&fresh, self.to_text())?;
        std::fs::rename(&fresh, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&fresh);
        })
    }

    /// Показатели для вида, который сейчас включён.
    pub fn shown(&self) -> Items {
        if self.compact {
            self.line
        } else {
            self.panel
        }
    }

    /// Непонятные строки пропускаем: испорченный файл не должен мешать запуску.
    fn parse(text: &str) -> Self {
        let mut s = Self::default();
        let number = |v: &str, (min, max): (u32, u32), old: u32| v.parse().map_or(old, |v: u32| v.clamp(min, max));
        // Блокнот умеет ставить в начало файла невидимую метку.
        let text = text.trim_start_matches('\u{feff}');
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let value = value.trim();
            match key.trim() {
                "compact" => s.compact = value == "1",
                "only_in_game" => s.only_in_game = value == "1",
                "close_exits" => s.close_exits = value == "1",
                "check_updates" => s.check_updates = value == "1",
                "size" => s.size = number(value, SIZE, s.size),
                "opacity" => s.opacity = number(value, OPACITY, s.opacity),
                "refresh_ms" => s.refresh_ms = value.parse().ok().filter(|v| REFRESH.contains(v)).unwrap_or(s.refresh_ms),
                "corner" => s.corner = Corner::ALL.iter().find(|c| c.1 == value).map_or(s.corner, |c| c.0),
                "show_panel" => s.panel = Items::parse(value),
                "show_line" => s.line = Items::parse(value),
                name => {
                    let Some(i) = ACTIONS.iter().position(|a| a.file_key == name) else { continue };
                    if value == NO_KEY {
                        s.keys[i] = None;
                    } else if let Some(key) = Hotkey::parse(value) {
                        s.keys[i] = Some(key);
                    }
                }
            }
        }
        s
    }

    fn to_text(self) -> String {
        let corner = Corner::ALL.iter().find(|c| c.0 == self.corner).map_or("", |c| c.1);
        let keys = ACTIONS.iter().zip(self.keys);
        let keys = keys.map(|(a, key)| format!("{}={}", a.file_key, key.map_or(NO_KEY.into(), |k| k.to_string())));
        let mut lines = vec![
            format!("compact={}", self.compact as u8),
            format!("corner={corner}"),
            format!("size={}", self.size),
            format!("opacity={}", self.opacity),
            format!("refresh_ms={}", self.refresh_ms),
            format!("only_in_game={}", self.only_in_game as u8),
            format!("close_exits={}", self.close_exits as u8),
            format!("check_updates={}", self.check_updates as u8),
            format!("show_panel={}", self.panel.to_text()),
            format!("show_line={}", self.line.to_text()),
        ];
        lines.extend(keys);
        lines.push(String::new());
        lines.join("\r\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_round_trip_and_garbage() {
        let s = Settings {
            compact: true,
            corner: Corner::BottomRight,
            size: 125,
            opacity: 55,
            refresh_ms: 1000,
            only_in_game: true,
            autostart: false,
            close_exits: true,
            check_updates: false,
            panel: Items::of(&[Item::Clock, Item::CpuPower]),
            line: Items::default(),
            keys: [Hotkey::parse("Ctrl+Shift+="), None, Hotkey::parse("F9"), Hotkey::parse("Alt+Num+")],
        };
        assert!(s.keys[0].is_some() && s.keys[3].is_some());
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(Settings::parse("key_toggle=F\nkey_mode=чепуха").keys, hotkeys::DEFAULT, "негодное не берём");
        assert_eq!(Settings::parse("size=abc\nмусор\ncorner=center\nrefresh_ms=1\n=\n"), Settings::default());
        assert_eq!(Settings::parse("size=99999\nopacity=0").size, SIZE.1);
        assert_eq!(Settings::parse("size=99999\nopacity=0").opacity, OPACITY.0);
        assert_eq!(Settings::parse("show_panel=fps, выдумка,clock").panel, Items::of(&[Item::Fps, Item::Clock]));
    }

    #[test]
    fn saves_over_old_file_and_reports_failure() {
        let folder = std::env::temp_dir().join(format!("FPSMonitorinQ-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("FPSMonitorinQ.ini");
        for size in [150, 70] {
            let s = Settings { size, ..Default::default() };
            s.save_to(&file).unwrap();
            assert_eq!(Settings::parse(&std::fs::read_to_string(&file).unwrap()), s);
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "временный файл не остаётся");
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(Settings::default().save_to(&file).is_err());
    }

    #[test]
    fn file_of_previous_version_keeps_its_choices() {
        assert!(Settings::parse("\u{feff}compact=1\r\n").compact, "файл сохранили в Блокноте");
        let s = Settings::parse("compact=1\r\ncorner=bottom-left\r\nsize=150\r\nonly_in_game=1\r\n");
        assert!(s.compact && s.only_in_game && s.corner == Corner::BottomLeft && s.size == 150);
        assert_eq!(s.panel, Settings::default().panel);
        assert_eq!(s.keys, hotkeys::DEFAULT);
    }

    #[test]
    fn every_item_is_listed_once_and_toggles() {
        for i in &ITEMS {
            assert_eq!(ITEMS.iter().filter(|o| o.item == i.item || o.key == i.key).count(), 1, "{}", i.key);
            let mut set = Items::default();
            set.toggle(i.item);
            assert_eq!(ITEMS.iter().filter(|o| set.has(o.item)).count(), 1);
            set.toggle(i.item);
            assert_eq!(set, Items::default());
        }
        let line = Settings::default().line;
        assert!(ITEMS.iter().all(|i| i.fits_line || !line.has(i.item)));
    }

    #[test]
    fn corners_go_around() {
        let mut c = Corner::TopLeft;
        for _ in 0..4 {
            c = c.next();
        }
        assert_eq!(c, Corner::TopLeft);
    }
}
