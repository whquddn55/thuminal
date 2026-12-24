//! (임시 실험) GPU 를 잃은 WGC 를 어떻게 닫아야 살아남나, DXGI 의 그림이 알림보다 늦나.
#![cfg(windows)]

use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use thuminal_screen_core::ScreenSource;
use thuminal_screen_windows::{Screens, Way};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, w};

static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn main_monitor() -> thuminal_screen_core::Monitor {
    Screens::default().monitors().unwrap().into_iter().find(|m| m.primary).unwrap()
}

#[test]
fn a_wgc_child() {
    if std::env::var_os("THUMINAL_LAB_CHILD").is_none() {
        return;
    }
    let screens = Screens::only(Some(Way::Wgc));
    let main = main_monitor();
    let want = if (main.width, main.height) == (1280, 720) { (1920, 1080) } else { (1280, 720) };
    let mut c = screens.open(main.id).unwrap();
    let mut watch = |time: u64| {
        let from = Instant::now();
        while from.elapsed() < Duration::from_millis(time) {
            let _ = c.next(Duration::from_millis(16));
        }
    };
    watch(200);
    let held = screens.fit(main.id, want.0, want.1).unwrap();
    watch(500);
    drop(held);
    watch(1500);
    println!("살아남았다");
}

#[test]
fn b_wgc_ways_to_close() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for how in ["now", "pool-first", "leak", "session-only"] {
        let ends: Vec<_> = (0..5)
            .map(|_| {
                let out = Command::new(std::env::current_exe().unwrap()).args(["a_wgc_child", "--exact", "--nocapture"]).env("THUMINAL_LAB_CHILD", "1").env("THUMINAL_LAB_DROP", how).output().unwrap();
                let err = String::from_utf8_lossy(&out.stderr).into_owned();
                (out.status.code().map(|c| format!("{c:x}")), err.matches("잃음 true").count(), err.matches("잃음 false").count())
            })
            .collect();
        println!("[lab] {how}: (끝난 코드, 잃고 닫은 수, 그냥 닫은 수) {ends:?}");
    }
}

extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn fill(hwnd: isize, color: u32) {
    unsafe {
        let hwnd = HWND(hwnd as _);
        let dc = GetDC(Some(hwnd));
        let brush = CreateSolidBrush(COLORREF(color));
        FillRect(dc, &RECT { left: 0, top: 0, right: 400, bottom: 300 }, brush);
        let _ = DeleteObject(brush.into());
        ReleaseDC(Some(hwnd), dc);
        let _ = GdiFlush();
    }
}

#[test]
fn c_dxgi_is_late() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: instance.into(), lpszClassName: w!("lab"), ..Default::default() });
        let hwnd = CreateWindowExW(WS_EX_TOPMOST, w!("lab"), w!("lab"), WS_POPUP | WS_VISIBLE, 100, 100, 400, 300, None, None, Some(instance.into()), None).unwrap();
        tx.send(hwnd.0 as isize).unwrap();
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    });
    let hwnd = rx.recv().unwrap();
    for round in 0..3 {
        if round > 0 {
            let main = main_monitor();
            let held = Screens::default().fit(main.id, 1280, 720).unwrap();
            std::thread::sleep(Duration::from_millis(500));
            drop(held);
            std::thread::sleep(Duration::from_millis(500));
        }
        println!("[lab] {round}번째: 칠한 색(번째)마다 ms:새그림(L)·누적·바로 읽은 색/8ms 뒤 읽은 색");
        unsafe { look(hwnd) };
    }
}

unsafe fn look(hwnd: isize) {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
        let (adapter, output) = (0..).map_while(|n| factory.EnumAdapters1(n).ok()).find_map(|a| a.EnumOutputs(0).ok().map(|o| (a, o))).unwrap();
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(&adapter.cast::<IDXGIAdapter>().unwrap(), D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)).unwrap();
        let (device, context): (ID3D11Device, ID3D11DeviceContext) = (device.unwrap(), context.unwrap());
        let dup = output.cast::<IDXGIOutput1>().unwrap().DuplicateOutput(&device).unwrap();
        let read = |t: &ID3D11Texture2D| {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            t.GetDesc(&mut d);
            (d.Width, d.Height, d.BindFlags, d.CPUAccessFlags, d.MiscFlags, d.Usage) = (1, 1, 0, D3D11_CPU_ACCESS_READ.0 as u32, 0, D3D11_USAGE_STAGING);
            let mut s = None;
            device.CreateTexture2D(&d, None, Some(&mut s)).unwrap();
            let s: ID3D11Texture2D = s.unwrap();
            context.CopySubresourceRegion(&s, 0, 0, 0, 0, t, 0, Some(&D3D11_BOX { left: 300, top: 250, front: 0, right: 301, bottom: 251, back: 1 }));
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let c = *m.pData.cast::<[u8; 4]>();
            context.Unmap(&s, 0);
            c[2] / 16
        };
        for n in 0..14u32 {
            fill(hwnd, (n % 15 + 1) * 16);
            let from = Instant::now();
            let mut line = String::new();
            // 앞의 몇 번은 넉넉히, 뒤는 빠르게 칠한다
            let time = Duration::from_millis(if n < 8 { 300 } else { 20 });
            while from.elapsed() < time {
                let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
                match dup.AcquireNextFrame(16, &mut info, &mut res) {
                    Ok(()) => {
                        let t: ID3D11Texture2D = res.unwrap().cast().unwrap();
                        let at = from.elapsed().as_millis();
                        let now = read(&t);
                        std::thread::sleep(Duration::from_millis(8));
                        let later = read(&t);
                        line += &format!(" {at}:{}{}·{now}/{later}", if info.LastPresentTime != 0 { "L" } else { "-" }, info.AccumulatedFrames);
                        dup.ReleaseFrame().unwrap();
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                    Err(e) => {
                        line += &format!(" 끊김 {e}");
                        break;
                    }
                }
            }
            println!("[lab]   {}:{line}", n % 15 + 1);
        }
    }
}
