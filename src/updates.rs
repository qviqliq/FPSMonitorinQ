//! Обновления программы из релизов на GitHub.
//!
//! Проверка и скачивание идут в своём потоке, окно настроек лишь показывает состояние.
//! Без нажатия кнопки ничего не ставится.

mod https;

use std::fmt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

const REPOSITORY: &str = "qviqliq/FPSMonitorinQ";
/// Так файл называется в релизе.
const SETUP: &str = "FPSMonitorinQ-Setup.exe";
/// А так мы кладём его рядом с программой: в её папку посторонним не записать.
const SAVED: &str = "FPSMonitorinQ-Update.exe";

/// При запуске Windows сеть появляется не сразу, да и мешать в эту минуту незачем.
const FIRST: Duration = Duration::from_secs(15);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const HOUR: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub struct Version([u32; 3]);

impl Version {
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version([0; 3]))
    }

    /// Только `1.2.3` или `v1.2.3`: из этого текста потом складывается адрес.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut next = || parts.next().filter(|p| p.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
        let version = Version([next()?, next()?, next()?]);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Release {
    version: Version,
    /// Тег на GitHub, как он там записан.
    tag: String,
    /// SHA-256 установщика.
    digest: String,
}

impl Release {
    /// Разбирает ответ GitHub о последнем релизе. Кавычки внутри описания там
    /// экранированы, поэтому спутать его текст с полями нельзя.
    fn parse(json: &str) -> Option<Self> {
        let tag = field(json, "tag_name")?;
        let setup = json.match_indices("\"name\"").map(|(at, _)| &json[at..]).find(|rest| field(rest, "name") == Some(SETUP))?;
        // Дальше адреса этого файла идут уже поля следующего.
        let setup = &setup[..setup.find("\"browser_download_url\"")?];
        let digest = field(setup, "digest")?.strip_prefix("sha256:")?;
        Some(Release { version: Version::parse(tag)?, tag: tag.into(), digest: digest.to_lowercase() })
    }
}

/// Значение первого текстового поля с таким именем.
fn field<'a>(json: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("\"{name}\"");
    let rest = json[json.find(&key)? + key.len()..].trim_start().strip_prefix(':')?.trim_start();
    rest.strip_prefix('"')?.split('"').next()
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Idle,
    Checking,
    Latest,
    Available(Release),
    /// Сколько процентов уже скачано.
    Downloading(u32),
    Installing,
    Failed(&'static str),
}

impl State {
    fn busy(&self) -> bool {
        matches!(self, State::Checking | State::Downloading(_) | State::Installing)
    }

    /// Что происходит, одной строкой, и нужно ли её выделить.
    pub fn note(&self) -> (String, bool) {
        let mine = Version::current();
        match self {
            State::Idle => (format!("Сейчас стоит версия {mine}"), false),
            State::Checking => ("Проверяю…".into(), false),
            State::Latest => (format!("Версия {mine}, новее пока нет"), false),
            State::Available(release) => (format!("Вышла версия {}, у вас {mine}", release.version), true),
            State::Downloading(_) => ("Скачиваю обновление…".into(), false),
            State::Installing => ("Устанавливаю, программа перезапустится".into(), true),
            State::Failed(why) => (why.to_string(), true),
        }
    }

    /// Надпись на кнопке.
    pub fn action(&self) -> String {
        match self {
            State::Available(release) if installed() => format!("Обновить до {}", release.version),
            State::Available(_) => "Открыть страницу".into(),
            State::Downloading(percent) => format!("Скачано {percent}%"),
            State::Installing => "Устанавливаю…".into(),
            State::Checking => "Проверяю…".into(),
            State::Idle | State::Latest | State::Failed(_) => "Проверить сейчас".into(),
        }
    }
}

pub struct Updates {
    state: Arc<Mutex<State>>,
    started: Instant,
    /// Когда проверяли сами, без просьбы.
    checked: Option<Instant>,
    tidied: bool,
    announced: Option<Version>,
}

impl Updates {
    pub fn new() -> Self {
        Updates { state: Arc::new(Mutex::new(State::Idle)), started: Instant::now(), checked: None, tidied: false, announced: None }
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    /// Вызывать время от времени. Возвращает новую версию, о которой ещё не говорили.
    pub fn tick(&mut self, automatic: bool) -> Option<Version> {
        if self.started.elapsed() < FIRST {
            return None;
        }
        if !std::mem::replace(&mut self.tidied, true) && installed() {
            // Установщик прошлого обновления: сам себя он удалить не может.
            if let Some(file) = beside(SAVED) {
                let _ = std::fs::remove_file(file);
            }
        }
        let state = self.state();
        if let State::Available(Release { version, .. }) = state {
            let fresh = automatic && self.announced != Some(version);
            return fresh.then(|| *self.announced.insert(version));
        }
        let pause = if matches!(state, State::Failed(_)) { HOUR } else { DAY };
        if automatic && !state.busy() && self.checked.is_none_or(|t| t.elapsed() >= pause) {
            self.checked = Some(Instant::now());
            self.check();
        }
        None
    }

    /// Нажали кнопку: проверить, а если новая версия уже найдена — поставить её.
    pub fn press(&mut self) {
        match self.state() {
            State::Available(release) if installed() => {
                self.work(State::Downloading(0), move |state| install(&release, state).unwrap_or_else(State::Failed));
            }
            State::Available(release) => {
                // Через Проводник: иначе браузер открылся бы с правами администратора.
                let page = format!("https://github.com/{REPOSITORY}/releases/tag/{}", release.tag);
                let _ = Command::new("explorer.exe").arg(page).spawn();
            }
            state if !state.busy() => self.check(),
            _ => {}
        }
    }

    fn check(&self) {
        self.work(State::Checking, |_| latest().unwrap_or_else(State::Failed));
    }

    /// Ставит состояние `now`, а когда работа в своём потоке закончится — её итог.
    fn work(&self, now: State, job: impl FnOnce(&Mutex<State>) -> State + Send + 'static) {
        *lock(&self.state) = now;
        let state = self.state.clone();
        std::thread::spawn(move || {
            let result = job(&state);
            *lock(&state) = result;
        });
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|broken| broken.into_inner())
}

fn beside(name: &str) -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name(name))
}

