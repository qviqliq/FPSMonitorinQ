//! Видеокарты любой марки.
//!
//! Загрузка и память берутся из счётчиков Windows, температура, частота, мощность и
//! вентилятор — из графического ядра Windows. Запросы одинаковы для NVIDIA, AMD и Intel,
//! библиотеки производителя не нужны. Для NVIDIA её драйвер уточняет цифры и даёт ватты.

use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::mem::{size_of, transmute, zeroed};
use std::sync::Arc;

use windows::core::{s, w, Interface, GUID, HRESULT, PCSTR};
use windows::Wdk::Graphics::Direct3D::*;
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::DXCore::{IDXCoreAdapter, IDXCoreAdapterFactory, IsIntegrated};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

use super::counters::{Counter, Query};
use crate::paint::{pcwstr, wide};
use crate::stats::Gpu;

const NVIDIA: u32 = 0x10de;
/// Меньше этого своей памяти бывает только у встроенных видеокарт. Нужно лишь там, где
/// Windows сама не знает: встроенной можно выделить и несколько гигабайт.
const INTEGRATED_BELOW: usize = 1 << 30;
/// После стольких секунд полного простоя библиотеку NVIDIA не трогаем: в ноутбуках она
/// не даёт видеокарте уснуть.
const LET_SLEEP: u32 = 10;

struct Adapter {
    luid: u64,
    name: Arc<str>,
    dedicated: u64,
    shared: u64,
    /// Встроенная в процессор: берёт обычную память компьютера.
    integrated: bool,
    kernel: Option<Kernel>,
    nvidia: Option<Device>,
    /// Сколько секунд подряд ничего не рисует.
    idle: u32,
    /// Вентилятор хоть раз крутился: тогда ноль значит «стоит», а не «неизвестно».
    fan_seen: bool,
    /// Вентилятор крутится, а обороты нулевые: датчика оборотов у карты нет.
    no_rpm: bool,
}

pub struct Gpus {
    factory: Option<IDXGIFactory1>,
    adapters: Vec<Adapter>,
    current: Option<u64>,
    nvml: Option<Nvml>,
    query: Option<Query>,
    engines: Option<Counter>,
    dedicated: Option<Counter>,
    shared: Option<Counter>,
}

impl Gpus {
    pub fn new() -> Self {
        let query = Query::new();
        let add = |path| query.as_ref().and_then(|q| q.add(path));
        let (engines, dedicated, shared) = (
            add(w!(r"\GPU Engine(*)\Utilization Percentage")),
            add(w!(r"\GPU Adapter Memory(*)\Dedicated Usage")),
            add(w!(r"\GPU Adapter Memory(*)\Shared Usage")),
        );
        if let Some(q) = &query {
            q.collect(); // загрузка считается между двумя замерами
        }
        let mut gpus = Gpus {
            factory: None,
            adapters: Vec::new(),
            current: None,
            nvml: Nvml::load(),
            query,
            engines,
            dedicated,
            shared,
        };
        gpus.find_adapters();
        gpus
    }

    fn find_adapters(&mut self) {
        self.adapters.clear();
        self.factory = unsafe { CreateDXGIFactory1() }.ok();
        let Some(factory) = &self.factory else { return };
        for i in 0.. {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else { break };
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            let kernel = Kernel::open(desc.AdapterLuid);
            let nvidia = match (&self.nvml, &kernel) {
                (Some(nvml), Some(kernel)) if desc.VendorId == NVIDIA => kernel.pci_address().and_then(|a| nvml.device(&a)),
                _ => None,
            };
            self.adapters.push(Adapter {
                luid: (desc.AdapterLuid.HighPart as u32 as u64) << 32 | desc.AdapterLuid.LowPart as u64,
                name: String::from_utf16_lossy(&desc.Description[..end]).trim().into(),
                dedicated: desc.DedicatedVideoMemory as u64,
                shared: desc.SharedSystemMemory as u64,
                integrated: is_integrated(desc.AdapterLuid).unwrap_or(desc.DedicatedVideoMemory < INTEGRATED_BELOW),
                kernel,
                nvidia,
                idle: 0,
                fan_seen: false,
                no_rpm: false,
            });
        }
    }

