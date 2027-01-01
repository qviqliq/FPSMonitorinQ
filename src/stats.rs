//! Статистика кадров и перевод цифр на человеческий язык.
//! Здесь нет вызовов Windows, поэтому всё проверяется обычными тестами.

use std::collections::VecDeque;
use std::sync::Arc;

/// Время считаем в единицах по 100 нс, как принято в Windows.
pub const SECOND: i64 = 10_000_000;
const MS: f32 = 10_000.0;

/// Сколько истории храним: по ней считаются просадки.
const KEEP: i64 = 30 * SECOND;
/// Пауза длиннее этой (сворачивание, загрузка уровня) начинает историю заново.
const GAP: i64 = 2 * SECOND;
/// Если кадров нет дольше этого, приложение считается остановившимся.
const STALE: i64 = 3 * SECOND / 2;
/// Меньше кадров за секунду бывает у обычных окон, а не у игр.
pub const MIN_FRAMES: usize = 5;
/// По стольким последним секундам судим, ровно ли идут кадры прямо сейчас.
const PACE: i64 = 3 * SECOND;
/// Задержку короче этой глазом не заметить, мс.
const NOTICEABLE: f32 = 8.0;

pub const GRAPH_SECONDS: i64 = 10;
pub const GRAPH_POINTS: usize = 120;

#[derive(Default)]
pub struct FrameHistory {
    times: VecDeque<i64>,
}

#[derive(Clone, Debug)]
pub struct FrameStats {
    pub fps: f32,
    pub frame_ms: f32,
    /// Среднее за последние 30 секунд.
    pub avg_fps: f32,
    /// FPS в худшем 1% кадров. `None`, пока кадров мало для честной оценки.
    pub low_fps: Option<f32>,
    /// Разброс времени кадра: p95 / медиана. 1.0 — идеально ровно.
    pub spread: f32,
    /// Сколько заметных рывков было за время графика.
    pub hitches: usize,
    /// Самый долгий кадр в каждом отрезке последних секунд, мс.
    pub graph: Vec<f32>,
}

impl FrameHistory {
    pub fn push(&mut self, t: i64) {
        match self.times.back() {
            Some(&last) if t - last > GAP => self.times.clear(),
            // Буферы разных ядер приходят не строго по порядку.
            Some(&last) if t < last => {
                let at = self.times.partition_point(|&x| x <= t);
                self.times.insert(at, t);
                return;
            }
            _ => {}
        }
        self.times.push_back(t);
        while self.times.front().is_some_and(|&f| t - f > KEEP) {
            self.times.pop_front();
        }
    }

    pub fn last(&self) -> Option<i64> {
        self.times.back().copied()
    }

    /// Сколько кадров пришло за секунду до последнего кадра.
    fn recent(&self) -> usize {
        let Some(last) = self.last() else { return 0 };
        self.times.len() - self.times.partition_point(|&t| t < last - SECOND)
    }

    pub fn is_live(&self, now: i64, min_frames: usize) -> bool {
        self.last().is_some_and(|last| now - last <= STALE) && self.recent() >= min_frames
    }

    /// Длительность кадров начиная с момента `from`, мс.
    fn frames(&self, from: i64) -> Vec<f32> {
        let at = self.times.partition_point(|&t| t < from);
        let times = self.times.range(at..);
        times.clone().zip(times.skip(1)).map(|(a, b)| (b - a) as f32 / MS).collect()
    }

    /// Рисует ли приложение без остановки, как игра. Обычные программы обновляют
    /// окно рывками, по необходимости, и «FPS» у них ничего не значит.
    pub fn is_continuous(&self) -> bool {
        const SLOT: i64 = SECOND / 2;
        let Some(last) = self.last() else { return false };
        let mut slots = [0usize; 6];
        for &t in self.times.iter().rev() {
            match slots.get_mut(((last - t) / SLOT) as usize) {
                Some(slot) => *slot += 1,
                None => break,
            }
        }
        // Один провал прощаем: у игры тоже бывает долгий кадр.
        slots.iter().filter(|&&frames| frames >= 5).count() >= slots.len() - 1
    }

