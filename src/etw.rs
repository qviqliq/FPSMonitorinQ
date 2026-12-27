//! Захват кадров через Event Tracing for Windows.
//!
//! Windows сама сообщает о каждом показанном кадре, поэтому в процесс игры
//! ничего не внедряется и её память не читается.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{w, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOLEAN, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use crate::stats::{FrameHistory, FrameStats, MIN_FRAMES, SECOND};

const SESSION: PCWSTR = w!("FpsMonitorRust");

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
const DXGKRNL: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);

/// Present с этим флагом только проверяет окно и кадр не показывает.
const PRESENT_TEST: u32 = 1;

/// Откуда пришёл кадр. Порядок — это приоритет: события ядра Windows шлёт и для
/// DirectX, поэтому они нужны, только когда более точных событий нет.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Api {
    Dxgi,
    D3d9,
    /// Vulkan и OpenGL: видны только на уровне ядра.
    Kernel,
}

const PRIORITY: [Api; 3] = [Api::Dxgi, Api::D3d9, Api::Kernel];

/// Насколько мы уверены, что окно — игра.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Trust {
    /// Обычное окно: верим, только если рисует без остановки.
    Window,
    /// Занимает весь экран: верим сразу.
    Screen,
    /// Весь экран, и уже показывали как игру: верим, даже если она еле ползёт.
    Game,
}

#[derive(Default)]
struct Tracker {
    /// Отдельная история для каждой цепочки кадров: у приложения их бывает несколько.
    chains: HashMap<(u32, Api, u64), FrameHistory>,
}

impl Tracker {
    fn push(&mut self, pid: u32, api: Api, chain: u64, t: i64) {
        self.chains.entry((pid, api, chain)).or_default().push(t);
    }

    /// `since` — с какого момента считать просадки и среднее.
    fn stats(&self, pid: u32, now: i64, since: i64, trust: Trust) -> Option<(Api, FrameStats)> {
        let min_frames = if trust == Trust::Game { 2 } else { MIN_FRAMES };
        let own = || self.chains.iter().filter(|(key, _)| key.0 == pid);
        let best = |api: Api, continuous: bool| {
            own()
                .filter(|(key, h)| key.1 == api && (!continuous || h.is_continuous()))
                .filter_map(|(_, h)| h.summary(now, since, min_frames))
                .max_by(|a, b| a.fps.total_cmp(&b.fps))
                .map(|s| (api, s))
        };
        // Ядро складывает кадры всех цепочек процесса. Несколько ленивых цепочек обычной
        // программы вместе похожи на игру, поэтому такой сумме в окне не верим.
        let precise = own().any(|(key, h)| key.1 != Api::Kernel && h.is_live(now, 3));
        // Сначала то, что рисует без остановки: рядом с игрой бывает и ленивая цепочка.
        PRIORITY
            .iter()
            .filter(|&&api| !(trust == Trust::Window && api == Api::Kernel && precise))
            .find_map(|&api| best(api, true))
            .or_else(|| PRIORITY.iter().filter(|_| trust != Trust::Window).find_map(|&api| best(api, false)))
    }

    /// Все процессы, которые сейчас рисуют кадры.
    fn live_pids(&self, now: i64) -> Vec<u32> {
        let mut pids: Vec<u32> =
            self.chains.iter().filter(|(_, h)| h.is_live(now, MIN_FRAMES)).map(|(k, _)| k.0).collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    fn forget_old(&mut self, now: i64) {
        self.chains.retain(|_, h| h.last().is_some_and(|t| now - t < 60 * SECOND));
    }
}

/// Своё время и время событий берём с одних и тех же часов — счётчика, который идёт от
/// включения. Обычные часы Windows подводит через интернет, иногда сразу на секунды,
/// и свежие кадры казались бы старыми.
pub fn now() -> i64 {
    let mut ticks = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    from_ticks(ticks)
}

fn from_ticks(ticks: i64) -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    let frequency = FREQUENCY.get_or_init(|| {
        let mut f = 0;
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    });
    scale(ticks, *frequency)
}