    /// Показания видеокарты, на которой идёт игра `game`.
    pub fn read(&mut self, game: u32) -> Option<Gpu> {
        // Драйвер обновился или подключили другую видеокарту.
        if !self.factory.as_ref().is_some_and(|f| unsafe { f.IsCurrent() }.as_bool()) {
            self.find_adapters();
        }
        if let Some(q) = &self.query {
            q.collect();
        }
        let values = |c: &Option<Counter>| c.as_ref().map(Counter::values).unwrap_or_default();
        let engines = values(&self.engines);
        let usage = Usage::from_counters(engines.iter().map(|(name, v)| (name.as_str(), *v)), game);

        let own = |a: &Adapter| if a.integrated { 0 } else { a.dedicated };
        let sizes: Vec<(u64, u64)> = self.adapters.iter().map(|a| (a.luid, own(a))).collect();
        self.current = usage.choose(&sizes, self.current);
        let luid = self.current?;
        let (dedicated, shared) = (memory(&values(&self.dedicated), luid), memory(&values(&self.shared), luid));

        let nvml = self.nvml.as_ref();
        let adapter = self.adapters.iter_mut().find(|a| a.luid == luid)?;
        let perf = adapter.kernel.as_ref().and_then(Kernel::perf_data);
        let mut gpu = Gpu {
            name: adapter.name.clone(),
            load: usage.load(luid),
            temp: perf.map(|p| p.Temperature as f32 / 10.0).filter(|t| (1.0..150.0).contains(t)),
            clock_mhz: adapter.kernel.as_ref().and_then(Kernel::clock_mhz),
            // Десятые доли процента. Ноль значит «драйвер не сообщил».
            power_share: perf.map(|p| p.Power as f32 / 10.0).filter(|p| (0.1..300.0).contains(p)),
            fan_rpm: perf.map(|p| p.FanRPM),
            integrated: adapter.integrated,
            ..Default::default()
        };
        (gpu.mem_used, gpu.mem_total) = if adapter.integrated {
            (dedicated.zip(shared).map(|(own, common)| own + common), adapter.dedicated + adapter.shared)
        } else {
            (dedicated, adapter.dedicated)
        };
        adapter.idle = if gpu.load == Some(0.0) { adapter.idle.saturating_add(1) } else { 0 };
        if let (Some(nvml), Some(device)) = (nvml, adapter.nvidia) {
            // Если карта не умеет мерить мощность, эти проценты выдуманы: простаивающая
            // карта «тратит» почти половину.
            gpu.power_share = None;
            if adapter.idle < LET_SLEEP {
                nvml.refine(device, &mut gpu, &mut adapter.fan_seen);
            }
        }
        adapter.settle_fan(&mut gpu);
        Some(gpu)
    }
}

impl Adapter {
    /// Оставляет обороты или проценты вентилятора, смотря чему можно верить.
    fn settle_fan(&mut self, gpu: &mut Gpu) {
        let turning = gpu.fan_rpm.is_some_and(|rpm| rpm > 0);
        self.fan_seen |= turning;
        if turning {
            self.no_rpm = false;
        } else if gpu.fan_share.is_some_and(|percent| percent > 0) {
            self.no_rpm = true;
        }
        if self.no_rpm || !self.fan_seen {
            gpu.fan_rpm = None;
        }
        if !self.no_rpm {
            gpu.fan_share = None;
        }
    }
}

/// Что об этом знает сама Windows. `None` — старая сборка, где такого вопроса нет.
fn is_integrated(luid: LUID) -> Option<bool> {
    type Create = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    unsafe {
        let lib = LoadLibraryExW(w!("dxcore.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let create: Create = transmute(GetProcAddress(lib, s!("DXCoreCreateAdapterFactory"))?);
        let mut raw = std::ptr::null_mut();
        create(&IDXCoreAdapterFactory::IID, &mut raw).ok().ok()?;
        let factory = IDXCoreAdapterFactory::from_raw(raw);
        let adapter: IDXCoreAdapter = factory.GetAdapterByLuid(&luid).ok()?;
        let mut answer = 0u8;
        adapter.GetProperty(IsIntegrated, size_of::<u8>(), &mut answer as *mut u8 as *mut c_void).ok()?;
        Some(answer != 0)
    }
}

/// Занятость видеокарт по данным счётчиков.
#[derive(Default)]
struct Usage {
    /// (видеокарта, блок) → загрузка всеми программами.
    engines: HashMap<(u64, u32), f64>,
    /// Видеокарта → загрузка самой игрой.
    game: HashMap<u64, f64>,
    /// Счётчики вообще отвечают. Иначе «0%» было бы неправдой.
    works: bool,
}

impl Usage {
    fn from_counters<'a>(values: impl Iterator<Item = (&'a str, f64)>, game: u32) -> Self {
        let mut usage = Usage::default();
        for (name, value) in values {
            let Some(engine) = Engine::parse(name) else { continue };
            usage.works = true;
            // Копирование и видео на FPS почти не влияют: ролик в браузере — не нагрузка игры.
            if engine.kind.starts_with("Copy") || engine.kind.starts_with("Video") {
                continue;
            }
            *usage.engines.entry((engine.luid, engine.index)).or_default() += value;
            if engine.pid == game {
                *usage.game.entry(engine.luid).or_default() += value;
            }
        }
        usage
    }

    /// Как в Диспетчере задач: видеокарта занята настолько, насколько занят её главный блок.
    fn load(&self, luid: u64) -> Option<f32> {
        let max = self.engines.iter().filter(|(k, _)| k.0 == luid).map(|(_, v)| *v).fold(0.0, f64::max);
        self.works.then_some(max.clamp(0.0, 100.0) as f32)
    }

    /// `adapters` — пары «видеокарта, её собственная память».
    fn choose(&self, adapters: &[(u64, u64)], previous: Option<u64>) -> Option<u64> {
        let known = |luid: &u64| adapters.iter().any(|a| a.0 == *luid);
        self.game
            .iter()
            .filter(|(luid, load)| known(luid) && **load > 1.0)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(luid, _)| *luid)
            .or(previous.filter(known))
            .or_else(|| adapters.iter().max_by_key(|a| a.1).map(|a| a.0))
    }
}