    /// Кадры до `since` в просадки и среднее не идут: свёрнутая игра рисует реже нарочно.
    pub fn summary(&self, now: i64, since: i64, min_frames: usize) -> Option<FrameStats> {
        if !self.is_live(now, min_frames) {
            return None;
        }
        let last = self.last()?;
        let recent = self.recent();
        let first = self.times[self.times.len() - recent];
        if last == first {
            return None;
        }
        let fps = (recent - 1) as f32 * SECOND as f32 / (last - first) as f32;

        let mut frames = self.frames(since);
        frames.sort_unstable_by(f32::total_cmp);
        let low_fps = (frames.len() >= 100).then(|| {
            let worst = &frames[frames.len() - frames.len() / 100..];
            1000.0 * worst.len() as f32 / worst.iter().sum::<f32>()
        });
        let avg_fps = if frames.is_empty() { fps } else { 1000.0 * frames.len() as f32 / frames.iter().sum::<f32>() };

        Some(FrameStats {
            fps,
            frame_ms: 1000.0 / fps,
            avg_fps,
            low_fps,
            spread: spread(self.frames(since.max(last - PACE))),
            hitches: hitches(&self.frames(since.max(last - GRAPH_SECONDS * SECOND))),
            graph: self.graph(last),
        })
    }

    fn graph(&self, last: i64) -> Vec<f32> {
        // Отрезки привязаны к абсолютному времени, иначе график «дрожит».
        let width = GRAPH_SECONDS * SECOND / GRAPH_POINTS as i64;
        let start = last / width - GRAPH_POINTS as i64 + 1;
        let mut points = vec![0.0f32; GRAPH_POINTS];
        let from = self.times.partition_point(|&t| t / width < start).max(1);
        for i in from..self.times.len() {
            let slot = (self.times[i] / width - start) as usize;
            points[slot] = points[slot].max((self.times[i] - self.times[i - 1]) as f32 / MS);
        }
        // Пустой отрезок посреди данных — это один долгий кадр, тянем соседа.
        let known = points.iter().position(|&p| p > 0.0).unwrap_or(0);
        for i in known + 1..points.len() {
            if points[i] == 0.0 {
                points[i] = points[i - 1];
            }
        }
        points.drain(..known);
        points
    }
}

fn median(frames: &[f32]) -> f32 {
    let mut sorted = frames.to_vec();
    sorted.sort_unstable_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
}

fn spread(mut frames: Vec<f32>) -> f32 {
    let middle = median(&frames);
    if middle <= 0.0 {
        return 1.0;
    }
    frames.sort_unstable_by(f32::total_cmp);
    frames[frames.len() * 95 / 100] / middle
}

/// Рывок — кадр заметно дольше соседних с обеих сторон. Поэтому смена темпа, например
/// переход из меню в игру, рывком не считается.
fn hitches(frames: &[f32]) -> usize {
    const NEAR: usize = 8;
    (NEAR / 2..frames.len().saturating_sub(NEAR / 2))
        .filter(|&i| frames[i] > NOTICEABLE)
        .filter(|&i| {
            let before = median(&frames[i.saturating_sub(NEAR)..i]);
            let after = median(&frames[i + 1..(i + 1 + NEAR).min(frames.len())]);
            let usual = before.max(after);
            frames[i] > usual * 1.8 && frames[i] > usual + NOTICEABLE
        })
        .count()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Level {
    Good,
    Warning,
    Critical,
}

/// Оценка плавности одним-двумя словами. Границы чуть ниже привычных лимитов в 30 и 50
/// кадров, иначе на самом лимите слово мигало бы от мелкого шума.
pub fn verdict(s: &FrameStats) -> (Level, &'static str) {
    if s.fps < 28.0 {
        (Level::Critical, "Тормозит")
    } else if s.hitches >= 3 {
        (Level::Warning, "Есть рывки")
    } else if s.fps < 48.0 {
        (Level::Warning, "Мало FPS")
    } else {
        (Level::Good, "Плавно")
    }
}

/// Показания видеокарты. `None` — таких данных нет.
#[derive(Clone, Default, Debug)]
pub struct Gpu {
    pub name: Arc<str>,
    pub load: Option<f32>,
    pub temp: Option<f32>,
    pub clock_mhz: Option<u32>,
    pub power_w: Option<f32>,
    /// Потребление в процентах от предела: его Windows знает и без ватт.
    pub power_share: Option<f32>,
    pub fan_rpm: Option<u32>,
    /// Вентилятор в процентах, если оборотов карта не сообщает.
    pub fan_share: Option<u32>,
    pub mem_used: Option<u64>,
    pub mem_total: u64,
    /// Встроенная в процессор: своей видеопамяти нет, берёт общую.
    pub integrated: bool,
}

/// Что с датчиком температуры процессора.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum TempSensor {
    /// Ещё не проверяли.
    #[default]
    Unknown,
    Works,
    NoDriver,
    NoAccess,
    Unsupported,
}