/// В 64 битах произведение переполнилось бы через сутки работы.
fn scale(ticks: i64, frequency: i64) -> i64 {
    (ticks as i128 * SECOND as i128 / frequency as i128) as i64
}

#[derive(Debug)]
pub enum Error {
    AccessDenied,
    Windows(WIN32_ERROR),
}

fn check(code: WIN32_ERROR) -> Result<(), Error> {
    match code {
        ERROR_SUCCESS => Ok(()),
        ERROR_ACCESS_DENIED => Err(Error::AccessDenied),
        code => Err(Error::Windows(code)),
    }
}

#[repr(C)]
struct Properties {
    head: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn properties() -> Properties {
    let mut p: Properties = unsafe { zeroed() };
    p.head.Wnode.BufferSize = size_of::<Properties>() as u32;
    p.head.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.head.Wnode.ClientContext = 1; // часы QueryPerformanceCounter
    p.head.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.head.BufferSize = 64;
    p.head.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    p
}

pub struct Session {
    control: CONTROLTRACE_HANDLE,
    consumer: PROCESSTRACE_HANDLE,
    tracker: Arc<Mutex<Tracker>>,
    /// Сессию остановил кто-то другой, событий больше не будет.
    ended: Arc<AtomicBool>,
}

impl Session {
    pub fn start() -> Result<Self, Error> {
        let mut control = CONTROLTRACE_HANDLE::default();
        let mut code = unsafe { StartTraceW(&mut control, SESSION, &mut properties().head) };
        if code == ERROR_ALREADY_EXISTS {
            // Осталась от аварийно завершённого запуска: сессии ETW живут дольше процесса.
            unsafe {
                let _ = ControlTraceW(CONTROLTRACE_HANDLE::default(), SESSION, &mut properties().head, EVENT_TRACE_CONTROL_STOP);
                code = StartTraceW(&mut control, SESSION, &mut properties().head);
            }
        }
        check(code)?;

        // С этого места Drop остановит сессию при любой ошибке.
        let mut session = Session {
            control,
            consumer: PROCESSTRACE_HANDLE { Value: u64::MAX },
            tracker: Arc::default(),
            ended: Arc::default(),
        };
        session.enable(&DXGI, 0x2, &[42, 55])?;
        session.enable(&D3D9, 0x2, &[1])?;
        session.enable(&DXGKRNL, 0x800_0000, &[184])?;
        session.consume()?;
        Ok(session)
    }

    /// Просим только нужные события: остальные Windows отбросит сама и не потратит время.
    fn enable(&self, provider: &GUID, keyword: u64, ids: &[u16]) -> Result<(), Error> {
        #[repr(C)]
        struct Filter {
            include: BOOLEAN,
            reserved: u8,
            count: u16,
            events: [u16; 2],
        }
        let mut filter = Filter { include: true.into(), reserved: 0, count: ids.len() as u16, events: [0; 2] };
        filter.events[..ids.len()].copy_from_slice(ids);
        let mut descriptor = EVENT_FILTER_DESCRIPTOR {
            Ptr: &filter as *const _ as u64,
            Size: (std::mem::offset_of!(Filter, events) + size_of_val(ids)) as u32,
            Type: EVENT_FILTER_TYPE_EVENT_ID,
        };
        let parameters = ENABLE_TRACE_PARAMETERS {
            Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
            EnableFilterDesc: &mut descriptor,
            FilterDescCount: 1,
            ..Default::default()
        };
        check(unsafe {
            EnableTraceEx2(
                self.control,
                provider,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                4,
                keyword,
                0,
                0,
                Some(&parameters),
            )
        })
    }

