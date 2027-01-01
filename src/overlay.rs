//! Что и где нарисовано на оверлее.

use windows::core::Result;
use windows::Win32::Graphics::Gdi::HDC;

use crate::paint::*;
use crate::settings::{Corner, Item, Items};
use crate::stats::{share, verdict, FrameStats, Hardware, Level, GRAPH_POINTS, GRAPH_SECONDS};

pub struct View {
    pub title: String,
    pub frames: Option<FrameStats>,
    pub hw: Hardware,
    pub hint: String,
    /// Кадры придуманы для примера: об этом надо сказать прямо.
    pub sample: bool,
    /// FPS измерить нельзя, причина — в подсказке.
    pub problem: bool,
    /// Время на часах, «21:45».
    pub clock: String,
    pub compact: bool,
    pub corner: Corner,
    pub show: Items,
    /// Непрозрачность фона, 0–1.
    pub opacity: f32,
}

const WIDTH: f32 = 292.0;
const PAD: f32 = 14.0;
const RADIUS: f32 = 12.0;
/// Бледнее этого фон уже не спасает серый текст на белой сцене.
const READABLE: f32 = 0.85;
const INNER: f32 = WIDTH - 2.0 * PAD;
const ROW: f32 = 21.0;

/// Оценка различается и формой: зелёный с красным видят не все.
fn badge(p: &Painter, x: f32, y: f32, level: Level) -> Result<()> {
    match level {
        Level::Good => p.dot(x, y, GOOD),
        Level::Warning => p.triangle(x, y, WARNING),
        Level::Critical => p.mark(rect(x, y, 9.0, 9.0), 1.0, CRITICAL, 1.0),
    }
}

/// Десятичная запятая, как принято по-русски.
fn decimal(value: f32) -> String {
    format!("{value:.1}").replace('.', ",")
}

fn gb(bytes: u64) -> f32 {
    bytes as f32 / (1u64 << 30) as f32
}

fn gigabytes(used: u64, total: u64) -> String {
    format!("{} / {:.0} ГБ", decimal(gb(used)), gb(total))
}

fn degrees(t: f32) -> String {
    format!("{t:.0}°")
}

impl View {
    fn on<T>(&self, item: Item, value: Option<T>) -> Option<T> {
        value.filter(|_| self.show.has(item))
    }

    /// То же для железа: пока датчики запускаются, нули не показываем.
    fn known<T>(&self, item: Item, value: T) -> Option<T> {
        self.on(item, Some(value).filter(|_| self.hw.ready()))
    }