#[derive(PartialEq, Debug)]
struct Engine<'a> {
    pid: u32,
    luid: u64,
    index: u32,
    kind: &'a str,
}

impl<'a> Engine<'a> {
    /// `pid_10600_luid_0x00000000_0x0001159B_phys_0_eng_0_engtype_3D`
    fn parse(name: &'a str) -> Option<Self> {
        let (head, kind) = name.split_once("_engtype_")?;
        let (head, index) = head.rsplit_once("_eng_")?;
        let (pid, _) = head.strip_prefix("pid_")?.split_once('_')?;
        Some(Engine { pid: pid.parse().ok()?, luid: parse_luid(name)?, index: index.parse().ok()?, kind })
    }
}

fn parse_luid(name: &str) -> Option<u64> {
    let mut parts = name.split_once("luid_")?.1.split('_');
    let mut next = || u32::from_str_radix(parts.next()?.strip_prefix("0x")?, 16).ok();
    let (high, low) = (next()?, next()?);
    Some((high as u64) << 32 | low as u64)
}

fn memory(values: &[(String, f64)], luid: u64) -> Option<u64> {
    let own = values.iter().filter(|(name, _)| parse_luid(name) == Some(luid));
    (!values.is_empty()).then(|| own.map(|(_, v)| *v as u64).sum())
}

/// Видеокарта глазами графического ядра Windows.
struct Kernel(u32);

impl Kernel {
    fn open(luid: LUID) -> Option<Self> {
        let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
        unsafe { D3DKMTOpenAdapterFromLuid(&mut open) }.is_ok().then_some(Kernel(open.hAdapter))
    }

    fn query<T: Copy>(&self, kind: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
        // Все запрашиваемые структуры состоят из чисел, поэтому нули для них допустимы.
        let mut data: T = unsafe { zeroed() };
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: kind,
            pPrivateDriverData: &mut data as *mut T as *mut c_void,
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        unsafe { D3DKMTQueryAdapterInfo(&mut query) }.is_ok().then_some(data)
    }

    fn perf_data(&self) -> Option<D3DKMT_ADAPTER_PERFDATA> {
        self.query(KMTQAITYPE_ADAPTERPERFDATA)
    }

    /// Частота главного блока, того, что рисует: у всех марок он первый.
    fn clock_mhz(&self) -> Option<u32> {
        let node: D3DKMT_NODE_PERFDATA = self.query(KMTQAITYPE_NODEPERFDATA)?;
        Some((node.Frequency / 1_000_000) as u32).filter(|mhz| (50..10_000).contains(mhz))
    }

    /// Адрес на шине в виде, который понимает библиотека NVIDIA.
    fn pci_address(&self) -> Option<CString> {
        let a: D3DKMT_ADAPTERADDRESS = self.query(KMTQAITYPE_ADAPTERADDRESS)?;
        CString::new(format!("00000000:{:02X}:{:02X}.{:X}", a.BusNumber, a.DeviceNumber, a.FunctionNumber)).ok()
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        unsafe {
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 });
        }
    }
}

type Device = *mut c_void;
type ReadNumber = unsafe extern "C" fn(Device, *mut u32) -> i32;
type ReadByKind = unsafe extern "C" fn(Device, i32, *mut u32) -> i32;

#[repr(C)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