/// Поставлена установщиком, а не просто лежит в папке.
fn installed() -> bool {
    beside("unins000.exe").is_some_and(|file| file.exists())
}

fn latest() -> Result<State, &'static str> {
    let json = https::get("api.github.com", &format!("/repos/{REPOSITORY}/releases/latest"), 1 << 20, |_| {})
        .map_err(|_| "GitHub не отвечает, попробуйте позже")?;
    let release = Release::parse(&String::from_utf8_lossy(&json)).ok_or("Не удалось разобрать ответ GitHub")?;
    Ok(if release.version > Version::current() { State::Available(release) } else { State::Latest })
}

/// Скачивает установщик, сверяет с GitHub и запускает. Он сам закроет программу и откроет новую.
fn install(release: &Release, state: &Mutex<State>) -> Result<State, &'static str> {
    let path = format!("/{REPOSITORY}/releases/download/{}/{SETUP}", release.tag);
    let setup = https::get("github.com", &path, 64 << 20, |percent| *lock(state) = State::Downloading(percent))
        .map_err(|_| "Не удалось скачать, попробуйте ещё раз")?;
    if sha256(&setup) != release.digest {
        return Err("Файл скачался с ошибкой, попробуйте ещё раз");
    }
    let file = beside(SAVED).ok_or("Не нашлась папка программы")?;
    std::fs::write(&file, &setup).map_err(|_| "Нужен запуск от имени администратора")?;
    *lock(state) = State::Installing;
    // /UPDATE понимает наш installer.iss: после установки программа откроется снова.
    let _ = Command::new(&file).args(["/SILENT", "/NORESTART", "/UPDATE=1"]).status();
    // Всё удалось бы — нас бы уже закрыли.
    Err("Обновление не установилось")
}

fn sha256(data: &[u8]) -> String {
    let mut hash = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) };
    if status.is_err() {
        return String::new();
    }
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"url":"x","tag_name":"v0.10.2","name":"FPSMonitorinQ 0.10.2","assets":[
        {"name":"FPSMonitorinQ.exe","digest":"sha256:aa","browser_download_url":"u"},
        {"name": "FPSMonitorinQ-Setup.exe","uploader":{"login":"q"},"digest": "sha256:BB","browser_download_url":"u"}],
        "body":"\"tag_name\":\"v9.9.9\" \"name\":\"FPSMonitorinQ-Setup.exe\""}"#;

    #[test]
    fn finds_the_installer_in_the_answer() {
        let release = Release::parse(ANSWER).unwrap();
        assert_eq!((release.version, release.tag.as_str(), release.digest.as_str()), (Version([0, 10, 2]), "v0.10.2", "bb"));
        assert_eq!(Release::parse(&ANSWER.replace("\"digest\": \"sha256:BB\",", "")), None, "без суммы не верим");
        assert_eq!(Release::parse(&ANSWER.replace("-Setup", "-Other")), None);
        assert_eq!(Release::parse("{\"message\":\"Not Found\"}"), None);
    }

    #[test]
    fn versions_compare_as_numbers() {
        let v = |text| Version::parse(text).unwrap();
        assert!(v("v0.10.0") > v("0.9.9") && v("1.0.0") > v("0.99.99"));
        assert!(Version::current() > v("0.5.0"));
        for bad in ["", "v1", "1.2", "1.2.3.4", "1.2.3-beta", "1.2./x", "1.+2.3", "1..3"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn digest_matches_the_standard() {
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn stays_quiet_when_switched_off() {
        let mut updates = Updates::new();
        assert_eq!(updates.tick(true), None, "сразу после запуска не проверяем");
        assert!(updates.checked.is_none());
        let Some(earlier) = updates.started.checked_sub(FIRST) else { return };
        updates.started = earlier;
        *lock(&updates.state) = State::Available(Release::parse(ANSWER).unwrap());
        assert_eq!(updates.tick(false), None);
        assert_eq!(updates.tick(true), Some(Version([0, 10, 2])));
        assert_eq!(updates.tick(true), None, "об одной версии говорим один раз");
    }
}