#[derive(Clone, Default, Debug)]
pub struct Cpu {
    pub load: f32,
    /// Загрузка самого занятого потока: игры часто упираются именно в него.
    pub core_load: Option<f32>,
    pub clock_mhz: Option<u32>,
    pub temp: Option<f32>,
    /// Температура, при которой процессор сбрасывает частоту.
    pub temp_limit: Option<f32>,
    pub power_w: Option<f32>,
    pub sensor: TempSensor,
}

#[derive(Clone, Default, Debug)]
pub struct Hardware {
    pub cpu: Cpu,
    pub mem_used: u64,
    pub mem_total: u64,
    pub gpu: Option<Gpu>,
}

pub fn share(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        used as f32 / total as f32
    }
}

impl Cpu {
    pub fn is_hot(&self) -> bool {
        self.temp.is_some_and(|t| t >= self.temp_limit.map_or(95.0, |limit| limit - 2.0))
    }
}

impl Gpu {
    pub fn is_hot(&self) -> bool {
        self.temp.is_some_and(|t| t >= 87.0)
    }

    pub fn memory_is_full(&self) -> bool {
        !self.integrated && self.mem_used.is_some_and(|used| share(used, self.mem_total) >= 0.95)
    }
}

impl Hardware {
    /// Первый опрос прошёл. До него нули значат «ещё не знаем».
    pub fn ready(&self) -> bool {
        self.mem_total > 0
    }

    pub fn memory_is_full(&self) -> bool {
        share(self.mem_used, self.mem_total) >= 0.93
    }
}

/// Похоже ли, что FPS держит ограничитель: кадры идут ровно и точно на привычном числе.
fn is_capped(s: &FrameStats, refresh: Option<f32>) -> bool {
    const LIMITS: [f32; 10] = [30.0, 40.0, 60.0, 75.0, 90.0, 100.0, 120.0, 144.0, 165.0, 240.0];
    let near = |limit: f32| (s.fps - limit).abs() <= (limit * 0.01).max(0.6);
    s.spread < 1.3 && refresh.into_iter().flat_map(|hz| [hz, hz / 2.0]).chain(LIMITS).any(near)
}

