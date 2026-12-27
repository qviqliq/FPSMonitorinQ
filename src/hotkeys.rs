//! Горячие клавиши: для чего они, как называются и какие можно назначить.

use std::fmt;

use crate::{CMD_CORNER_NEXT, CMD_MODE, CMD_SETTINGS, CMD_TOGGLE};

pub struct Action {
    pub command: usize,
    /// Имя в файле настроек.
    pub file_key: &'static str,
    pub label: &'static str,
}

pub const ACTIONS: [Action; 4] = [
    Action { command: CMD_TOGGLE, file_key: "key_toggle", label: "Скрыть или показать" },
    Action { command: CMD_MODE, file_key: "key_mode", label: "Панель или строка" },
    Action { command: CMD_CORNER_NEXT, file_key: "key_corner", label: "Сменить угол" },
    Action { command: CMD_SETTINGS, file_key: "key_settings", label: "Открыть настройки" },
];

/// Сочетание для каждого действия из `ACTIONS`. `None` — не задано.
pub type Keys = [Option<Hotkey>; ACTIONS.len()];

pub const DEFAULT: Keys = [Some(ctrl_alt(b'F')), Some(ctrl_alt(b'M')), Some(ctrl_alt(b'C')), None];

const fn ctrl_alt(letter: u8) -> Hotkey {
    Hotkey { ctrl: true, alt: true, shift: false, key: letter as u16 }
}

const F1: u16 = 0x70;
const F4: u16 = 0x73;
const F24: u16 = 0x87;
const BACKSPACE: u16 = 0x08;
const PAUSE: u16 = 0x13;
const ESCAPE: u16 = 0x1b;
const INSERT: u16 = 0x2d;
const DELETE: u16 = 0x2e;
const SCROLL_LOCK: u16 = 0x91;

/// Клавиши, чьё имя не складывается из буквы или номера.
const NAMES: [(u16, &str); 27] = [
    (PAUSE, "Pause"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "←"),
    (0x26, "↑"),
    (0x27, "→"),
    (0x28, "↓"),
    (INSERT, "Insert"),
    (DELETE, "Delete"),
    (0x6a, "Num*"),
    (0x6b, "Num+"),
    (0x6d, "Num-"),
    (0x6e, "Num."),
    (0x6f, "Num/"),
    (SCROLL_LOCK, "ScrollLock"),
    (0xba, ";"),
    (0xbb, "="),
    (0xbc, ","),
    (0xbd, "-"),
    (0xbe, "."),
    (0xbf, "/"),
    (0xc0, "`"),
    (0xdb, "["),
    (0xdc, "\\"),
    (0xdd, "]"),
];

fn key_name(key: u16) -> Option<String> {
    match key {
        0x30..=0x39 | 0x41..=0x5a => Some((key as u8 as char).to_string()),
        0x60..=0x69 => Some(format!("Num{}", key - 0x60)),
        F1..=F24 => Some(format!("F{}", key - F1 + 1)),
        _ => NAMES.iter().find(|(code, _)| *code == key).map(|(_, name)| name.to_string()),
    }
}

/// Клавиша вместе с Ctrl, Alt и Shift.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Код клавиши Windows: он не зависит от раскладки.
    pub key: u16,
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if on {
                f.write_str(name)?;
            }
        }
        f.write_str(&key_name(self.key).unwrap_or_default())
    }
}

impl Hotkey {
    pub fn parse(text: &str) -> Option<Self> {
        let mut out = Hotkey::default();
        let mut rest = text.trim();
        loop {
            // Имя клавиши само может содержать плюс, поэтому отрезаем только известное.
            if let Some(tail) = rest.strip_prefix("Ctrl+") {
                (out.ctrl, rest) = (true, tail);
            } else if let Some(tail) = rest.strip_prefix("Alt+") {
                (out.alt, rest) = (true, tail);
            } else if let Some(tail) = rest.strip_prefix("Shift+") {
                (out.shift, rest) = (true, tail);
            } else {
                break;
            }
        }
        out.key = (1..=0xfe).find(|&key| key_name(key).is_some_and(|name| name.eq_ignore_ascii_case(rest)))?;
        out.check().ok()
    }