/// Библиотека, которая ставится вместе с драйвером NVIDIA. Каждой функции может не быть:
/// старым видеокартам достаётся старый драйвер, тогда эти цифры берём у Windows.
struct Nvml {
    by_address: unsafe extern "C" fn(PCSTR, *mut Device) -> i32,
    utilization: Option<unsafe extern "C" fn(Device, *mut Utilization) -> i32>,
    temperature: Option<ReadByKind>,
    clock: Option<ReadByKind>,
    power: Option<ReadNumber>,
    fan: Option<ReadNumber>,
}

impl Nvml {
    fn load() -> Option<Self> {
        unsafe {
            let lib = Self::library()?;
            let find = |name: PCSTR| GetProcAddress(lib, name);
            let init: unsafe extern "C" fn() -> i32 = transmute(find(s!("nvmlInit_v2")).or_else(|| find(s!("nvmlInit")))?);
            if init() != 0 {
                return None;
            }
            Some(Nvml {
                by_address: transmute(find(s!("nvmlDeviceGetHandleByPciBusId_v2")).or_else(|| find(s!("nvmlDeviceGetHandleByPciBusId")))?),
                utilization: transmute(find(s!("nvmlDeviceGetUtilizationRates"))),
                temperature: transmute(find(s!("nvmlDeviceGetTemperature"))),
                clock: transmute(find(s!("nvmlDeviceGetClockInfo"))),
                power: transmute(find(s!("nvmlDeviceGetPowerUsage"))),
                fan: transmute(find(s!("nvmlDeviceGetFanSpeed"))),
            })
        }
    }

