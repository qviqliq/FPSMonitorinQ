//! Придуманные кадры для `--demo` и для проверки внешнего вида.

use crate::stats::{FrameHistory, FrameStats, MIN_FRAMES, SECOND};

/// Статистика игры, которая к моменту `end` рисует кадры уже 15 секунд.
pub fn stats_at(end: i64, fps: f64, hitches: bool) -> FrameStats {
    let mut history = FrameHistory::default();
    let step = SECOND as f64 / fps;
    let first = ((end - 15 * SECOND) as f64 / step) as i64;
    let mut t = i64::MIN;
    for i in first..=(end as f64 / step) as i64 {
        // Небольшой повторяемый шум: у настоящих игр кадры тоже не идеальны.
        let noise = ((i.wrapping_mul(7919) % 101) as f64 / 101.0 - 0.5) * 0.16;
        let next = ((i as f64 + noise) * step) as i64;
        if hitches && i % 97 < 4 {
            continue;
        }
        t = next.max(t + 1);
        history.push(t);
    }
    history.summary(t, i64::MIN, MIN_FRAMES).expect("в демо всегда есть кадры")
}

#[cfg(test)]
pub fn stats(fps: f64, hitches: bool) -> FrameStats {
    stats_at(1000 * SECOND, fps, hitches)
}
