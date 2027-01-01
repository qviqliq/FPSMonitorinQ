//! Скачивание по HTTPS средствами Windows: сертификаты, прокси и переадресации на ней.

use std::ffi::c_void;

use windows::core::{w, Error, Result, PCWSTR};
use windows::Win32::Foundation::ERROR_INVALID_DATA;
use windows::Win32::Networking::WinHttp::*;

use crate::paint::{pcwstr, wide};

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() { Err(Error::from_win32()) } else { Ok(Handle(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// Скачивает файл не больше `limit` байт. В `progress` приходят проценты, если размер известен.
pub fn get(host: &str, path: &str, limit: usize, mut progress: impl FnMut(u32)) -> Result<Vec<u8>> {
    const SECOND: i32 = 1000;
    let refuse = || Error::from(ERROR_INVALID_DATA);
    unsafe {
        // GitHub отвечает только тем, кто назвался.
        let session = Handle::new(WinHttpOpen(w!("FPSMonitorinQ"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        WinHttpSetTimeouts(session.0, 10 * SECOND, 10 * SECOND, 15 * SECOND, 15 * SECOND)?;
        let server = Handle::new(WinHttpConnect(session.0, pcwstr(&wide(host)), 443, 0))?;
        let path = wide(path);
        let none = PCWSTR::null();
        let request = Handle::new(WinHttpOpenRequest(server.0, w!("GET"), pcwstr(&path), none, none, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        if number(&request, WINHTTP_QUERY_STATUS_CODE) != Some(200) {
            return Err(refuse());
        }
        let size = number(&request, WINHTTP_QUERY_CONTENT_LENGTH).filter(|size| *size > 0);

        let mut out = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0;
            WinHttpReadData(request.0, buffer.as_mut_ptr() as *mut c_void, buffer.len() as u32, &mut read)?;
            if read == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buffer[..read as usize]);
            if out.len() > limit {
                return Err(refuse());
            }
            if let Some(size) = size {
                progress((out.len() as u64 * 100 / size as u64).min(100) as u32);
            }
        }
    }
}

fn number(request: &Handle, what: u32) -> Option<u32> {
    let (mut value, mut size, mut index) = (0u32, 4u32, 0u32);
    let to = &mut value as *mut u32 as *mut c_void;
    unsafe { WinHttpQueryHeaders(request.0, what | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(to), &mut size, &mut index) }.ok()?;
    Some(value)
}