    fn consume(&mut self) -> Result<(), Error> {
        let mut log: EVENT_TRACE_LOGFILEW = unsafe { zeroed() };
        log.LoggerName = PWSTR(SESSION.0 as *mut u16);
        log.Anonymous1.ProcessTraceMode =
            PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
        log.Anonymous2.EventRecordCallback = Some(on_event);
        // Поток может пережить сессию, поэтому эту ссылку намеренно не освобождаем.
        log.Context = Arc::into_raw(self.tracker.clone()) as *mut c_void;

        self.consumer = unsafe { OpenTraceW(&mut log) };
        if self.consumer.Value == u64::MAX {
            return check(unsafe { windows::Win32::Foundation::GetLastError() });
        }
        let (handle, ended) = (self.consumer.Value, self.ended.clone());
        std::thread::spawn(move || {
            let _ = unsafe { ProcessTrace(&[PROCESSTRACE_HANDLE { Value: handle }], None, None) };
            ended.store(true, Ordering::Relaxed);
        });
        Ok(())
    }

    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    /// Кадры процесса к моменту `now`. `since` — с какого момента считать просадки и среднее.
    pub fn frames(&self, pid: u32, now: i64, since: i64, trust: Trust) -> Option<FrameStats> {
        self.tracker.lock().ok()?.stats(pid, now, since, trust).map(|(_, s)| s)
    }

    /// Все процессы, которые сейчас рисуют кадры, и откуда эти кадры известны.
    pub fn everyone(&self, now: i64) -> Vec<(u32, Api, FrameStats)> {
        let Ok(tracker) = self.tracker.lock() else { return Vec::new() };
        let stats = |pid| tracker.stats(pid, now, i64::MIN, Trust::Screen).map(|(api, s)| (pid, api, s));
        tracker.live_pids(now).into_iter().filter_map(stats).collect()
    }

    /// Забывает давно закрытые программы и просит Windows отдать накопленные события:
    /// без этого они лежат в буферах до секунды и цифры отстают.
    pub fn refresh(&self) {
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.forget_old(now());
        }
        unsafe {
            let _ = ControlTraceW(self.control, PCWSTR::null(), &mut properties().head, EVENT_TRACE_CONTROL_FLUSH);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = ControlTraceW(self.control, PCWSTR::null(), &mut properties().head, EVENT_TRACE_CONTROL_STOP);
            if self.consumer.Value != u64::MAX {
                let _ = CloseTrace(self.consumer);
            }
        }
    }
}