    /// Частота, ватты и прочее — всё, что идёт мелкой строкой под шкалой.
    fn gpu_details(&self) -> Vec<String> {
        let Some(gpu) = &self.hw.gpu else { return Vec::new() };
        [
            self.on(Item::GpuClock, gpu.clock_mhz).map(|v| format!("{v} МГц")),
            self.on(Item::GpuPower, gpu.power_w)
                .map(|v| format!("{v:.0} Вт"))
                .or(self.on(Item::GpuPower, gpu.power_share).map(|v| format!("мощность {v:.0}%"))),
            self.on(Item::GpuFan, gpu.fan_rpm)
                .map(|v| format!("{v} об/мин"))
                .or(self.on(Item::GpuFan, gpu.fan_share).map(|v| format!("вентилятор {v}%"))),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn cpu_details(&self) -> Vec<String> {
        let cpu = &self.hw.cpu;
        [
            self.on(Item::CpuCore, cpu.core_load).map(|v| format!("одно ядро {v:.0}%")),
            self.on(Item::CpuClock, cpu.clock_mhz).map(|v| format!("{v} МГц")),
            self.on(Item::CpuPower, cpu.power_w).map(|v| format!("{v:.0} Вт")),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn gpu_main(&self) -> Vec<String> {
        let Some(gpu) = &self.hw.gpu else { return Vec::new() };
        let load = self.on(Item::GpuLoad, gpu.load).map(|v| format!("{v:.0}%"));
        self.on(Item::GpuTemp, gpu.temp).map(degrees).into_iter().chain(load).collect()
    }

    /// Что написать, когда показать нечего.
    fn nothing(&self) -> &'static str {
        if self.show.is_empty() {
            "Ничего не выбрано"
        } else {
            "Нет данных"
        }
    }

    fn cpu_main(&self) -> Vec<String> {
        let load = self.known(Item::CpuLoad, self.hw.cpu.load).map(|v| format!("{v:.0}%"));
        self.on(Item::CpuTemp, self.hw.cpu.temp).map(degrees).into_iter().chain(load).collect()
    }
}

pub struct Overlay(Painter);

impl Overlay {
    pub fn new() -> Result<Self> {
        Painter::new().map(Overlay)
    }

    /// Рисует в масштабе `scale`, но не крупнее, чем помещается в `limit` пикселей.
    pub fn render(&mut self, view: &View, scale: f32, limit: (i32, i32)) -> Result<(HDC, i32, i32)> {
        let (width, height) = self.0.rehearse(|p| if view.compact { line(p, view) } else { panel(p, view) })?;
        let scale = scale.min(limit.0 as f32 / width).min(limit.1 as f32 / height);
        self.0.draw(width, height, scale, |p| {
            p.set_halo(view.opacity < READABLE);
            // Стоим вплотную к краям экрана, поэтому скругления там уводим за край: иначе в
            // самом углу осталась бы щель.
            let x = if view.corner.at_right() { 0.0 } else { -RADIUS };
            let y = if view.corner.at_bottom() { 0.0 } else { -RADIUS };
            p.fill(rect(x, y, width + RADIUS, height + RADIUS), RADIUS, SURFACE, view.opacity)?;
            if view.compact { line(p, view) } else { panel(p, view) }.map(drop)
        })
    }
}

/// Компактная строка. Возвращает занятый размер.
fn line(p: &Painter, view: &View) -> Result<(f32, f32)> {
    let mut x = PAD;
    let small = |x: &mut f32, s: &str, font, rgb| -> Result<()> {
        let w = p.measure(s, font)?;
        p.text(s, font, Align::Left, rect(*x, 14.0, w + 2.0, 18.0), rgb)?;
        *x += w;
        Ok(())
    };
    // Подпись и значение; первый кусок идёт без отступа.
    let part = |x: &mut f32, label: &str, value: &str| -> Result<()> {
        if *x > PAD {
            *x += 14.0;
        }
        if !label.is_empty() {
            small(x, label, Font::Small, INK_DIM)?;
            *x += 5.0;
        }
        small(x, value, Font::Strong, INK)
    };

    match &view.frames {
        Some(f) => {
            if view.sample {
                small(&mut x, "пример", Font::Small, INK_DIM)?;
                x += 10.0;
            }
            if view.show.has(Item::Verdict) {
                badge(p, x, 15.5, verdict(f).0)?;
                x += 18.0;
            }
            if view.show.has(Item::Fps) {
                let number = format!("{:.0}", f.fps);
                let w = p.measure(&number, Font::Middle)?;
                p.text(&number, Font::Middle, Align::Left, rect(x, 3.0, w + 2.0, 34.0), INK)?;
                x += w + 6.0;
                small(&mut x, "FPS", Font::Small, INK_DIM)?;
            }
            if let Some(low) = view.on(Item::Low, f.low_fps) {
                part(&mut x, "просадки до", &format!("{low:.0}"))?;
            }
            if view.show.has(Item::Average) {
                part(&mut x, "средний", &format!("{:.0}", f.avg_fps))?;
            }
            if view.show.has(Item::FrameTime) {
                part(&mut x, "кадр", &format!("{} мс", decimal(f.frame_ms)))?;
            }
        }
        None => part(&mut x, "", if view.problem { &view.hint } else { &view.title })?,
    }
    let gpu = [view.gpu_main(), view.gpu_details()].concat();
    if !gpu.is_empty() {
        part(&mut x, "видеокарта", &gpu.join("  "))?;
    }
    if let Some(used) = view.on(Item::GpuMemory, view.hw.gpu.as_ref().and_then(|g| g.mem_used)) {
        part(&mut x, "видеопамять", &format!("{} ГБ", decimal(gb(used))))?;
    }
    let cpu = [view.cpu_main(), view.cpu_details()].concat();
    if !cpu.is_empty() {
        part(&mut x, "процессор", &cpu.join("  "))?;
    }
    if let Some(used) = view.known(Item::Memory, view.hw.mem_used) {
        part(&mut x, "память", &format!("{} ГБ", decimal(gb(used))))?;
    }
    if view.show.has(Item::Clock) {
        part(&mut x, "", &view.clock)?;
    }
    if x == PAD {
        // Выключено всё: показываем хоть что-то, иначе кажется, что программа сломалась.
        part(&mut x, "", view.nothing())?;
    }
    // Ширина с шагом: иначе окно дёргается на каждой смене цифр.
    Ok((((x + PAD) / 12.0).ceil() * 12.0, 40.0))
}

/// Подробная панель. Возвращает занятый размер.
fn panel(p: &Painter, view: &View) -> Result<(f32, f32)> {
    let mut y = 11.0;
    y += header(p, view, y)?;
    if let Some(frames) = &view.frames {
        y += numbers(p, view, frames, y)?;
        if view.show.has(Item::Graph) {
            y += graph(p, frames, y)?;
        }
    }

    let hw = &view.hw;
    let top = y;
    if let Some(gpu) = &hw.gpu {
        let load = view.on(Item::GpuLoad, gpu.load).map(|v| v / 100.0);
        y += meter(p, y, "Видеокарта", load, &view.gpu_main(), gpu.is_hot())?;
        y += details(p, y, "Видеокарта", !view.gpu_main().is_empty(), &view.gpu_details())?;
    }
    let load = view.on(Item::CpuLoad, Some(hw.cpu.load / 100.0));
    y += meter(p, y, "Процессор", load, &view.cpu_main(), hw.cpu.is_hot())?;
    y += details(p, y, "Процессор", !view.cpu_main().is_empty(), &view.cpu_details())?;
    if let Some((gpu, used)) = view.on(Item::GpuMemory, hw.gpu.as_ref().and_then(|g| Some((g, g.mem_used?)))) {
        let text = gigabytes(used, gpu.mem_total);
        y += meter(p, y, "Видеопамять", Some(share(used, gpu.mem_total)), &[text], gpu.memory_is_full())?;
    }
    if view.known(Item::Memory, ()).is_some() {
        let text = gigabytes(hw.mem_used, hw.mem_total);
        y += meter(p, y, "Память", Some(share(hw.mem_used, hw.mem_total)), &[text], hw.memory_is_full())?;
    }

    // Пока игры нет, строка объясняет, чего ждём, и потому видна всегда.
    let hint = if view.frames.is_none() || view.show.has(Item::Hint) { view.hint.as_str() } else { "" };
    if !hint.is_empty() {
        if y > top {
            p.fill(rect(PAD, y + 5.0, INNER, 1.0), 0.0, INK, 0.14)?;
            y += 12.0;
        }
        p.text(hint, Font::Strong, Align::Left, rect(PAD, y, INNER, 18.0), INK)?;
        y += 20.0;
    }
    if y == 11.0 {
        p.text(view.nothing(), Font::Strong, Align::Left, rect(PAD, y, INNER, 18.0), INK)?;
        y += 20.0;
    }
    Ok((WIDTH, y + 9.0))
}

/// Часы, название игры и оценка словами.
fn header(p: &Painter, view: &View, y: f32) -> Result<f32> {
    let mut left = Vec::new();
    if view.show.has(Item::Clock) {
        left.push(view.clock.as_str());
    }
    if view.show.has(Item::Title) || view.frames.is_none() || view.sample {
        left.push(view.title.as_str());
    }
    let word = view.frames.as_ref().filter(|_| view.show.has(Item::Verdict)).map(verdict);
    if left.is_empty() && word.is_none() {
        return Ok(0.0);
    }
    let mut width = INNER;
    if let Some((level, word)) = word {
        let w = p.measure(word, Font::Strong)?;
        p.text(word, Font::Strong, Align::Right, rect(PAD, y, INNER, 18.0), INK)?;
        badge(p, PAD + INNER - w - 15.0, y + 4.5, level)?;
        width -= w + 27.0;
    }
    p.text(&left.join("  ·  "), Font::Small, Align::Left, rect(PAD, y, width, 18.0), INK_DIM)?;
    Ok(if view.frames.is_some() { 20.0 } else { 24.0 })
}

/// Главное число и пояснения к нему.
fn numbers(p: &Painter, view: &View, f: &FrameStats, y: f32) -> Result<f32> {
    let mut rows = Vec::new();
    if view.show.has(Item::Low) {
        rows.push(("Просадки до", f.low_fps.map_or("…".into(), |v| format!("{v:.0} FPS"))));
    }
    if view.show.has(Item::Average) {
        rows.push(("Средний", format!("{:.0} FPS", f.avg_fps)));
    }
    if view.show.has(Item::FrameTime) {
        rows.push(("Время кадра", format!("{} мс", decimal(f.frame_ms))));
    }
    if !view.show.has(Item::Fps) {
        for (i, (label, value)) in rows.iter().enumerate() {
            let y = y + ROW * i as f32;
            p.text(label, Font::Small, Align::Left, rect(PAD, y, INNER, 18.0), INK_DIM)?;
            p.text(value, Font::Strong, Align::Right, rect(PAD, y, INNER, 18.0), INK)?;
        }
        return Ok(ROW * rows.len() as f32);
    }

    let number = format!("{:.0}", f.fps);
    p.text(&number, Font::Hero, Align::Left, rect(PAD - 2.0, y - 4.0, 170.0, 68.0), INK)?;
    // На четырёх цифрах подпись налезла бы на колонку справа.
    if f.fps < 999.5 {
        let x = PAD + p.measure(&number, Font::Hero)? + 4.0;
        p.text("FPS", Font::Strong, Align::Left, rect(x, y + 35.0, 40.0, 18.0), INK_DIM)?;
    }
    // Колонку держим по центру числа, сколько бы строк в ней ни было.
    let first = y + 35.0 - 10.0 * rows.len() as f32;
    for (i, (label, value)) in rows.iter().enumerate() {
        let y = first + 20.0 * i as f32;
        p.text(value, Font::Strong, Align::Right, rect(PAD, y, INNER, 18.0), INK)?;
        p.text(label, Font::Small, Align::Right, rect(PAD, y, INNER - 62.0, 18.0), INK_DIM)?;
    }
    Ok(68.0)
}

/// Время кадра: ровная линия — плавно, зубцы — рывки.
fn graph(p: &Painter, f: &FrameStats, y: f32) -> Result<f32> {
    let peak = f.graph.iter().copied().fold(0.0, f32::max);
    let title = format!("Кадры за {GRAPH_SECONDS} с");
    let left = p.measure(&title, Font::Small)? + 8.0;
    p.text(&title, Font::Small, Align::Left, rect(PAD, y, INNER, 18.0), INK_DIM)?;
    let about = format!("обычно {}, худший {} мс", decimal(f.frame_ms), decimal(peak));
    p.text(&about, Font::Small, Align::Right, rect(PAD + left, y, INNER - left, 18.0), INK_DIM)?;

    let (top, height) = (y + 23.0, 36.0);
    p.fill(rect(PAD, top + height, INNER, 1.0), 0.0, INK, 0.14)?;
    // Запас сверху, чтобы мелкий шум ровной игры не выглядел пилой.
    let limit = (f.frame_ms * 2.5).max(peak);
    // Обычное время кадра: по нему видно, во сколько раз выше поднялся рывок.
    p.fill(rect(PAD, top + height - height * (f.frame_ms / limit), INNER, 1.0), 0.0, INK, 0.4)?;
    let step = INNER / (GRAPH_POINTS - 1) as f32;
    let left = PAD + INNER - step * f.graph.len().saturating_sub(1) as f32;
    let points: Vec<_> = f
        .graph
        .iter()
        .enumerate()
        .map(|(i, ms)| (left + step * i as f32, top + height - height * (ms / limit).min(1.0)))
        .collect();
    p.line(&points, 2.0, ACCENT)?;
    Ok(23.0 + height + 12.0)
}

/// Строка со шкалой. Без загрузки остаётся просто строкой, без данных её нет.
fn meter(p: &Painter, y: f32, label: &str, value: Option<f32>, texts: &[String], alarm: bool) -> Result<f32> {
    if texts.is_empty() {
        return Ok(0.0);
    }
    p.text(label, Font::Small, Align::Left, rect(PAD, y, 80.0, 18.0), INK_DIM)?;
    p.text(&texts.join("   "), Font::Strong, Align::Right, rect(PAD, y, INNER, 18.0), INK)?;
    if let Some(value) = value {
        let (x, width) = (PAD + 80.0, INNER - 80.0 - 88.0);
        let hue = if alarm { WARNING } else { ACCENT };
        p.mark(rect(x, y + 6.0, width, 6.0), 3.0, hue, 0.25)?;
        let filled = width * value.clamp(0.0, 1.0);
        if filled >= 1.0 {
            p.fill(rect(x, y + 6.0, filled.max(6.0), 6.0), 3.0, hue, 1.0)?;
        }
    }
    Ok(ROW)
}

/// Мелкая строка под шкалой. Если самой шкалы нет, становится строкой с подписью.
fn details(p: &Painter, y: f32, owner: &str, has_meter: bool, texts: &[String]) -> Result<f32> {
    if texts.is_empty() {
        return Ok(0.0);
    }
    let text = texts.join("  ·  ");
    if has_meter {
        p.text(&text, Font::Small, Align::Right, rect(PAD, y - 3.0, INNER, 18.0), INK_DIM)?;
        return Ok(18.0);
    }
    p.text(owner, Font::Small, Align::Left, rect(PAD, y, 80.0, 18.0), INK_DIM)?;
    // Длинное не обрезаем, а переносим под подпись.
    let below = if p.measure(&text, Font::Small)? > INNER - 80.0 { 18.0 } else { 0.0 };
    p.text(&text, Font::Small, Align::Right, rect(PAD, y + below, INNER, 18.0), INK)?;
    Ok(ROW + below)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;
    use crate::paint::sheet::Sheet;
    use crate::settings::{Settings, ITEMS};
    use crate::stats::{hint, Cpu, Gpu, TempSensor};

    const GB: u64 = 1 << 30;

    fn hardware() -> Hardware {
        Hardware {
            cpu: Cpu {
                load: 31.0,
                core_load: Some(87.0),
                clock_mhz: Some(4500),
                temp: Some(68.4),
                temp_limit: Some(90.0),
                power_w: Some(112.0),
                sensor: TempSensor::Works,
            },
            mem_used: 14 * GB,
            mem_total: 32 * GB,
            gpu: Some(Gpu {
                name: "NVIDIA GeForce".into(),
                load: Some(97.0),
                temp: Some(64.0),
                clock_mhz: Some(2715),
                power_w: Some(114.7),
                power_share: Some(99.6),
                fan_rpm: Some(1430),
                fan_share: None,
                mem_used: Some(51 * GB / 10),
                mem_total: 8 * GB,
                integrated: false,
            }),
        }
    }

    fn view(title: &str, frames: Option<FrameStats>, hw: Hardware) -> View {
        View {
            title: title.into(),
            hint: match &frames {
                Some(f) => hint(f, &hw, None).into(),
                None => "Откройте игру: FPS появится сам".into(),
            },
            frames,
            hw,
            sample: false,
            problem: false,
            clock: "21:45".into(),
            compact: false,
            corner: Corner::TopLeft,
            show: Settings::default().panel,
            opacity: 0.9,
        }
    }

    /// Самые длинные цифры, какие бывают у карты без ватт.
    fn amd_only() -> Hardware {
        let gpu = Gpu { clock_mhz: Some(3105), power_w: None, power_share: Some(100.0), fan_rpm: Some(3200), ..hardware().gpu.unwrap() };
        Hardware { gpu: Some(gpu), ..hardware() }
    }

    /// Видеокарта почти свободна.
    fn idle() -> Hardware {
        Hardware { gpu: Some(Gpu { load: Some(40.0), ..hardware().gpu.unwrap() }), ..hardware() }
    }

    /// Пример нельзя спутать с настоящим FPS, что бы ни было выключено.
    #[test]
    fn sample_is_always_labelled() {
        let mut overlay = Overlay::new().unwrap();
        let mut size = |compact, sample| {
            let v = View { compact, sample, show: Items::of(&[Item::Fps]), ..view("Пример, не игра", Some(demo::stats(144.0, false)), hardware()) };
            let (_, w, h) = overlay.render(&v, 1.0, (4000, 4000)).unwrap();
            (w, h)
        };
        assert!(size(true, true).0 > size(true, false).0 + 30, "подпись в строке");
        assert!(size(false, true).1 > size(false, false).1 + 10, "подпись на панели");
    }

    fn everything() -> Items {
        Items::of(&ITEMS.each_ref().map(|i| i.item))
    }

    /// Все состояния оверлея на пёстром фоне: overlay.bmp во временной папке.
    #[test]
    fn preview_of_every_state() {
        let smooth = demo::stats(144.0, false);
        let bad = demo::stats(72.0, true);
        let hot = Hardware { mem_used: 31 * GB, cpu: Cpu { temp: Some(89.0), ..hardware().cpu }, ..hardware() };
        let amd = Hardware {
            gpu: Some(Gpu { power_w: None, ..hardware().gpu.unwrap() }),
            cpu: Cpu { load: 31.0, ..Default::default() },
            // Так выглядят карты, о которых известно только то, что сообщает Windows.
            ..hardware()
        };
        let line = Settings::default().line;
        let views = [
            view("Cyberpunk 2077", Some(smooth.clone()), hardware()),
            View { show: everything(), ..view("Очень длинное название игры", Some(bad.clone()), hot) },
            View { show: everything(), ..view("Без датчиков", Some(demo::stats(1234.0, false)), amd) },
            View { corner: Corner::BottomLeft, ..view("Жду игру", None, hardware()) },
            View { show: Items::of(&[Item::GpuTemp, Item::CpuClock, Item::Low]), ..view("x", Some(smooth.clone()), hardware()) },
            View { show: Items::default(), ..view("x", Some(smooth.clone()), hardware()) },
            View { compact: true, show: line, ..view("x", Some(smooth.clone()), hardware()) },
            View { compact: true, show: line, corner: Corner::BottomRight, ..view("Жду игру", None, hardware()) },
            View { compact: true, show: Items::default(), ..view("x", Some(bad.clone()), hardware()) },
            View { compact: true, show: everything(), ..view("x", Some(smooth.clone()), hardware()) },
            View { compact: true, show: line, sample: true, ..view("x", Some(smooth.clone()), hardware()) },
            View { compact: true, show: line, problem: true, hint: "Нужен запуск от администратора".into(), ..view("x", None, hardware()) },
            View { sample: true, show: Items::of(&[Item::Fps, Item::GpuClock, Item::GpuPower, Item::GpuFan]), ..view("Пример, не игра", Some(smooth), amd_only()) },
            // Самые длинные подсказки: не должны обрезаться.
            View { show: Items::of(&[Item::Hint]), ..view("x", Some(demo::stats(97.0, false)), idle()) },
            View { show: Items::of(&[Item::Hint]), ..view("x", Some(demo::stats(60.0, false)), idle()) },
            View { show: Items::of(&[Item::Hint]), ..view("x", Some(demo::stats(37.0, false)), hardware()) },
            View { problem: true, hint: "Новых кадров нет".into(), ..view("Cyberpunk 2077", None, hardware()) },
            View { show: Items::of(&[Item::CpuTemp]), ..view("x", Some(demo::stats(60.0, false)), Hardware { mem_total: 1, ..Default::default() }) },
            // Почти прозрачный фон: читаться должно и на белом.
            View { opacity: 0.2, ..view("Cyberpunk 2077", Some(bad.clone()), hardware()) },
            View { opacity: 0.5, compact: true, show: line, ..view("x", Some(bad), hardware()) },
        ];
        let mut overlay = Overlay::new().unwrap();
        let mut sheet = Sheet::new(2000, 2000);
        for v in &views {
            overlay.render(v, 1.5, (1920, 1080)).unwrap();
            sheet.add(overlay.0.pixels());
        }
        sheet.save("FPSMonitorinQ-overlay.bmp");
    }

    /// Белая сцена и самый прозрачный фон: у букв должен остаться и светлый, и тёмный цвет.
    #[test]
    fn readable_on_white_without_background() {
        let mut overlay = Overlay::new().unwrap();
        let mut darkest = |opacity| {
            let v = View { opacity, ..view("Игра", Some(demo::stats(100.0, false)), hardware()) };
            overlay.render(&v, 1.0, (4000, 4000)).unwrap();
            // Картинка уже умножена на прозрачность, под ней белое.
            let (pixels, ..) = overlay.0.pixels();
            pixels.chunks(4).map(|p| p[1] as u32 + 255 - p[3] as u32).min().unwrap()
        };
        assert!(darkest(0.2) < 40, "обводки нет");
        assert!(darkest(0.9) < 60);
    }

    /// Угол, который упирается в угол экрана, закрашен целиком, остальные как есть.
    #[test]
    fn touches_the_very_corner() {
        let mut overlay = Overlay::new().unwrap();
        for (corner, _, _) in Corner::ALL {
            for compact in [false, true] {
                let v = View { corner, compact, ..view("Игра", Some(demo::stats(100.0, false)), hardware()) };
                overlay.render(&v, 1.25, (2560, 1440)).unwrap();
                let (pixels, w, h) = overlay.0.pixels();
                let alpha = |right: bool, bottom: bool| {
                    let (x, y) = (if right { w - 1 } else { 0 }, if bottom { h - 1 } else { 0 });
                    pixels[((y * w + x) * 4 + 3) as usize]
                };
                let (right, bottom) = (corner.at_right(), corner.at_bottom());
                assert!(alpha(right, bottom) > 200, "{corner:?}: щель в углу экрана");
                assert_eq!(alpha(!right, !bottom), 0, "{corner:?}: дальний угол скруглён");
            }
        }
    }

    #[test]
    fn never_larger_than_the_screen() {
        let mut overlay = Overlay::new().unwrap();
        for compact in [false, true] {
            let v = View { compact, show: everything(), ..view("Игра", Some(demo::stats(100.0, false)), hardware()) };
            for limit in [(1280, 720), (1920, 1080), (300, 5000)] {
                let (_, w, h) = overlay.render(&v, 6.0, limit).unwrap();
                assert!(w <= limit.0 + 1 && h <= limit.1 + 1, "{w}x{h} на экране {limit:?}");
            }
        }
    }

    /// Любое сочетание показателей рисуется, а высота растёт только от включённого.
    #[test]
    fn every_single_item_can_be_shown_alone() {
        let mut overlay = Overlay::new().unwrap();
        let mut height = |show, compact| {
            let v = View { show, compact, ..view("Игра", Some(demo::stats(100.0, false)), hardware()) };
            overlay.render(&v, 1.0, (4000, 4000)).unwrap().2
        };
        let all = height(everything(), false);
        for i in &ITEMS {
            let one = height(Items::of(&[i.item]), false);
            assert!(one < all && one > 20, "{}: {one}", i.label);
            assert_eq!(height(Items::of(&[i.item]), true), 40);
            let mut rest = everything();
            rest.toggle(i.item);
            assert!(height(rest, false) <= all, "{}", i.label);
        }
    }
}
