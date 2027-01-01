//! Собственное чтение датчика температуры процессора.
//!
//! Датчик доступен только из ядра Windows, поэтому нужен драйвер PawnIO
//! (<https://pawnio.eu>). Он выполняет лишь подписанные автором модули: два из них,
//! для AMD и Intel, лежат в папке `modules` (лицензия LGPL 2.1, см. COPYING) и
//! вшиты в программу. Мы вызываем только чтение, ничего в процессор не записываем.

use std::arch::x86_64::__cpuid;
use std::ffi::c_void;
use std::mem::transmute;
use std::time::Instant;

use windows::core::{s, w, HRESULT, PCSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::*;

use crate::paint::pcwstr;
use crate::stats::{Cpu, TempSensor};

const AMD_MODULE: &[u8] = include_bytes!("../../modules/AMDFamily17.bin");
const INTEL_MODULE: &[u8] = include_bytes!("../../modules/IntelMSR.bin");

const AMD_TEMPERATURE: u64 = 0x0005_9800;
const AMD_POWER_UNIT: u64 = 0xc001_0299;
const AMD_ENERGY: u64 = 0xc001_029b;

const INTEL_CORE_STATUS: u64 = 0x19c;
const INTEL_LIMIT: u64 = 0x1a2;
const INTEL_PACKAGE_STATUS: u64 = 0x1b1;
const INTEL_POWER_UNIT: u64 = 0x606;
const INTEL_ENERGY: u64 = 0x611;

/// Датчик вместе с повторными попытками: драйвер могут поставить и при запущенной программе.
#[derive(Default)]
pub struct Thermometer {
    sensor: Option<Sensor>,
    state: TempSensor,
    tried: Option<Instant>,
    /// Сколько раз подряд датчик промолчал.
    misses: u32,
}

impl Thermometer {
    pub fn fill(&mut self, cpu: &mut Cpu) {
        if self.sensor.is_none() && self.tried.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            self.tried = Some(Instant::now());
            match Sensor::open() {
                Ok(sensor) => (self.sensor, self.state) = (Some(sensor), TempSensor::Works),
                Err(problem) => self.state = problem,
            }
        }
        cpu.sensor = self.state;
        if let Some(sensor) = &mut self.sensor {
            cpu.temp = sensor.temperature();
            cpu.temp_limit = Some(sensor.limit);
            cpu.power_w = sensor.power();
            self.misses = if cpu.temp.is_some() { 0 } else { self.misses + 1 };
            // Драйвер обновили или удалили: открываем заново.
            if self.misses >= 5 {
                *self = Thermometer { tried: Some(Instant::now()), ..Default::default() };
            }
        }
    }
}

enum Kind {
    /// Поправка первых Ryzen: их датчик нарочно завышает показания.
    Amd { offset: f32 },
    /// `zero` — температура, от которой процессор отсчитывает свои показания вниз.
    Intel { whole_package: bool, zero: f32 },
}

struct Sensor {
    driver: Driver,
    kind: Kind,
    limit: f32,
    /// Цена единицы счётчика энергии, джоулей.
    energy_unit: Option<f64>,
    energy: Option<(u32, Instant)>,
}

impl Sensor {
    fn open() -> Result<Self, TempSensor> {
        let id = Processor::detect();
        let module = match id.vendor.as_str() {
            "AuthenticAMD" if (0x17..=0x1a).contains(&id.family) => AMD_MODULE,
            "GenuineIntel" if id.family == 6 || id.family >= 0x12 => INTEL_MODULE,
            _ => return Err(TempSensor::Unsupported),
        };
        let driver = Driver::open(module)?;
        let (kind, limit, unit) = if id.vendor == "AuthenticAMD" {
            (Kind::Amd { offset: amd_offset(&id.name) }, amd_limit(id.family, id.model, &id.name), AMD_POWER_UNIT)
        } else {
            let (zero, limit) = driver.msr(INTEL_LIMIT).and_then(intel_limits).unwrap_or((100.0, 100.0));
            (Kind::Intel { whole_package: id.has_package_sensor, zero }, limit, INTEL_POWER_UNIT)
        };
        // У первых Atom счётчик энергии считает в других единицах.
        let old_atom = id.vendor != "AuthenticAMD" && matches!(id.model, 0x37 | 0x4a | 0x4c | 0x4d | 0x5a);
        let energy_unit = driver.msr(unit).filter(|_| !old_atom).map(energy_unit);
        Ok(Sensor { driver, kind, limit, energy_unit, energy: None })
    }

