//! 이 컴퓨터의 진짜 데스크톱에 창을 띄워 잡고, 입력을 넣어 본다. CI 의 Windows 에서 돈다.
//! 사람이 쓰는 컴퓨터에서 돌리면 창이 잠깐 뜨고 포인터가 움직인다.
#![cfg(windows)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use thuminal_screen_core::{Capture, Picture, ScreenSource};
use thuminal_screen_windows::{Screens, Way};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// 데스크톱은 하나라 시험을 한 번에 하나씩 돌린다
fn alone() -> MutexGuard<'static, ()> {
    static DESK: Mutex<()> = Mutex::new(());
    DESK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 창을 칠할 색 (0xRRGGBB)
static COLOR: AtomicU32 = AtomicU32::new(0);
static HEARD: Mutex<Option<mpsc::Sender<(u32, WPARAM, LPARAM)>>> = Mutex::new(None);

/// 색칠한 맨 위 창
struct Board {
    hwnd: isize,
    /// 화면에서의 자리 (실제 픽셀)
    place: RECT,
    thread: Option<std::thread::JoinHandle<()>>,
}

extern "system" fn handle(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if (WM_KEYFIRST..=WM_KEYLAST).contains(&message) || (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&message) {
            if let Some(tx) = &*HEARD.lock().unwrap() {
                let _ = tx.send((message, w, l));
            }
            return LRESULT(0);
        }
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut area = RECT::default();
                let _ = GetClientRect(hwnd, &mut area);
                let [_, r, g, b] = COLOR.load(Ordering::Relaxed).to_be_bytes();
                let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([r, g, b, 0])));
                FillRect(dc, &area, brush);
                let _ = DeleteObject(brush.into());
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, w, l),
        }
    }
}