/// Подсказка: что сейчас ограничивает FPS и что с этим делать. Если всё и так плавно,
/// ничего менять не советует. `refresh` — частота монитора.
pub fn hint(s: &FrameStats, hw: &Hardware, refresh: Option<f32>) -> &'static str {
    let smooth = verdict(s).0 == Level::Good;
    if hw.memory_is_full() {
        return "Мало памяти: закройте лишнее";
    }
    if hw.cpu.is_hot() {
        return "Процессор перегревается";
    }
    let Some(gpu) = &hw.gpu else {
        return "";
    };
    if gpu.is_hot() {
        return "Видеокарта перегревается";
    }
    if gpu.memory_is_full() {
        return if smooth { "Видеопамять почти полная" } else { "Мало видеопамяти: снизьте текстуры" };
    }
    let Some(load) = gpu.load else {
        return "";
    };
    if load >= 93.0 {
        if smooth {
            "Видеокарта работает в полную силу"
        } else {
            "Упор в видеокарту: снизьте графику"
        }
    } else if load >= 85.0 {
        "Видеокарта почти на пределе"
    } else if is_capped(s, refresh) {
        "Похоже, FPS держит лимит или V-Sync"
    } else if hw.cpu.core_load.is_some_and(|load| load >= 90.0) {
        "Упор в одно ядро процессора"
    } else {
        "Больше FPS не даёт процессор или лимит"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steady(ms: f64, seconds: f64) -> FrameHistory {
        let mut h = FrameHistory::default();
        let step = ms * 10_000.0;
        for i in 0..(seconds * 1000.0 / ms) as i64 {
            h.push(SECOND * 1000 + (i as f64 * step) as i64);
        }
        h
    }

    fn stats(h: &FrameHistory) -> FrameStats {
        h.summary(h.last().unwrap(), i64::MIN, MIN_FRAMES).unwrap()
    }

    /// Дописывает `seconds` секунд кадров по `ms` миллисекунд.
    fn go_on(h: &mut FrameHistory, ms: f64, seconds: f64) {
        let start = h.last().unwrap_or(SECOND * 1000);
        for i in 1..=(seconds * 1000.0 / ms) as i64 {
            h.push(start + (i as f64 * ms * 10_000.0) as i64);
        }
    }

    #[test]
    fn change_of_pace_is_not_stutter() {
        // Меню 60 FPS, игра 144, свернули на 5 секунд до 30, вернулись.
        let mut h = steady(1000.0 / 60.0, 10.0);
        for (fps, seconds) in [(144.0, 0.5), (144.0, 5.0), (30.0, 5.0), (144.0, 0.5), (144.0, 8.0)] {
            go_on(&mut h, 1000.0 / fps, seconds);
            assert_eq!(stats(&h).hitches, 0, "{fps}");
        }
        assert_eq!(verdict(&stats(&h)), (Level::Good, "Плавно"));
        assert!(stats(&h).low_fps.unwrap() < 31.0);
        // С момента возвращения в игру просадок не было.
        let last = h.last().unwrap();
        let back = h.summary(last, last - 8 * SECOND, MIN_FRAMES).unwrap();
        assert!((back.low_fps.unwrap() - 144.0).abs() < 1.0 && (back.avg_fps - 144.0).abs() < 1.0);
        let just_now = h.summary(last, last + 1, MIN_FRAMES).unwrap();
        assert!(just_now.low_fps.is_none() && (just_now.avg_fps - 144.0).abs() < 1.0);
    }

    #[test]
    fn one_pause_is_forgiven_but_three_are_stutter() {
        let mut h = steady(1000.0 / 144.0, 5.0);
        for pauses in 1..=3 {
            let resume = h.last().unwrap() + 3 * SECOND / 10;
            h.push(resume);
            go_on(&mut h, 1000.0 / 144.0, 2.0);
            assert_eq!(stats(&h).hitches, pauses);
            assert_eq!(verdict(&stats(&h)).1, if pauses < 3 { "Плавно" } else { "Есть рывки" });
        }
        // Пропуск одного кадра на 500 FPS глазом не виден.
        let mut fast = steady(2.0, 5.0);
        for _ in 0..5 {
            let next = fast.last().unwrap() + 60_000;
            fast.push(next);
            go_on(&mut fast, 2.0, 0.5);
        }
        assert_eq!(stats(&fast).hitches, 0);
    }

    #[test]
    fn word_does_not_blink_on_a_frame_limit() {
        for (limit, word) in [(30.0, "Мало FPS"), (50.0, "Плавно")] {
            for i in 0..200 {
                let shift = (i as f64 * 0.7).sin() * 0.4;
                let s = FrameStats { fps: (limit + shift) as f32, ..stats(&steady(1000.0 / limit, 2.0)) };
                assert_eq!(verdict(&s).1, word);
            }
        }
        assert_eq!(verdict(&stats(&steady(40.0, 3.0))).1, "Тормозит");
    }

    #[test]
    fn crawling_game_still_has_numbers() {
        let h = steady(1000.0 / 3.5, 10.0);
        let last = h.last().unwrap();
        assert!(h.summary(last, i64::MIN, MIN_FRAMES).is_none());
        assert!((h.summary(last, i64::MIN, 2).unwrap().fps - 3.5).abs() < 0.1);
    }

    #[test]
    fn frame_limit_is_recognised_by_its_number() {
        let at = |fps: f64| stats(&steady(1000.0 / fps, 5.0));
        assert!(is_capped(&at(60.0), None) && is_capped(&at(59.94), Some(59.0)));
        assert!(is_capped(&at(170.0), Some(170.0)) && !is_capped(&at(170.0), Some(144.0)));
        assert!(is_capped(&at(85.0), Some(170.0)), "половина частоты монитора");
        assert!(!is_capped(&at(97.0), Some(144.0)), "ровно, но это не лимит");
        assert!(!is_capped(&FrameStats { spread: 1.6, ..at(60.0) }, Some(60.0)));
    }

    #[test]
    fn steady_rate_is_measured_exactly() {
        for fps in [30.0, 60.0, 144.0, 500.0] {
            let s = stats(&steady(1000.0 / fps, 5.0));
            assert!((s.fps - fps as f32).abs() < 0.1, "{fps}: {}", s.fps);
            assert!((s.avg_fps - fps as f32).abs() < 0.1);
            assert!((s.low_fps.unwrap() - fps as f32).abs() < 0.5);
            assert!(s.spread < 1.01);
            assert_eq!(verdict(&s).0, if fps >= 50.0 { Level::Good } else { Level::Warning });
            assert_eq!(s.hitches, 0);
        }
    }

    #[test]
    fn hitches_show_up_as_low_fps_and_on_graph() {
        let mut h = FrameHistory::default();
        let mut t = SECOND;
        for i in 0..1000 {
            t += if i % 50 == 49 { 500_000 } else { 100_000 }; // 10 мс, каждый 50-й кадр 50 мс
            h.push(t);
        }
        let s = stats(&h);
        assert!((s.low_fps.unwrap() - 20.0).abs() < 0.1);
        assert_eq!(verdict(&s), (Level::Warning, "Есть рывки"));
        assert!(s.graph.iter().any(|&ms| (ms - 50.0).abs() < 0.1));
    }

    #[test]
    fn out_of_order_events_do_not_break_result() {
        let mut h = FrameHistory::default();
        for i in 0..300i64 {
            let i = if i % 2 == 0 { i + 1 } else { i - 1 }; // соседние кадры переставлены
            h.push(SECOND + i * 100_000);
        }
        let s = stats(&h);
        assert!((s.fps - 100.0).abs() < 0.1);
        assert!(s.spread < 1.01);
    }

    #[test]
    fn long_pause_restarts_history() {
        let mut h = steady(10.0, 5.0);
        let resume = h.last().unwrap() + 20 * SECOND;
        for i in 0..200 {
            h.push(resume + i * 100_000);
        }
        assert!((stats(&h).low_fps.unwrap() - 100.0).abs() < 0.5);
    }

    #[test]
    fn stopped_or_idle_app_is_not_a_game() {
        let h = steady(10.0, 5.0);
        assert!(h.summary(h.last().unwrap() + 2 * SECOND, i64::MIN, MIN_FRAMES).is_none());
        assert!(FrameHistory::default().summary(0, i64::MIN, 0).is_none());
        let idle = steady(500.0, 10.0);
        assert!(idle.summary(idle.last().unwrap(), i64::MIN, MIN_FRAMES).is_none());
    }

    #[test]
    fn game_draws_continuously_and_desktop_app_does_not() {
        assert!(steady(1000.0 / 30.0, 5.0).is_continuous());
        assert!(!steady(1000.0 / 60.0, 1.0).is_continuous(), "ещё рано судить");

        let mut hitch = steady(10.0, 5.0);
        let resume = hitch.last().unwrap() + 4 * SECOND / 10;
        for i in 0..100 {
            hitch.push(resume + i * 100_000);
        }
        assert!(hitch.is_continuous(), "один долгий кадр не превращает игру в программу");

        // Программа: всплески по 12 кадров раз в секунду.
        let mut app = FrameHistory::default();
        for burst in 0..10 {
            for i in 0..12 {
                app.push(SECOND * (burst + 1) + i * 166_667);
            }
        }
        assert!(app.is_live(app.last().unwrap(), MIN_FRAMES));
        assert!(!app.is_continuous());
    }

    #[test]
    fn hint_names_the_limit() {
        let hint = |s: &FrameStats, hw: &Hardware| super::hint(s, hw, None);
        let s = stats(&steady(10.0, 5.0));
        let slow = stats(&steady(1000.0 / 37.0, 5.0));
        let hw = |load| Hardware {
            mem_used: 10,
            mem_total: 32,
            gpu: Some(Gpu { load: Some(load), temp: Some(60.0), mem_used: Some(4), mem_total: 8, ..Default::default() }),
            ..Default::default()
        };
        assert!(hint(&slow, &hw(98.0)).contains("снизьте графику"));
        assert!(!hint(&s, &hw(98.0)).contains("снизьте"), "и так плавно: менять нечего");
        assert!(hint(&slow, &hw(88.0)).contains("почти на пределе"));
        assert!(hint(&s, &hw(40.0)).contains("лимит"));
        let uneven = FrameStats { spread: 1.6, ..s.clone() };
        assert!(hint(&uneven, &hw(40.0)).contains("процессор"));
        let mut one_core = hw(40.0);
        one_core.cpu.core_load = Some(97.0);
        assert!(hint(&uneven, &one_core).contains("одно ядро"));

        let mut full = hw(60.0);
        full.gpu.as_mut().unwrap().mem_used = Some(8);
        assert!(hint(&slow, &full).contains("снизьте текстуры") && !hint(&s, &full).contains("снизьте"));
        let mut silent = hw(0.0);
        silent.gpu.as_mut().unwrap().load = None;
        assert_eq!(hint(&s, &silent), "", "загрузка неизвестна: не гадаем");

        let mut hot = hw(98.0);
        hot.cpu = Cpu { temp: Some(89.0), temp_limit: Some(90.0), ..Default::default() };
        assert!(hint(&s, &hot).contains("Процессор перегревается"));
        hot.cpu.temp_limit = None;
        assert!(!hint(&s, &hot).contains("перегревается"), "без известного предела 89° ещё не повод пугать");

        // У встроенной видеокарты «полная» память — норма, пугать не нужно.
        let mut shared = hw(40.0);
        shared.gpu = Some(Gpu { load: Some(40.0), mem_used: Some(8), mem_total: 8, integrated: true, ..Default::default() });
        assert!(!hint(&s, &shared).contains("Видеопамять"));
        assert_eq!(hint(&s, &Hardware { mem_total: 32, ..Default::default() }), "");
    }
}