    fn temperature(&self) -> Option<f32> {
        match self.kind {
            Kind::Amd { offset } => self.driver.smn(AMD_TEMPERATURE).map(|raw| amd_temperature(raw as u32) - offset),
            // На старых моделях датчик есть только у ядер.
            Kind::Intel { whole_package, zero } => self
                .driver
                .msr(if whole_package { INTEL_PACKAGE_STATUS } else { INTEL_CORE_STATUS })
                .and_then(|raw| intel_temperature(raw, zero)),
        }
        .filter(|t| (1.0..130.0).contains(t))
    }

    /// Процессор считает потраченную энергию; ватты — это её прирост за секунду.
    fn power(&mut self) -> Option<f32> {
        let unit = self.energy_unit?;
        let register = if matches!(self.kind, Kind::Amd { .. }) { AMD_ENERGY } else { INTEL_ENERGY };
        let now = (self.driver.msr(register)? as u32, Instant::now());
        let (before, since) = self.energy.replace(now)?;
        watts(before, now.0, unit, (now.1 - since).as_secs_f64())
    }
}

fn amd_temperature(raw: u32) -> f32 {
    let value = (raw >> 21) as f32 * 0.125;
    // Два способа, которыми процессор сообщает, что шкала начинается с −49°.
    if raw & 1 << 19 != 0 || raw & 3 << 16 == 3 << 16 {
        value - 49.0
    } else {
        value
    }
}

/// Поправки из драйвера k10temp ядра Linux.
fn amd_offset(name: &str) -> f32 {
    const TABLE: [(&str, f32); 6] = [
        ("Ryzen 5 1600X", 20.0),
        ("Ryzen 7 1700X", 20.0),
        ("Ryzen 7 1800X", 20.0),
        ("Ryzen 7 2700X", 10.0),
        ("Ryzen Threadripper 19", 27.0),
        ("Ryzen Threadripper 29", 27.0),
    ];
    TABLE.iter().find(|(model, _)| name.contains(model)).map_or(0.0, |(_, offset)| *offset)
}

/// Предел нагрева по описаниям моделей AMD. Обычно это 95°, здесь — исключения.
fn amd_limit(family: u32, model: u32, name: &str) -> f32 {
    let named = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    match (family, model) {
        (0x19, _) if named(&["7800X3D", "7900X3D", "7950X3D"]) => 89.0,
        (0x19, 0x20..=0x2f) if !named(&["5600X ", "5600XT"]) => 90.0,
        // Ноутбучные; у таких же настольных в названии «G», и предел обычный.
        (0x19, 0x50) | (0x17, 0x60 | 0x68) if !named(&["G with", "GE with"]) => 105.0,
        _ => 95.0,
    }
}

/// Точка отсчёта датчика и температура, при которой процессор начнёт сбрасывать частоту:
/// в ноутбуках её часто опускают.
fn intel_limits(raw: u64) -> Option<(f32, f32)> {
    let zero = Some((raw >> 16 & 0xff) as f32).filter(|t| (50.0..130.0).contains(t))?;
    Some((zero, zero - (raw >> 24 & 0x3f) as f32))
}

/// Intel сообщает не градусы, а сколько осталось до предела. Старший бит — «показание
/// верное»: ноль без него значит «нет данных», а не «предел достигнут».
fn intel_temperature(raw: u64, zero: f32) -> Option<f32> {
    let left = raw >> 16 & 0x7f;
    (left != 0 || raw & 1 << 31 != 0).then(|| zero - left as f32)
}

fn energy_unit(raw: u64) -> f64 {
    0.5f64.powi((raw >> 8 & 0x1f) as i32)
}

fn watts(before: u32, after: u32, unit: f64, seconds: f64) -> Option<f32> {
    // После сна компьютера счётчик мог начать заново, и разница ничего не значит.
    if seconds > 5.0 {
        return None;
    }
    // Счётчик 32-битный и время от времени начинает с нуля.
    let joules = after.wrapping_sub(before) as f64 * unit;
    Some((joules / seconds) as f32).filter(|w| w.is_finite() && (0.1..2000.0).contains(w))
}

struct Processor {
    vendor: String,
    name: String,
    family: u32,
    model: u32,
    has_package_sensor: bool,
}

