//! 이 컴퓨터의 진짜 데스크톱에 창을 띄워 잡고, 입력을 넣어 본다. CI 의 Windows 에서 돈다.
//! 사람이 쓰는 컴퓨터에서 돌리면 창이 잠깐 뜨고 포인터가 움직인다.
#![cfg(windows)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use thuminal_screen_core::{Capture, InputSink, MouseButton, Picture, ScreenSource, keys};
use thuminal_screen_windows::{Screens, Way, WindowsInput};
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

/// 창이 받은 것을 듣는다
fn listen() -> mpsc::Receiver<(u32, WPARAM, LPARAM)> {
    let (tx, rx) = mpsc::channel();
    *HEARD.lock().unwrap() = Some(tx);
    rx
}

/// 조건에 맞는 메시지 하나. 다른 것(저절로 오는 이동 등)은 넘긴다
fn next(rx: &mpsc::Receiver<(u32, WPARAM, LPARAM)>, what: &str, f: impl Fn(u32) -> bool) -> (u32, usize, isize) {
    let until = Instant::now() + Duration::from_secs(3);
    while let Ok((m, w, l)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        if f(m) {
            return (m, w.0, l.0);
        }
    }
    panic!("{what}: 창이 받지 못했다");
}

/// 포인터가 그 자리에 오기를 기다린다. 넣은 입력은 조금 뒤에 반영되기도 한다
fn pointer(want: (i32, i32)) -> (i32, i32) {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let from = Instant::now();
    loop {
        let mut p = windows::Win32::Foundation::POINT::default();
        unsafe { GetCursorPos(&mut p) }.unwrap();
        if (p.x, p.y) == want || from.elapsed() > Duration::from_millis(500) {
            return (p.x, p.y);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn puts_the_pointer_on_the_exact_pixel_of_every_monitor() {
    let _one = alone();
    let mut input = WindowsInput::new().unwrap();
    for m in Screens::default().monitors().unwrap() {
        for n in 0..=40 {
            let f = n as f32 / 40.0;
            input.move_to(m.id, f, 1.0 - f).unwrap();
            let want = |start: i32, size: u32, f: f32| (start + (f * size as f32) as i32).min(start + size as i32 - 1);
            let want = (want(m.x, m.width, f), want(m.y, m.height, 1.0 - f));
            assert_eq!(pointer(want), want, "{f}");
        }
    }
    assert!(input.move_to(1, 0.5, 0.5).is_err());
}

#[test]
fn clicks_scrolls_and_types() {
    let _one = alone();
    let main = Screens::default().monitors().unwrap().into_iter().find(|m| m.primary).unwrap();
    let board = Board::open(RECT { left: main.x + 100, top: main.y + 100, right: main.x + 500, bottom: main.y + 400 });
    let mut input = WindowsInput::new().unwrap();
    let heard = listen();
    let (x, y) = board.center();
    input.move_to(main.id, (x - main.x) as f32 / main.width as f32, (y - main.y) as f32 / main.height as f32).unwrap();

    let buttons = [
        (MouseButton::Left, WM_LBUTTONDOWN, WM_LBUTTONUP, 0),
        (MouseButton::Right, WM_RBUTTONDOWN, WM_RBUTTONUP, 0),
        (MouseButton::Middle, WM_MBUTTONDOWN, WM_MBUTTONUP, 0),
        (MouseButton::Back, WM_XBUTTONDOWN, WM_XBUTTONUP, 1),
        (MouseButton::Forward, WM_XBUTTONDOWN, WM_XBUTTONUP, 2),
    ];
    for (button, press, release, which) in buttons {
        input.button(button, true).unwrap();
        let (_, w, l) = next(&heard, "누름", |m| m == press);
        assert_eq!((w >> 16, l & 0xffff, l >> 16), (which, 200, 150), "{button:?}");
        input.button(button, false).unwrap();
        next(&heard, "뗌", |m| m == release);
    }

    // 휠: 아래 · 오른쪽이 양수다. 한 칸이 안 되는 것도 그대로 간다
    let turned = |w: usize| (w >> 16) as u16 as i16;
    input.wheel(0.0, 1.0).unwrap();
    assert_eq!(turned(next(&heard, "휠", |m| m == WM_MOUSEWHEEL).1), -120);
    input.wheel(0.0, -0.25).unwrap();
    assert_eq!(turned(next(&heard, "잔 휠", |m| m == WM_MOUSEWHEEL).1), 30);
    input.wheel(2.0, 0.0).unwrap();
    assert_eq!(turned(next(&heard, "가로 휠", |m| m == WM_MOUSEHWHEEL).1), 240);
    input.wheel(0.0, 0.005).unwrap();
    input.wheel(0.0, 0.005).unwrap();
    assert_eq!(turned(next(&heard, "모은 휠", |m| m == WM_MOUSEWHEEL).1), -1);

    // 키: 창이 받은 스캔 코드(확장 비트 포함)와 가상 키를 견준다
    let down = |m: u32| m == WM_KEYDOWN || m == WM_SYSKEYDOWN;
    let up = |m: u32| m == WM_KEYUP || m == WM_SYSKEYUP;
    let mut wrong = Vec::new();
    // 시작 메뉴 · 화면 저장 · 소리 키는 창에 오지 않거나 데스크톱을 바꾼다. 일본 자판의 키는 이 배열에 없다
    let skip = |code: &str| ["Super", "PrintScreen", "AudioVolume", "Lang", "Intl", "Kana", "Convert", "NonConvert", "NumpadComma", "NumpadEqual", "F1"].iter().any(|s| code.starts_with(s) && (*s != "F1" || code == "F1"));
    for k in keys::KEYS.iter().filter(|k| !skip(k.code)) {
        input.key(k.hid, true).unwrap();
        let (_, vk, l) = next(&heard, k.code, down);
        input.key(k.hid, false).unwrap();
        next(&heard, k.code, up);
        let got = ((l >> 16 & 0xff) | if l >> 24 & 1 == 1 { 0xe000 } else { 0 }) as u16;
        let want = expected(k.code);
        if want.is_some_and(|(s, v)| s != got || v != vk) {
            wrong.push(format!("{}: 스캔 {got:#x} 가상 {vk:#x}, 바란 것 {want:x?}", k.code));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // 켜진 CapsLock · NumLock · ScrollLock 을 되돌린다
    for code in ["CapsLock", "NumLock", "ScrollLock"] {
        let hid = keys::by_code(code).unwrap().hid;
        input.key(hid, true).unwrap();
        input.key(hid, false).unwrap();
        next(&heard, code, up);
    }

    // 한/영: 누를 때 눌렀다 떼고, 뗄 때는 아무것도 하지 않는다. 눌린 Shift 는 떼었다가 되돌린다
    let shift = keys::by_code("ShiftLeft").unwrap().hid;
    input.key(shift, true).unwrap();
    input.key(keys::HANGUL, true).unwrap();
    input.key(keys::HANGUL, false).unwrap();
    input.key(shift, false).unwrap();
    let keys: Vec<_> = (0..6).map(|_| next(&heard, "한/영", |m| down(m) || up(m))).map(|(m, vk, _)| (down(m), vk)).collect();
    assert_eq!(keys, [(true, 0x10), (false, 0x10), (true, 0x15), (false, 0x15), (true, 0x10), (false, 0x10)]);
    input.key(keys::HANJA, true).unwrap();
    assert_eq!(next(&heard, "한자", down).1, 0x19);
    next(&heard, "한자", up);
    *HEARD.lock().unwrap() = None;
}

/// 미국 자판에서 그 키가 줘야 하는 스캔 코드와 가상 키. 자리마다 하나씩 대표만 본다
fn expected(code: &str) -> Option<(u16, usize)> {
    Some(match code {
        "KeyA" => (0x1e, 0x41),
        "KeyZ" => (0x2c, 0x5a),
        "Digit1" => (0x02, 0x31),
        "Enter" => (0x1c, 0x0d),
        "Escape" => (0x01, 0x1b),
        "Space" => (0x39, 0x20),
        "Backquote" => (0x29, 0xc0),
        "Backslash" => (0x2b, 0xdc),
        "F10" => (0x44, 0x79),
        "F12" => (0x58, 0x7b),
        "F13" => (0x64, 0x7c),
        "F24" => (0x76, 0x87),
        "Pause" => (0x45, 0x13),
        "NumLock" => (0x45, 0x90),
        "ScrollLock" => (0x46, 0x91),
        "Insert" => (0xe052, 0x2d),
        "Delete" => (0xe053, 0x2e),
        "Home" => (0xe047, 0x24),
        "End" => (0xe04f, 0x23),
        "PageUp" => (0xe049, 0x21),
        "PageDown" => (0xe051, 0x22),
        "ArrowLeft" => (0xe04b, 0x25),
        "ArrowUp" => (0xe048, 0x26),
        "ArrowRight" => (0xe04d, 0x27),
        "ArrowDown" => (0xe050, 0x28),
        "NumpadDivide" => (0xe035, 0x6f),
        "NumpadMultiply" => (0x37, 0x6a),
        "NumpadEnter" => (0xe01c, 0x0d),
        "ContextMenu" => (0xe05d, 0x5d),
        "ControlLeft" => (0x1d, 0x11),
        "ControlRight" => (0xe01d, 0x11),
        "ShiftLeft" => (0x2a, 0x10),
        "ShiftRight" => (0x36, 0x10),
        "AltLeft" => (0x38, 0x12),
        "AltRight" => (0xe038, 0x12),
        _ => return None,
    })
}
