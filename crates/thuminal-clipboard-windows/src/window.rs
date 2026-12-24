//! 클립보드가 바뀐 것을 듣고, 우리가 넣은 것의 주인이 되는 보이지 않는 창. 전용 스레드가 돌린다.

use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::time::Duration;

use thuminal_clipboard::{Changed, ClipboardError, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::board;

/// 할 일이 왔다
const JOB: u32 = WM_APP;
/// 창 스레드는 오래 걸리는 일을 하지 않는다. 이만큼 답이 없으면 무엇이 잘못된 것이다
const ANSWER: Duration = Duration::from_secs(10);

type Job = Box<dyn FnOnce(HWND) + Send>;

struct State {
    changed: Changed,
    jobs: Receiver<Job>,
    /// 마지막으로 알린 때의 순번
    seen: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub struct Window {
    /// 창 핸들. `HWND` 는 스레드를 넘지 못해 수로 든다
    at: isize,
    jobs: Sender<Job>,
}

impl Window {
    pub fn open(changed: Changed) -> Result<Self> {
        let (jobs, take) = mpsc::channel();
        let (ready, opened) = mpsc::sync_channel(1);
        let state = State { changed, jobs: take, seen: board::sequence() };
        std::thread::Builder::new().name("clipboard".into()).spawn(move || run(state, &ready)).map_err(ClipboardError::other)?;
        let at = opened.recv().map_err(ClipboardError::other)??;
        Ok(Self { at, jobs })
    }

    /// 창 스레드에서 하고 답을 받는다. 클립보드를 바꾸는 것은 주인이 될 창의 스레드가 해야 한다
    pub fn run<T: Send + 'static>(&self, f: impl FnOnce(HWND) -> T + Send + 'static) -> Result<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |window| {
            let _ = tx.send(f(window));
        });
        self.jobs.send(job).map_err(|_| ClipboardError::Failed("클립보드 창이 닫혔어요".into()))?;
        self.post(JOB)?;
        rx.recv_timeout(ANSWER).map_err(|_| ClipboardError::Failed("클립보드가 답하지 않아요".into()))
    }

    fn post(&self, message: u32) -> Result<()> {
        // SAFETY: 메시지 하나를 넣는다. 창이 이미 없으면 오류가 온다
        unsafe { PostMessageW(Some(HWND(self.at as *mut _)), message, WPARAM(0), LPARAM(0)) }.map_err(ClipboardError::other)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.post(WM_CLOSE);
    }
}

fn run(state: State, ready: &SyncSender<Result<isize>>) {
    STATE.set(Some(state));
    // SAFETY: 이 스레드가 만든 창과 메시지만 다룬다. 창 함수는 프로세스가 끝날 때까지 있다
    unsafe {
        let window = match create() {
            Ok(w) => w,
            Err(e) => {
                let _ = ready.send(Err(ClipboardError::other(e)));
                return;
            }
        };
        let _ = ready.send(Ok(window.0 as isize));
        let mut m = MSG::default();
        // 0 이면 끝, -1 이면 오류다
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            DispatchMessageW(&m);
        }
    }
}

/// # Safety
/// 만든 스레드가 메시지를 돌려야 한다
unsafe fn create() -> windows::core::Result<HWND> {
    let class = w!("thuminal clipboard");
    // SAFETY: 클래스 이름은 고정 문자열이고 창 함수는 늘 있다. 이미 등록했으면 실패하지만 창은 만들어진다
    unsafe {
        let module = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module, lpszClassName: class, ..Default::default() });
        let window = CreateWindowExW(WINDOW_EX_STYLE(0), class, None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(module), None)?;
        AddClipboardFormatListener(window)?;
        Ok(window)
    }
}

unsafe extern "system" fn proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_CLIPBOARDUPDATE => {
            // 우리가 넣은 것이면 주인이 이 창이다. 넣은 바로 뒤에 다른 프로그램이 복사했으면 주인이 이미 바뀌어 있어 놓치지 않는다
            let ours = board::owner() == Some(window);
            let now = board::sequence();
            STATE.with_borrow_mut(|s| {
                let Some(s) = s else { return };
                // 한 번 바뀐 것을 두 번 알리지 않는다. 순번을 볼 수 없는 자리면 늘 0 이다
                let again = now != 0 && now == s.seen;
                s.seen = now;
                if !ours && !again {
                    (s.changed)();
                }
            });
            LRESULT(0)
        }
        JOB => {
            // 하는 동안 이 창에 다른 메시지가 올 수 있어 빌린 것을 먼저 놓는다
            while let Some(job) = STATE.with_borrow(|s| s.as_ref()?.jobs.try_recv().ok()) {
                job(window);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: 이 창의 듣기를 그만두고 이 스레드의 메시지 줄을 끝낸다
            unsafe {
                let _ = RemoveClipboardFormatListener(window);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        // SAFETY: 받은 것을 그대로 넘긴다
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}