impl Processor {
    fn detect() -> Self {
        let text = |registers: &[u32]| {
            let bytes: Vec<u8> = registers.iter().flat_map(|r| r.to_le_bytes()).take_while(|b| *b != 0).collect();
            String::from_utf8_lossy(&bytes).trim().to_string()
        };
        let base = __cpuid(0);
        let (family, model) = family_and_model(__cpuid(1).eax);
        let name = if __cpuid(0x8000_0000).eax >= 0x8000_0004 {
            let parts = [0x8000_0002, 0x8000_0003, 0x8000_0004].map(|leaf| __cpuid(leaf));
            text(&parts.iter().flat_map(|p| [p.eax, p.ebx, p.ecx, p.edx]).collect::<Vec<_>>())
        } else {
            String::new()
        };
        Processor {
            vendor: text(&[base.ebx, base.edx, base.ecx]),
            name,
            family,
            model,
            has_package_sensor: base.eax >= 6 && __cpuid(6).eax & 1 << 6 != 0,
        }
    }
}

fn family_and_model(signature: u32) -> (u32, u32) {
    let base = signature >> 8 & 0xf;
    let family = if base == 0xf { base + (signature >> 20 & 0xff) } else { base };
    let high = if base == 0xf || base == 6 { signature >> 12 & 0xf0 } else { 0 };
    (family, high | signature >> 4 & 0xf)
}

type Open = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type Load = unsafe extern "system" fn(*mut c_void, *const u8, usize) -> HRESULT;
type Execute = unsafe extern "system" fn(*mut c_void, PCSTR, *const u64, usize, *mut u64, usize, *mut usize) -> HRESULT;
type Close = unsafe extern "system" fn(*mut c_void) -> HRESULT;

struct Driver {
    handle: *mut c_void,
    execute: Execute,
    close: Close,
    /// Общий для всех программ мониторинга замок: регистр адреса на всех один.
    bus: HANDLE,
}

impl Driver {
    fn open(module: &[u8]) -> Result<Self, TempSensor> {
        unsafe {
            let path = library_path().ok_or(TempSensor::NoDriver)?;
            let lib = LoadLibraryExW(pcwstr(&path), None, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map_err(|_| TempSensor::NoDriver)?;
            let find = |name: PCSTR| GetProcAddress(lib, name).ok_or(TempSensor::NoDriver);
            let open: Open = transmute(find(s!("pawnio_open"))?);
            let load: Load = transmute(find(s!("pawnio_load"))?);
            let execute: Execute = transmute(find(s!("pawnio_execute"))?);
            let close: Close = transmute(find(s!("pawnio_close"))?);

            let bus = CreateMutexW(None, false, w!("Global\\Access_PCI"))
                .or_else(|_| OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Global\\Access_PCI")))
                .map_err(|_| TempSensor::NoAccess)?;
            let mut handle = std::ptr::null_mut();
            let opened = open(&mut handle);
            if opened.is_err() {
                let _ = CloseHandle(bus);
                return Err(if opened == E_ACCESSDENIED { TempSensor::NoAccess } else { TempSensor::NoDriver });
            }
            // Теперь за закрытие отвечает Drop.
            let driver = Driver { handle, execute, close, bus };
            load(handle, module.as_ptr(), module.len()).ok().map_err(|_| TempSensor::Unsupported)?;
            Ok(driver)
        }
    }

    fn call(&self, function: PCSTR, input: u64) -> Option<u64> {
        let (mut output, mut written) = (0u64, 0usize);
        let code = unsafe { (self.execute)(self.handle, function, &input, 1, &mut output, 1, &mut written) };
        (code.is_ok() && written == 1).then_some(output)
    }

    fn msr(&self, register: u64) -> Option<u64> {
        self.call(s!("ioctl_read_msr"), register)
    }

    /// Регистр внутренней шины AMD. Читается в два шага, поэтому нужен замок.
    fn smn(&self, register: u64) -> Option<u64> {
        let locked = unsafe { WaitForSingleObject(self.bus, 100) };
        if locked != WAIT_OBJECT_0 && locked != WAIT_ABANDONED {
            return None;
        }
        let value = self.call(s!("ioctl_read_smn"), register);
        unsafe {
            let _ = ReleaseMutex(self.bus);
        }
        value
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.close)(self.handle);
            let _ = CloseHandle(self.bus);
        }
    }
}