    /// Горячая клавиша действует во всех программах сразу, поэтому не всякая годится.
    fn check(self) -> Result<Self, &'static str> {
        if key_name(self.key).is_none() {
            return Err("Эта клавиша не подойдёт, попробуйте другую");
        }
        let harmless_alone = matches!(self.key, F1..=F24 | INSERT | PAUSE | SCROLL_LOCK);
        if !harmless_alone && !self.ctrl && !self.alt {
            return Err("Добавьте Ctrl или Alt, иначе эта клавиша перестанет работать в других программах");
        }
        let copy_paste = self.ctrl && !self.alt && !self.shift && b"ACVXZ".iter().any(|&c| c as u16 == self.key);
        let close = self.alt && !self.ctrl && !self.shift && self.key == F4;
        if copy_paste || close {
            return Err("Это сочетание нужно всем программам, выберите другое");
        }
        Ok(self)
    }
}

/// Что значит нажатие, пока ждём новое сочетание.
#[derive(PartialEq, Debug)]
pub enum Pressed {
    /// Пока только Ctrl, Alt или Shift.
    Wait,
    Cancel,
    Clear,
    Take(Hotkey),
    Refuse(&'static str),
}

pub fn read(pressed: Hotkey) -> Pressed {
    let bare = !pressed.ctrl && !pressed.alt && !pressed.shift;
    match pressed.key {
        // Shift, Ctrl, Alt и Windows, в том числе отдельно левые и правые.
        0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5 => Pressed::Wait,
        ESCAPE => Pressed::Cancel,
        DELETE | BACKSPACE if bare => Pressed::Clear,
        _ => pressed.check().map_or_else(Pressed::Refuse, Pressed::Take),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Hotkey = Hotkey { ctrl: false, alt: false, shift: false, key: 0 };
    const CTRL: Hotkey = Hotkey { ctrl: true, ..NONE };
    const ALT: Hotkey = Hotkey { alt: true, ..NONE };
    const SHIFT: Hotkey = Hotkey { shift: true, ..NONE };

    fn with(modifiers: Hotkey, key: u16) -> Hotkey {
        Hotkey { key, ..modifiers }
    }

    #[test]
    fn names_are_unique_and_survive_the_file() {
        let mut seen = Vec::new();
        for key in 1..=0xfe {
            let Some(name) = key_name(key) else { continue };
            assert!(!seen.contains(&name), "{name}");
            seen.push(name);
            for shift in [false, true] {
                let hotkey = Hotkey { ctrl: true, alt: true, shift, key };
                assert_eq!(Hotkey::parse(&hotkey.to_string()), Some(hotkey), "{hotkey}");
            }
        }
        assert_eq!(DEFAULT[0].unwrap().to_string(), "Ctrl+Alt+F");
        assert_eq!(Hotkey::parse("Shift+Ctrl+f9").unwrap().to_string(), "Ctrl+Shift+F9");
        for bad in ["", "Ctrl+", "Ctrl+Alt", "F", "Shift+F+", "Ctrl+C", "Win+F", "F25", "мусор"] {
            assert_eq!(Hotkey::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn typing_keys_need_a_modifier() {
        let f = b'F' as u16;
        assert!(matches!(read(with(NONE, f)), Pressed::Refuse(_)));
        assert!(matches!(read(with(SHIFT, f)), Pressed::Refuse(_)), "это просто большая буква");
        assert_eq!(read(with(ALT, f)), Pressed::Take(with(ALT, f)));
        assert_eq!(read(with(NONE, F1 + 8)), Pressed::Take(with(NONE, F1 + 8)));
        assert_eq!(read(with(SHIFT, F4)), Pressed::Take(with(SHIFT, F4)));
        assert!(matches!(read(with(ALT, F4)), Pressed::Refuse(_)), "закрывает окна");
        assert!(matches!(read(with(CTRL, b'V' as u16)), Pressed::Refuse(_)), "вставка");
        assert!(matches!(read(with(CTRL, 0x20)), Pressed::Refuse(_)), "пробел");
    }

    #[test]
    fn service_keys_while_waiting() {
        for key in [0x10, 0x11, 0x12, 0x5b, 0xa4] {
            assert_eq!(read(with(CTRL, key)), Pressed::Wait);
        }
        assert_eq!(read(with(NONE, ESCAPE)), Pressed::Cancel);
        assert_eq!((read(with(NONE, DELETE)), read(with(NONE, BACKSPACE))), (Pressed::Clear, Pressed::Clear));
        assert_eq!(read(with(CTRL, DELETE)), Pressed::Take(with(CTRL, DELETE)));
    }

    #[test]
    fn defaults_are_allowed_and_differ() {
        for (i, key) in DEFAULT.iter().enumerate() {
            let Some(key) = key else { continue };
            assert_eq!(key.check(), Ok(*key));
            assert!(!DEFAULT[i + 1..].contains(&Some(*key)));
        }
    }
}
