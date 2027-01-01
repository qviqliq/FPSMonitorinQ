//! Опрос железа. Идёт раз в секунду в своём потоке, чтобы медленный ответ драйвера
//! не подвешивал оверлей.

mod counters;
mod cpu_temp;
mod gpu;

use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use counters::{Counter, Query};
use cpu_temp::Thermometer;
use gpu::Gpus;
use crate::stats::{Cpu, Hardware};

#[derive(Default)]
pub struct Shared {
    latest: Mutex<Option<(Instant, Hardware)>>,
    /// Процесс игры: по нему выбираем видеокарту, если их несколько.
    pub game: AtomicU32,
}

impl Shared {
    /// Драйвер может зависнуть; старые цифры за свежие не выдаём.
    pub fn latest(&self) -> Hardware {
        let latest = self.latest.lock().ok().and_then(|slot| slot.clone());
        latest.filter(|(at, _)| at.elapsed() < Duration::from_secs(5)).map(|(_, hw)| hw).unwrap_or_default()
    }
}

pub fn spawn() -> Arc<Shared> {
    let shared = Arc::new(Shared::default());
    let out = shared.clone();
    std::thread::spawn(move || {
        let mut processor = Processor::new();
        let mut gpus = Gpus::new();
        // Первые цифры показываем поскорее, дальше раз в секунду.
        let mut pause = Duration::from_millis(300);
        loop {
            std::thread::sleep(pause);
            pause = Duration::from_secs(1);
            let (mem_used, mem_total) = memory();
            let gpu = gpus.read(out.game.load(Ordering::Relaxed));
            let hw = Hardware { cpu: processor.read(), mem_used, mem_total, gpu };
            if let Ok(mut slot) = out.latest.lock() {
                *slot = Some((Instant::now(), hw));
            }
        }
    });
    shared
}

struct Processor {
    times: (u64, u64),
    query: Option<Query>,
    cores: Option<Counter>,
    base: Option<Counter>,
    boost: Option<Counter>,
    thermometer: Thermometer,
}

impl Processor {
    fn new() -> Self {
        let query = Query::new();
        let add = |path| query.as_ref().and_then(|q| q.add(path));
        let (cores, base, boost) = (
            add(w!(r"\Processor Information(*)\% Processor Time")),
            add(w!(r"\Processor Information(_Total)\Processor Frequency")),
            add(w!(r"\Processor Information(_Total)\% Processor Performance")),
        );
        if let Some(q) = &query {
            q.collect();
        }
        Processor { times: cpu_times(), query, cores, base, boost, thermometer: Thermometer::default() }
    }

    fn read(&mut self) -> Cpu {
        let times = cpu_times();
        let mut cpu = Cpu { load: cpu_load(self.times, times), ..Default::default() };
        self.times = times;
        if self.query.as_ref().is_some_and(Query::collect) {
            cpu.core_load = self.cores.as_ref().and_then(|c| busiest(&c.values()));
            let total = |c: &Option<Counter>| c.as_ref().and_then(|c| c.value("_Total"));
            // Windows сообщает базовую частоту и процент от неё с учётом разгона.
            cpu.clock_mhz = total(&self.base)
                .zip(total(&self.boost))
                .map(|(base, percent)| (base * percent / 100.0) as u32)
                .filter(|mhz| *mhz > 0);
        }
        self.thermometer.fill(&mut cpu);
        cpu
    }
}

/// Имена экземпляров: «0,5» — поток, «0,_Total» и «_Total» — суммы.
fn busiest(values: &[(String, f64)]) -> Option<f32> {
    values.iter().filter(|(name, _)| !name.contains("_Total")).map(|(_, v)| v.clamp(0.0, 100.0) as f32).reduce(f32::max)
}

/// (простой, всего) с момента запуска системы.
fn cpu_times() -> (u64, u64) {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
        return (0, 0);
    }
    let value = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    // Время ядра уже включает простой.
    (value(idle), value(kernel) + value(user))
}

fn cpu_load(before: (u64, u64), after: (u64, u64)) -> f32 {
    let total = after.1.saturating_sub(before.1);
    if total == 0 {
        return 0.0;
    }
    let idle = after.0.saturating_sub(before.0).min(total);
    100.0 * (total - idle) as f32 / total as f32
}

fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    match unsafe { GlobalMemoryStatusEx(&mut m) } {
        Ok(()) => (m.ullTotalPhys - m.ullAvailPhys, m.ullTotalPhys),
        Err(_) => (0, 0),
    }
}

/// Повторяет проверку, пока она не удастся. Между попытками ждёт, когда Windows сдвинет
/// свои счётчики (до 16 мс), так что на всё уходит не больше нескольких секунд.
#[cfg(test)]
pub fn eventually(mut ready: impl FnMut() -> bool) -> bool {
    (0..200).any(|_| {
        let before = cpu_times();
        while cpu_times() == before {
            std::thread::yield_now();
        }
        ready()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_load_from_deltas() {
        assert_eq!(cpu_load((100, 1000), (150, 1200)), 75.0);
        assert_eq!(cpu_load((0, 0), (0, 0)), 0.0);
    }

    #[test]
    fn busiest_thread_ignores_totals() {
        let v = |name: &str, load| (name.to_string(), load);
        assert_eq!(busiest(&[v("0,0", 12.0), v("0,1", 88.0), v("0,_Total", 99.0), v("_Total", 99.0)]), Some(88.0));
        assert_eq!(busiest(&[v("_Total", 50.0)]), None);
    }

    #[test]
    fn this_computer_reports_sane_values() {
        let (used, total) = memory();
        assert!(total > 1 << 30 && used < total);
        let mut processor = Processor::new();
        // За слишком короткий промежуток счётчики Windows иногда ещё ничего не насчитали.
        let sane = eventually(|| {
            let cpu = processor.read();
            println!("{cpu:?}");
            assert!((0.0..=100.0).contains(&cpu.load));
            cpu.core_load.is_some_and(|c| (0.0..=100.0).contains(&c))
                && cpu.clock_mhz.is_some_and(|mhz| (400..8000).contains(&mhz))
        });
        assert!(sane, "нет загрузки ядер или частоты");
    }
}