/// Путь берём из раздела реестра, куда пишет только администратор: программа работает
/// с его правами и не должна грузить библиотеку из подменённого места.
fn library_path() -> Option<Vec<u16>> {
    let mut buffer = [0u16; 512];
    let mut bytes = size_of_val(&buffer) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut c_void),
            Some(&mut bytes),
        )
    };
    let folder: Vec<u16> = buffer.into_iter().take_while(|c| *c != 0).collect();
    if code != ERROR_SUCCESS || folder.is_empty() {
        return None;
    }
    Some(folder.into_iter().chain(r"\PawnIOLib.dll".encode_utf16()).chain([0]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amd_scale() {
        let raw = |degrees: f32| ((degrees / 0.125) as u32) << 21;
        assert_eq!(amd_temperature(raw(47.875)), 47.875);
        assert_eq!(amd_temperature(raw(96.5) | 1 << 19), 47.5);
        assert_eq!(amd_temperature(raw(96.5) | 3 << 16), 47.5);
        assert_eq!(amd_temperature(raw(60.0) | 1 << 16), 60.0, "одного бита мало");
        assert_eq!(amd_offset("AMD Ryzen 7 1800X Eight-Core Processor"), 20.0);
        assert_eq!(amd_offset("AMD Ryzen 9 5900X 12-Core Processor"), 0.0);
        for (family, model, name, limit) in [
            (0x19, 0x21, "AMD Ryzen 9 5900X 12-Core Processor", 90.0),
            (0x19, 0x21, "AMD Ryzen 5 5600X 6-Core Processor", 95.0),
            (0x19, 0x21, "AMD Ryzen 5 5600X3D 6-Core Processor", 90.0),
            (0x19, 0x61, "AMD Ryzen 7 7800X3D 8-Core Processor", 89.0),
            (0x19, 0x61, "AMD Ryzen 7 7700X 8-Core Processor", 95.0),
            (0x19, 0x50, "AMD Ryzen 7 5800H with Radeon Graphics", 105.0),
            (0x19, 0x50, "AMD Ryzen 5 5600G with Radeon Graphics", 95.0),
            (0x17, 0x71, "AMD Ryzen 7 3700X 8-Core Processor", 95.0),
        ] {
            assert_eq!(amd_limit(family, model, name), limit, "{name}");
        }
    }

    #[test]
    fn intel_scale() {
        assert_eq!(intel_limits(0x0064_0000), Some((100.0, 100.0)));
        assert_eq!(intel_limits(0x0a64_0000), Some((100.0, 90.0)), "предел опущен на 10°");
        assert_eq!(intel_limits(0), None);
        assert_eq!(intel_temperature(0x8837_0000, 100.0), Some(45.0));
        assert_eq!(intel_temperature(0x8800_0000, 100.0), Some(100.0));
        assert_eq!(intel_temperature(0x0037_0000, 100.0), Some(45.0));
        assert_eq!(intel_temperature(0, 100.0), None);
    }

    #[test]
    fn power_from_energy_counter() {
        let unit = energy_unit(0xa1003);
        assert_eq!(unit, 1.0 / 65536.0);
        assert_eq!(watts(0, 65536 * 65, unit, 1.0), Some(65.0));
        assert_eq!(watts(u32::MAX, 65536 * 130 - 1, unit, 2.0), Some(65.0), "счётчик перешёл через ноль");
        assert_eq!(watts(5, 5, unit, 1.0), None);
        assert_eq!(watts(0, 100, unit, 0.0), None);
        assert_eq!(watts(3_000_000, 1000, unit, 60.0), None, "компьютер спал");
    }

    #[test]
    fn processor_signature() {
        assert_eq!(family_and_model(0x00a2_0f12), (0x19, 0x21)); // Ryzen 9 5900X
        assert_eq!(family_and_model(0x0087_0f10), (0x17, 0x71)); // Ryzen 7 3700X
        assert_eq!(family_and_model(0x000b_0671), (6, 0xb7)); // Core i9-13900K
        let me = Processor::detect();
        assert!(!me.vendor.is_empty() && !me.name.is_empty() && me.family > 0);
    }

    /// Без прав администратора датчик закрыт; важно, что причина названа верно.
    #[test]
    fn this_computer_explains_itself() {
        let mut thermometer = Thermometer::default();
        let mut cpu = Cpu::default();
        thermometer.fill(&mut cpu);
        println!("{cpu:?}");
        assert_ne!(cpu.sensor, TempSensor::Unknown);
        assert_eq!(cpu.temp.is_some(), cpu.sensor == TempSensor::Works);
    }
}
