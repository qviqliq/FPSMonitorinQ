//! Счётчики производительности Windows (PDH): то же самое, что видит Диспетчер задач.

use windows::core::PCWSTR;
use windows::Win32::System::Performance::*;

pub struct Query(isize);

pub struct Counter(isize);

impl Query {
    pub fn new() -> Option<Self> {
        let mut query = 0;
        (unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } == 0).then_some(Query(query))
    }

    /// Английские имена работают на Windows с любым языком.
    pub fn add(&self, path: PCWSTR) -> Option<Counter> {
        let mut counter = 0;
        (unsafe { PdhAddEnglishCounterW(self.0, path, 0, &mut counter) } == 0).then_some(Counter(counter))
    }

    pub fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.0) == 0 }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.0) };
    }
}

impl Counter {
    /// Пары «имя, значение» для всех экземпляров счётчика. Пусто, пока данных нет.
    pub fn values(&self) -> Vec<(String, f64)> {
        let (mut bytes, mut count) = (0u32, 0u32);
        // Между запросом размера и чтением процессов может стать больше.
        for _ in 0..3 {
            // Буфер из элементов нужного типа, чтобы выравнивание было верным.
            let slots = (bytes as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
            let mut buffer = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); slots];
            let pointer = (slots > 0).then_some(buffer.as_mut_ptr());
            let code = unsafe { PdhGetFormattedCounterArrayW(self.0, PDH_FMT_DOUBLE, &mut bytes, &mut count, pointer) };
            match code {
                0 => {
                    return buffer[..(count as usize).min(slots)]
                        .iter()
                        .filter(|item| matches!(item.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA))
                        .filter_map(|item| unsafe {
                            Some((item.szName.to_string().ok()?, item.FmtValue.Anonymous.doubleValue))
                        })
                        .collect()
                }
                PDH_MORE_DATA => {}
                _ => break,
            }
        }
        Vec::new()
    }

    pub fn value(&self, instance: &str) -> Option<f64> {
        self.values().into_iter().find(|(name, _)| name == instance).map(|(_, v)| v)
    }
}