    fn library() -> Option<HMODULE> {
        unsafe {
            if let Ok(lib) = LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) {
                return Some(lib);
            }
            // Драйверы до 2019 года кладут её к себе.
            let folder = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
            let path = folder.to_string();
            CoTaskMemFree(Some(folder.0 as *const c_void));
            let path = wide(&format!(r"{}\NVIDIA Corporation\NVSMI\nvml.dll", path.ok()?));
            LoadLibraryExW(pcwstr(&path), None, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32).ok()
        }
    }

    fn device(&self, address: &CString) -> Option<Device> {
        let mut device = std::ptr::null_mut();
        let code = unsafe { (self.by_address)(PCSTR(address.as_ptr() as *const u8), &mut device) };
        (code == 0).then_some(device)
    }

    /// Уточняет то, что уже известно от Windows.
    fn refine(&self, device: Device, gpu: &mut Gpu, fan_seen: &mut bool) {
        let number = |f: Option<ReadNumber>| {
            let mut v = 0;
            f.filter(|f| unsafe { f(device, &mut v) } == 0).map(|_| v)
        };
        let by_kind = |f: Option<ReadByKind>| {
            let mut v = 0;
            f.filter(|f| unsafe { f(device, 0, &mut v) } == 0).map(|_| v)
        };
        let mut load = Utilization { gpu: 0, memory: 0 };
        if self.utilization.is_some_and(|f| unsafe { f(device, &mut load) } == 0) {
            gpu.load = Some(load.gpu as f32);
        }
        gpu.temp = by_kind(self.temperature).map(|t| t as f32).or(gpu.temp);
        gpu.clock_mhz = by_kind(self.clock).or(gpu.clock_mhz);
        gpu.power_w = number(self.power).map(|milliwatts| milliwatts as f32 / 1000.0);
        // Ответ есть, значит вентилятор есть, даже если он сейчас стоит.
        gpu.fan_share = number(self.fan);
        *fan_seen |= gpu.fan_share.is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::eventually;

    const A: u64 = 0x1159b;
    const B: u64 = 0x2_0000_0001;

    #[test]
    fn counter_names_are_understood() {
        assert_eq!(
            Engine::parse("pid_10600_luid_0x00000000_0x0001159B_phys_0_eng_10_engtype_Copy"),
            Some(Engine { pid: 10600, luid: A, index: 10, kind: "Copy" })
        );
        // У AMD в названии блока бывают пробелы и подчёркивания.
        assert_eq!(Engine::parse("pid_4_luid_0x00000002_0x00000001_phys_0_eng_3_engtype_High Priority_3D").unwrap().luid, B);
        for bad in ["", "_Total", "pid_x_luid_0x0_0x0_phys_0_eng_0_engtype_3D", "pid_1_luid_zz_phys_0_eng_0_engtype_3D"] {
            assert_eq!(Engine::parse(bad), None, "{bad}");
        }
        assert_eq!(parse_luid("luid_0x00000000_0x0001159B_phys_0"), Some(A));
    }

    #[test]
    fn load_sums_programs_but_not_engines_and_ignores_video() {
        let name = |pid, luid: u64, eng, kind| format!("pid_{pid}_luid_0x{:08X}_0x{:08X}_phys_0_eng_{eng}_engtype_{kind}", luid >> 32, luid as u32);
        let values = [
            (name(1, A, 0, "3D"), 40.0),
            (name(2, A, 0, "3D"), 25.0),
            (name(1, A, 5, "Compute_0"), 30.0),
            (name(2, A, 7, "VideoDecode"), 99.0),
            (name(1, B, 0, "3D"), 3.0),
        ];
        let usage = |game| Usage::from_counters(values.iter().map(|(n, v)| (n.as_str(), *v)), game);
        let u = usage(1);
        assert_eq!(u.load(A), Some(65.0));
        assert_eq!(u.load(B), Some(3.0));
        assert_eq!(u.load(777), Some(0.0));
        assert_eq!(Usage::from_counters([].into_iter(), 1).load(A), None, "счётчики сломаны: это не 0%");
        assert_eq!(memory(&[], A), None);
        assert_eq!(memory(&[("luid_0x00000000_0x0001159B_phys_0".into(), 5.0)], A), Some(5));
    }

    #[test]
    fn picks_the_adapter_the_game_uses() {
        let adapters = [(A, 8 << 30), (B, 128 << 20)];
        let game_on = |luid, load| Usage { game: HashMap::from([(luid, load)]), ..Default::default() };
        assert_eq!(game_on(B, 60.0).choose(&adapters, Some(A)), Some(B), "игра на встроенной");
        assert_eq!(game_on(B, 0.2).choose(&adapters, Some(A)), Some(A), "мелочь не считается");
        assert_eq!(Usage::default().choose(&adapters, Some(B)), Some(B), "без игры ничего не меняем");
        assert_eq!(Usage::default().choose(&adapters, None), Some(A), "сначала самая мощная");
        assert_eq!(Usage::default().choose(&adapters, Some(777)), Some(A), "старой видеокарты больше нет");
        assert_eq!(game_on(777, 60.0).choose(&[], None), None);
    }

    #[test]
    fn fan_without_a_speed_sensor_is_shown_in_percent() {
        let mut a = Adapter {
            luid: A,
            name: "".into(),
            dedicated: 0,
            shared: 0,
            integrated: false,
            kernel: None,
            nvidia: None,
            idle: 0,
            fan_seen: false,
            no_rpm: false,
        };
        let mut settle = |rpm, percent, answered| {
            let mut gpu = Gpu { fan_rpm: rpm, fan_share: percent, ..Default::default() };
            a.fan_seen |= answered;
            a.settle_fan(&mut gpu);
            (gpu.fan_rpm, gpu.fan_share)
        };
        assert_eq!(settle(Some(0), None, false), (None, None), "у ноутбука вентилятора карты не видно");
        assert_eq!(settle(Some(0), Some(0), true), (Some(0), None), "стоит");
        assert_eq!(settle(Some(0), Some(35), true), (None, Some(35)), "крутится, а оборотов нет");
        assert_eq!(settle(Some(0), None, true), (None, None), "карта спит: ноль был бы неправдой");
        assert_eq!(settle(Some(1400), Some(35), true), (Some(1400), None));
    }

    /// Два независимых пути к одной видеокарте должны сойтись.
    #[test]
    fn windows_and_nvidia_agree_on_this_computer() {
        let mut gpus = Gpus::new();
        // Сравниваем только снятое в один момент: под нагрузкой карта греется на градусы в секунду.
        for a in &gpus.adapters {
            println!("{}: встроенная {}", a.name, a.integrated);
            let (Some(kernel), Some(device), Some(nvml)) = (&a.kernel, a.nvidia, &gpus.nvml) else { continue };
            // Каждый путь обновляет температуру со своим шагом, а под нагрузкой она за это
            // время меняется на градусы. Верные датчики всё равно быстро сходятся.
            let agree = eventually(|| {
                let mut exact = Gpu::default();
                nvml.refine(device, &mut exact, &mut false);
                let temp = kernel.perf_data().expect("Windows не дала температуру").Temperature as f32 / 10.0;
                println!("Windows {temp}° {:?} МГц, NVIDIA {:?}° {:?} МГц", kernel.clock_mhz(), exact.temp, exact.clock_mhz);
                (temp - exact.temp.unwrap()).abs() <= 2.0
            });
            assert!(agree, "температуры расходятся");
        }
        gpus.nvml = None;
        let Some(universal) = gpus.read(0) else { return };
        println!("только Windows: {universal:?}");
        assert!(universal.load.is_none_or(|load| (0.0..=100.0).contains(&load)));
        assert!((1..=universal.mem_total).contains(&universal.mem_used.unwrap()));
    }
}