/// Данные события: указатель на цепочку кадров, затем флаги (u32). У 32-битных игр
/// указатель короче.
fn chain_and_flags(data: &[u8], pointer: usize) -> Option<(u64, u32)> {
    let mut chain = [0u8; 8];
    chain[..pointer].copy_from_slice(data.get(..pointer)?);
    let flags = data.get(pointer..pointer + 4)?;
    Some((u64::from_le_bytes(chain), u32::from_le_bytes(flags.try_into().ok()?)))
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let record = &*record;
    let header = &record.EventHeader;
    let (api, chain) = match (header.ProviderId, header.EventDescriptor.Id) {
        (DXGI, 42 | 55) | (D3D9, 1) => {
            if record.UserData.is_null() {
                return;
            }
            let pointer = if header.Flags as u32 & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 { 4 } else { 8 };
            let data = std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize);
            let Some((chain, flags)) = chain_and_flags(data, pointer) else { return };
            if header.ProviderId == DXGI && flags & PRESENT_TEST != 0 {
                return;
            }
            (if header.ProviderId == DXGI { Api::Dxgi } else { Api::D3d9 }, chain)
        }
        (DXGKRNL, 184) => (Api::Kernel, 0),
        _ => return,
    };
    let tracker = &*(record.UserContext as *const Mutex<Tracker>);
    if let Ok(mut tracker) = tracker.lock() {
        tracker.push(header.ProcessId, api, chain, from_ticks(header.TimeStamp));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(t: &mut Tracker, api: Api, chain: u64, step: i64) {
        for i in 0..2 * SECOND / step {
            t.push(7, api, chain, SECOND + i * step);
        }
    }

    /// Кадры с заданной частотой все пять секунд до отметки «шестая секунда».
    fn play(t: &mut Tracker, api: Api, chain: u64, fps: i64) {
        for i in 0..=5 * fps {
            t.push(7, api, chain, SECOND + i * SECOND / fps);
        }
    }

    fn shown(t: &Tracker, trust: Trust) -> Option<(Api, f32)> {
        t.stats(7, 6 * SECOND, i64::MIN, trust).map(|(api, s)| (api, s.fps.round()))
    }

    #[test]
    fn lazy_side_chain_does_not_hide_the_game() {
        let mut t = Tracker::default();
        play(&mut t, Api::Dxgi, 1, 6);
        play(&mut t, Api::Kernel, 0, 150); // Vulkan 144 + та же ленивая цепочка
        assert_eq!(shown(&t, Trust::Screen), Some((Api::Kernel, 150.0)));
        // В окне по одной сумме ядра игру не признаём, пока рядом живёт DirectX.
        assert_eq!(shown(&t, Trust::Window), None);
    }

    #[test]
    fn lazy_chains_of_a_program_do_not_add_up_to_a_game() {
        let mut t = Tracker::default();
        for chain in 1..=3 {
            play(&mut t, Api::Dxgi, chain, 4);
        }
        play(&mut t, Api::Kernel, 0, 12);
        assert_eq!(shown(&t, Trust::Window), None);
        let mut vulkan = Tracker::default();
        play(&mut vulkan, Api::Kernel, 0, 60);
        assert_eq!(shown(&vulkan, Trust::Window), Some((Api::Kernel, 60.0)));
    }

    #[test]
    fn crawling_game_stays_on_screen() {
        let mut t = Tracker::default();
        play(&mut t, Api::Dxgi, 1, 3);
        assert_eq!(shown(&t, Trust::Screen), None);
        assert_eq!(shown(&t, Trust::Game), Some((Api::Dxgi, 3.0)));
    }

    #[test]
    fn event_data_of_64_and_32_bit_games() {
        let data = [1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 9];
        assert_eq!(chain_and_flags(&data, 8), Some((0x2_0000_0001, 3)));
        assert_eq!(chain_and_flags(&data, 4), Some((1, 2)));
        assert_eq!(chain_and_flags(&data[..11], 8), None);
        assert_eq!(chain_and_flags(&[], 4), None);
    }

    #[test]
    fn clock_does_not_overflow() {
        assert_eq!(scale(24_000_000, 24_000_000), SECOND);
        let year = 365 * 24 * 3600;
        assert_eq!(scale(year * 10_000_000, 10_000_000), year * SECOND);
    }

    /// Секунда на счётчике Windows — это секунда и у нас, и часы не идут назад.
    #[test]
    fn clock_agrees_with_windows() {
        let mut frequency = 0;
        unsafe { QueryPerformanceFrequency(&mut frequency) }.unwrap();
        assert_eq!(from_ticks(frequency), SECOND);
        assert_eq!(from_ticks(90 * frequency), 90 * SECOND);
        let earlier = now();
        assert!(earlier > 0 && now() >= earlier);
    }

    #[test]
    fn precise_source_wins_over_kernel_and_chains_are_not_summed() {
        let mut t = Tracker::default();
        fill(&mut t, Api::Kernel, 0, 50_000);
        assert_eq!(t.stats(7, 3 * SECOND, i64::MIN, Trust::Screen).unwrap().0, Api::Kernel);
        assert!(t.stats(7, 3 * SECOND, i64::MIN, Trust::Window).is_none(), "две секунды: ещё рано");
        fill(&mut t, Api::Dxgi, 1, 100_000);
        fill(&mut t, Api::Dxgi, 2, 200_000);
        let (api, s) = t.stats(7, 3 * SECOND, i64::MIN, Trust::Screen).unwrap();
        assert_eq!(api, Api::Dxgi);
        assert!((s.fps - 100.0).abs() < 0.5);
        assert_eq!(t.live_pids(3 * SECOND), [7]);
        assert!(t.stats(8, 3 * SECOND, i64::MIN, Trust::Screen).is_none());
        t.forget_old(100 * SECOND);
        assert!(t.live_pids(3 * SECOND).is_empty());
    }
}
