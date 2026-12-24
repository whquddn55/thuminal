//! 화면 기록 · 손쉬운 사용 권한.
//!
//! 권한은 "책임 프로세스" 에 붙는다. 데몬이 도우미 앱을 LaunchServices 로 띄우므로 그것이 `thuminal-screen.app` 이다.
//! 이미 도는 프로세스는 화면 기록을 새로 허락받아도 알지 못한다. 그래서 새 프로세스로 물어보고([`now`] 를 부르는 `permissions` 명령),
//! 허락됐으면 도우미가 스스로 끝난다([`granted_since`]). 보는 쪽은 저절로 다시 붙고 데몬은 새 도우미를 띄운다.

use std::process::{Command, Stdio};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use objc2_application_services::{AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt};
use objc2_core_foundation::CFBoolean;
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use thuminal_screen_core::ScreenError;

use crate::cf::dict;

/// 새로 허락받았는지 보는 간격
const POLL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    /// 화면 기록 (화면 · 소리 잡기)
    pub screen: bool,
    /// 손쉬운 사용 (입력 넣기, 시스템 단축키 잡기)
    pub input: bool,
}

/// 이 프로세스의 권한. 창을 띄우지 않는다
pub fn now() -> Access {
    Access { screen: CGPreflightScreenCaptureAccess(), input: trusted() }
}

pub fn trusted() -> bool {
    // SAFETY: 인자가 없고 어느 스레드에서나 부를 수 있다
    unsafe { AXIsProcessTrusted() }
}

/// 화면 기록 권한 창을 띄운다. macOS 는 앱마다 처음 한 번만 띄우고, 그 뒤에는 시스템 설정에서 켜야 한다
pub fn ask_screen() -> bool {
    CGRequestScreenCaptureAccess()
}

/// 손쉬운 사용 권한 창을 띄운다
pub fn ask_input() -> bool {
    // SAFETY: 살아 있는 상수 글이다
    let prompt = unsafe { kAXTrustedCheckOptionPrompt };
    let options = dict(&[(prompt, CFBoolean::new(true))]);
    // SAFETY: 문서가 정한 열쇠 하나를 담은 사전이다
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) }
}

/// 화면 기록 권한이 있는지 본다. 없으면 도우미마다 한 번 창을 띄우고, 켜지는 것을 지켜본다
pub fn need_screen() -> Result<(), ScreenError> {
    if CGPreflightScreenCaptureAccess() {
        return Ok(());
    }
    static ASK: Once = Once::new();
    let mut given = false;
    ASK.call_once(|| {
        given = ask_screen();
        watch();
    });
    if given { Ok(()) } else { Err(denied_screen()) }
}

/// 켜면 저절로 되므로 보는 쪽은 기다린다
pub fn denied_screen() -> ScreenError {
    ScreenError::Waiting(
        "그 맥에서 화면 기록을 허용해 주세요. 시스템 설정 > 개인정보 보호 및 보안 > 화면 및 시스템 오디오 녹음에서 thuminal 원격 제어를 켜면 저절로 다시 연결돼요".into(),
    )
}

/// 손쉬운 사용 권한이 있는지 본다. 없으면 도우미마다 한 번 창을 띄운다. 이 권한은 켜는 즉시 듣는다
pub fn need_input() -> Result<(), ScreenError> {
    if trusted() {
        return Ok(());
    }
    static ASK: Once = Once::new();
    ASK.call_once(|| {
        ask_input();
    });
    Err(ScreenError::Waiting("그 맥에서 입력을 허용해 주세요. 시스템 설정 > 개인정보 보호 및 보안 > 손쉬운 사용에서 thuminal 원격 제어를 켜면 바로 쓸 수 있어요".into()))
}

static GRANTED: AtomicBool = AtomicBool::new(false);

/// 화면 기록이 막힌 뒤에 허락됐다. 이 프로세스는 다시 떠야 화면을 잡을 수 있다
pub fn granted_since() -> bool {
    GRANTED.load(Ordering::Relaxed)
}

fn watch() {
    let Ok(me) = std::env::current_exe() else { return };
    std::thread::spawn(move || {
        while !GRANTED.load(Ordering::Relaxed) {
            std::thread::sleep(POLL);
            // 자식도 책임 프로세스가 같아 같은 권한으로 답한다
            let ok = Command::new(&me).args(["permissions", "--need-screen"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            match ok {
                Ok(s) if s.success() => GRANTED.store(true, Ordering::Relaxed),
                Ok(_) => {}
                Err(_) => return,
            }
        }
    });
}