impl Board {
    fn open(place: RECT) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = GetModuleHandleW(None).unwrap();
            let class = WNDCLASSW { lpfnWndProc: Some(handle), hInstance: instance.into(), lpszClassName: w!("thuminal-board"), hCursor: LoadCursorW(None, IDC_ARROW).unwrap(), ..Default::default() };
            RegisterClassW(&class);
            let (w, h) = (place.right - place.left, place.bottom - place.top);
            let hwnd = CreateWindowExW(WS_EX_TOPMOST, w!("thuminal-board"), w!("thuminal-board"), WS_POPUP | WS_VISIBLE, place.left, place.top, w, h, None, None, Some(instance.into()), None).unwrap();
            let _ = SetForegroundWindow(hwnd);
            tx.send(hwnd.0 as isize).unwrap();
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                DispatchMessageW(&m);
            }
        });
        Self { hwnd: rx.recv().unwrap(), place, thread: Some(thread) }
    }

    fn paint(&self, color: u32) {
        COLOR.store(color, Ordering::Relaxed);
        unsafe {
            let _ = RedrawWindow(Some(HWND(self.hwnd as _)), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
        }
    }

    fn center(&self) -> (i32, i32) {
        ((self.place.left + self.place.right) / 2, (self.place.top + self.place.bottom) / 2)
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = unsafe { PostMessageW(Some(HWND(self.hwnd as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn probe_dir() -> Option<PathBuf> {
    std::env::var_os("THUMINAL_PROBE_DIR").map(PathBuf::from)
}

fn save(name: &str, p: &Picture<'_>) {
    let Some(dir) = probe_dir() else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(dir.join(name)).unwrap()), p.width, p.height);
    e.set_color(png::ColorType::Rgb);
    let rgb: Vec<u8> = p.data.chunks(p.stride).take(p.height as usize).flat_map(|r| r[..p.width as usize * 4].chunks(4).flat_map(|c| [c[2], c[1], c[0]])).collect();
    e.write_header().unwrap().write_image_data(&rgb).unwrap();
}

fn color_at(p: &Picture<'_>, x: i32, y: i32) -> u32 {
    let c = &p.data[y as usize * p.stride + x as usize * 4..][..4];
    u32::from_be_bytes([0, c[2], c[1], c[0]])
}

/// 그 자리가 그 색이 될 때까지 기다린다. 걸린 시간과 그동안 온 장 수를 준다
fn wait_color(c: &mut dyn Capture, x: i32, y: i32, want: u32, buffer: &mut Vec<u8>) -> Option<(Duration, u32)> {
    let started = Instant::now();
    let mut seen = 0;
    while started.elapsed() < Duration::from_secs(4) {
        if let Some(p) = c.next(Duration::from_millis(16)).unwrap() {
            seen += 1;
            if color_at(&p.pixels(buffer).unwrap(), x, y) == want {
                return Some((started.elapsed(), seen));
            }
        }
    }
    None
}

#[test]
fn lists_monitors_with_stable_ids() {
    let _one = alone();
    let list = Screens::default().monitors().unwrap();
    for m in &list {
        println!("{m:?}");
        assert!(m.width >= 640 && m.height >= 480 && m.scale >= 1.0 && !m.name.is_empty());
    }
    assert_eq!(list.iter().filter(|m| m.primary).count(), 1);
    assert_eq!(Screens::default().monitors().unwrap(), list);
    assert!(Screens::default().open(12345).is_err());
}

#[test]
fn every_way_sees_the_desktop() {
    let _one = alone();
    let main = Screens::default().monitors().unwrap().into_iter().find(|m| m.primary).unwrap();
    let board = Board::open(RECT { left: main.x + 100, top: main.y + 100, right: main.x + 500, bottom: main.y + 400 });
    let (x, y) = (board.center().0 - main.x, board.center().1 - main.y);
    let mut works = Vec::new();
    for way in Way::ALL {
        board.paint(0x204080);
        let opened = Instant::now();
        let mut c = match Screens::only(Some(way)).open(main.id) {
            Ok(c) => c,
            Err(e) => {
                println!("{}: 안 된다: {e}", way.name());
                continue;
            }
        };
        let ready = opened.elapsed();
        let mut buffer = Vec::new();
        let gpu = c.last().unwrap().surface.is_some();
        board.paint(0xd03020);
        let first = wait_color(c.as_mut(), x, y, 0xd03020, &mut buffer);
        // 계속 바뀌는 화면에서 몇 장이나 오나
        let (from, mut frames) = (Instant::now(), 0);
        let mut n = 0;
        while from.elapsed() < Duration::from_secs(1) {
            n += 1;
            board.paint(0x100000 + n * 0x000101);
            frames += u32::from(c.next(Duration::from_millis(16)).unwrap().is_some());
        }
        board.paint(0x30a040);
        let last = wait_color(c.as_mut(), x, y, 0x30a040, &mut buffer);
        println!("{}: GPU 그림 {gpu}, 여는 데 {ready:?}, 바뀐 색 {first:?} {last:?}, 1초에 {frames}장", way.name());
        assert!(first.is_some() && last.is_some(), "{} 이 바뀐 화면을 주지 않는다", way.name());
        // 멈춘 화면은 새 장이 오지 않고, 마지막 장은 다시 준다
        std::thread::sleep(Duration::from_millis(300));
        while c.next(Duration::ZERO).unwrap().is_some() {}
        let p = c.last().unwrap();
        let p = p.pixels(&mut buffer).unwrap();
        assert_eq!((p.width, p.height), (main.width, main.height));
        assert_eq!(color_at(&p, x, y), 0x30a040);
        save(&format!("desktop-{way:?}.png"), &p);
        works.push(way);
    }
    println!("되는 길: {works:?}");
    assert!(works.contains(&Way::Gdi), "GDI 는 어디서나 돼야 한다");
    // 정하지 않으면 되는 것 가운데 앞의 것을 쓴다
    let c = Screens::default().open(main.id).unwrap();
    assert_eq!(c.name(), works[0].name());
}
