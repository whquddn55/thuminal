//! 시험의 상대 프로그램: 형식을 마음대로 넣는 창([`Other`])과, 우리 코드와 상관없는 진짜 프로그램인 PowerShell([`ps`]).
#![allow(dead_code, reason = "시험마다 쓰는 것이 다르다")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

/// 클립보드는 하나뿐이라 시험을 하나씩 돌린다. 사용자가 복사해 둔 것을 지우지 않게 CI 가 아니면 하지 않는다
pub fn alone() -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    if std::env::var_os("CI").is_none() {
        eprintln!("이 컴퓨터의 진짜 클립보드를 덮어쓰므로 CI 에서만 한다 (CI=1 이면 한다)");
        return None;
    }
    Some(ONE.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn format(name: &str) -> u32 {
    // SAFETY: NUL 로 끝나는 이름이다
    unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
}

pub fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// 클립보드를 연 채로 한다
pub fn opened<T>(window: Option<HWND>, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    // SAFETY: 연 것을 이 함수가 닫는다
    while unsafe { OpenClipboard(window) }.is_err() {
        assert!(start.elapsed() < Duration::from_secs(20), "클립보드를 열지 못한다");
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = f();
    // SAFETY: 위에서 열었다
    unsafe { CloseClipboard() }.unwrap();
    out
}

/// 전역 메모리에 담아 넣는다. 클립보드를 열었거나 WM_RENDERFORMAT 에 답하는 중이어야 한다
pub fn set(format: u32, bytes: &[u8]) {
    // SAFETY: 새로 잡은 메모리에 그 크기만큼 쓰고 클립보드에 넘긴다
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).unwrap();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(h).cast(), bytes.len());
        let _ = GlobalUnlock(h);
        SetClipboardData(format, Some(HANDLE(h.0))).unwrap();
    }
}

/// 지금 클립보드에 든 형식 하나를 그대로 읽는다
pub fn raw(format: u32) -> Option<Vec<u8>> {
    // SAFETY: 연 동안 받은 메모리를 크기만큼 베낀다
    opened(None, || unsafe {
        let h = HGLOBAL(GetClipboardData(format).ok()?.0);
        let bytes = std::slice::from_raw_parts(GlobalLock(h).cast::<u8>(), GlobalSize(h)).to_vec();
        let _ = GlobalUnlock(h);
        Some(bytes)
    })
}

/// 클립보드를 비운다. 주인은 없다
pub fn clear() {
    // SAFETY: 열어 둔 동안 비운다
    opened(None, || unsafe { EmptyClipboard() }.unwrap());
}

pub enum How {
    /// 바로 넣는다
    Now,
    /// 누가 달라고 할 때 만든다
    Late,
    /// 달라고 해도 [`Other::wake`] 할 때까지 답하지 않는다 (멈춘 프로그램)
    Silent,
}

/// 복사한 프로그램. 버리면 창을 닫는다
pub struct Other {
    window: isize,
    wake: mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

thread_local! {
    static LATE: RefCell<HashMap<u32, Vec<u8>>> = RefCell::default();
}

impl Other {
    pub fn copy(formats: &[(u32, &[u8])], how: How) -> Self {
        let formats: Vec<(u32, Vec<u8>)> = formats.iter().map(|(f, b)| (*f, b.to_vec())).collect();
        let (tx, rx) = mpsc::channel();
        let (wake, woken) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // SAFETY: 이 스레드의 창과 메시지만 다룬다
            unsafe {
                let module = GetModuleHandleW(None).unwrap().into();
                let class = w!("thuminal clipboard test");
                RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module, lpszClassName: class, ..Default::default() });
                let window = CreateWindowExW(WINDOW_EX_STYLE(0), class, None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(module), None).unwrap();
                opened(Some(window), || {
                    EmptyClipboard().unwrap();
                    for (f, b) in &formats {
                        match how {
                            How::Now => set(*f, b),
                            _ => {
                                let _ = SetClipboardData(*f, None);
                            }
                        }
                    }
                });
                if !matches!(how, How::Now) {
                    LATE.set(formats.into_iter().collect());
                }
                tx.send(window.0 as isize).unwrap();
                if matches!(how, How::Silent) {
                    let _ = woken.recv();
                }
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).0 > 0 {
                    DispatchMessageW(&m);
                }
            }
        });
        Self { window: rx.recv().unwrap(), wake, thread: Some(thread) }
    }

    pub fn wake(&self) {
        let _ = self.wake.send(());
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        self.wake();
        // SAFETY: 창 스레드에 닫으라고 한다
        let _ = unsafe { PostMessageW(Some(HWND(self.window as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

unsafe extern "system" fn proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_RENDERFORMAT => {
            if let Some(b) = LATE.with_borrow(|m| m.get(&(w.0 as u32)).cloned()) {
                set(w.0 as u32, &b);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: 이 스레드의 메시지 줄을 끝낸다
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: 받은 것을 그대로 넘긴다
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

/// Windows PowerShell 에서 돌리고 찍은 것을 받는다. .NET 의 클립보드(`[Forms.Clipboard]`)를 쓸 수 있다
pub fn ps(script: &str) -> String {
    let script = format!("$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms,System.Drawing; {script}");
    let out = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script]).output().unwrap();
    assert!(out.status.success(), "{script}\n{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']).to_string()
}

pub fn eventually(what: &str, mut ok: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(20), "{what}: 되지 않는다");
        std::thread::sleep(Duration::from_millis(10));
    }
    start.elapsed()
}
