//! «Игра» с заранее известным FPS, чтобы проверить точность монитора.
//!
//! cargo run --release --example test_window -- <d3d|gl|full> <fps> <секунд> [файл отчёта]
//!
//! Вместо одного числа можно задать план: «144/0/3» — поровну времени на каждый темп,
//! 0 значит «замерла».

use std::io::Write;
use std::time::{Duration, Instant};

use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::OpenGL::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(window, msg, wparam, lparam)
}

unsafe fn d3d(window: HWND) -> Result<Box<dyn FnMut(f32)>> {
    let mut chain = None;
    let mut device = None;
    let mut context = None;
    let desc = DXGI_SWAP_CHAIN_DESC {
        BufferDesc: DXGI_MODE_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..Default::default() },
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        OutputWindow: window,
        Windowed: true.into(),
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
    };
    D3D11CreateDeviceAndSwapChain(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        None,
        D3D11_CREATE_DEVICE_FLAG(0),
        None,
        D3D11_SDK_VERSION,
        Some(&desc),
        Some(&mut chain),
        Some(&mut device),
        None,
        Some(&mut context),
    )?;
    let (chain, device, context): (IDXGISwapChain, ID3D11Device, ID3D11DeviceContext) =
        (chain.unwrap(), device.unwrap(), context.unwrap());
    Ok(Box::new(move |shade| {
        let back: ID3D11Texture2D = chain.GetBuffer(0).unwrap();
        let mut view = None;
        device.CreateRenderTargetView(&back.cast::<ID3D11Resource>().unwrap(), None, Some(&mut view)).unwrap();
        context.ClearRenderTargetView(&view.unwrap(), &[0.1, shade, 0.4, 1.0]);
        // Проверочный Present монитор считать не должен.
        let _ = chain.Present(0, DXGI_PRESENT_TEST);
        chain.Present(0, DXGI_PRESENT_ALLOW_TEARING).ok().unwrap();
    }))
}

unsafe fn gl(window: HWND) -> Result<Box<dyn FnMut(f32)>> {
    let dc = GetDC(window);
    let format = PIXELFORMATDESCRIPTOR {
        nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
        nVersion: 1,
        dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
        iPixelType: PFD_TYPE_RGBA,
        cColorBits: 32,
        ..Default::default()
    };
    SetPixelFormat(dc, ChoosePixelFormat(dc, &format), &format)?;
    let context = wglCreateContext(dc)?;
    wglMakeCurrent(dc, context)?;
    if let Some(set) = wglGetProcAddress(windows::core::s!("wglSwapIntervalEXT")) {
        let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
        set(0);
    }
    Ok(Box::new(move |shade| {
        glClearColor(0.4, shade, 0.1, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        SwapBuffers(dc).unwrap();
    }))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let plan: Vec<f64> = args[1].split('/').map(|fps| fps.parse().unwrap()).collect();
    let seconds: f64 = args[2].parse().unwrap();
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: w!("FpsMonitorTestWindow"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let (style, x, y, width, height) = match args[0].as_str() {
            // Как игра без рамки: окно ровно во весь экран.
            "full" => (WS_POPUP, 0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)),
            "gl" => (WS_OVERLAPPEDWINDOW, 1300, 500, 640, 360),
            _ => (WS_OVERLAPPEDWINDOW, 600, 500, 640, 360),
        };
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class.lpszClassName,
            if args[0] == "gl" { w!("Тестовая игра OpenGL") } else { w!("Тестовая игра Direct3D") },
            style | WS_VISIBLE,
            x,
            y,
            width,
            height,
            None,
            None,
            instance,
            None,
        )?;
        let _ = SetForegroundWindow(window);
        let mut present = if args[0] == "gl" { gl(window)? } else { d3d(window)? };

        let start = Instant::now();
        let mut next = start;
        let mut frames = 0u32;
        while start.elapsed().as_secs_f64() < seconds {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            let part = start.elapsed().as_secs_f64() / seconds * plan.len() as f64;
            let fps = plan[(part as usize).min(plan.len() - 1)];
            if fps == 0.0 {
                std::thread::sleep(Duration::from_millis(5));
                next = Instant::now();
                continue;
            }
            present((start.elapsed().as_secs_f32()).sin() * 0.3 + 0.5);
            frames += 1;
            next = (next + Duration::from_secs_f64(1.0 / fps)).max(Instant::now() - Duration::from_millis(5));
            while Instant::now() < next {
                std::hint::spin_loop();
            }
        }
        let real = frames as f64 / start.elapsed().as_secs_f64();
        if let Some(path) = args.get(3) {
            writeln!(std::fs::File::create(path).unwrap(), "{} цель={} факт={real:.2}", args[0], args[1]).unwrap();
        }
    }
    Ok(())
}
