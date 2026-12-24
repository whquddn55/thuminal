//! 꺼진 화면을 켜고, 보는 동안 화면 보호기 · 절전이 끼어들지 못하게 한다.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use tracing::warn;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Power::{POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired, PowerSetRequest};
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput};
use windows::core::{PWSTR, w};

/// 화면 보호기와 자동 잠금은 전원 요청이 아니라 마지막 입력 때를 본다. 가장 짧은 설정(1분)보다 자주 되돌린다
const NUDGE: Duration = Duration::from_secs(25);

/// 들고 있는 동안 깨어 있다. 전원 요청은 프로세스가 죽으면 Windows 가 거둔다
pub struct Awake {
    request: Option<Request>,
    _stop: mpsc::Sender<()>,
}

/// 전원 요청 손잡이. `powercfg /requests` 에 까닭과 함께 보인다
struct Request(HANDLE);

// SAFETY: 커널 개체의 손잡이라 어느 스레드에서 써도 된다
unsafe impl Send for Request {}

const KINDS: [POWER_REQUEST_TYPE; 2] = [PowerRequestDisplayRequired, PowerRequestSystemRequired];

impl Awake {
    pub fn new() -> Self {
        let why = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(w!("thuminal 원격 제어").0.cast_mut()) },
        };
        // SAFETY: 까닭 글은 상수라 늘 살아 있고 Windows 는 읽기만 한다
        let request = unsafe { PowerCreateRequest(&why) }.map(Request);
        match &request {
            Ok(r) => {
                for kind in KINDS {
                    // SAFETY: 막 만든 손잡이다
                    if let Err(e) = unsafe { PowerSetRequest(r.0, kind) } {
                        warn!(event = "keep_awake_failed", error = %e);
                    }
                }
            }
            Err(e) => warn!(event = "keep_awake_failed", error = %e),
        }
        // 이미 꺼진 화면은 입력이 있어야 켜진다
        nudge();
        let (stop, stopped) = mpsc::channel();
        std::thread::spawn(move || {
            while stopped.recv_timeout(NUDGE) == Err(RecvTimeoutError::Timeout) {
                nudge();
            }
        });
        Self { request: request.ok(), _stop: stop }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        let Some(r) = &self.request else { return };
        // SAFETY: 이 값이 가진 손잡이다. 건 요청을 거두고 닫는다
        unsafe {
            for kind in KINDS {
                let _ = PowerClearRequest(r.0, kind);
            }
            let _ = CloseHandle(r.0);
        }
    }
}

/// 제자리에서 움직인 것으로 해, 포인터를 옮기지 않고 입력이 있었던 것으로 만든다
fn nudge() {
    let still = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_MOVE, ..Default::default() } } };
    // SAFETY: 입력 하나와 그 크기를 넘긴다
    unsafe { SendInput(&[still], size_of::<INPUT>() as i32) };
}
