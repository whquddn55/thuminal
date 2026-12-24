//! 꺼진 화면을 켜고, 보는 동안 화면 끄기 · 화면 보호기 · 잠자기를 막는다.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use objc2_core_foundation::CFString;
use objc2_core_graphics::{CGDisplayIsAsleep, CGMainDisplayID};
use objc2_foundation::NSActivityOptions;
use objc2_io_kit::{IOPMAssertionCreateWithName, IOPMAssertionDeclareUserActivity, IOPMAssertionID, IOPMAssertionRelease, IOPMUserActiveType, kIOPMAssertionLevelOn};
use tracing::warn;

use crate::app::Activity;

/// 화면 보호기는 마지막 사용자 활동 때를 본다. 가장 짧은 설정(1분)보다 자주 알린다
const NUDGE: Duration = Duration::from_secs(25);
/// 꺼진 화면이 켜질 때까지 기다리는 한도. 켜지기 전에는 모니터를 읽어도 검다
const WAKE: Duration = Duration::from_secs(3);

/// 들고 있는 동안 깨어 있다. 도우미가 죽으면 macOS 가 막던 것을 거둔다
pub struct Awake {
    _stop: mpsc::Sender<()>,
    _hold: Hold,
    _activity: Activity,
}

impl Awake {
    pub fn new() -> Self {
        let mut active = 0;
        nudge(&mut active);
        let until = Instant::now() + WAKE;
        while CGDisplayIsAsleep(CGMainDisplayID()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let (stop, stopped) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            while stopped.recv_timeout(NUDGE) == Err(RecvTimeoutError::Timeout) {
                nudge(&mut active);
            }
            IOPMAssertionRelease(active);
        });
        // 보내는 동안에는 타이머도 늦추지 않게 한다
        Self { _stop: stop, _hold: Hold::display(), _activity: Activity::begin(NSActivityOptions::UserInteractive) }
    }
}

/// 사용자가 쓰고 있다고 알린다. 화면이 꺼져 있으면 켜진다. 같은 표식을 다시 주면 시간만 늘어난다
fn nudge(id: &mut IOPMAssertionID) {
    let name = CFString::from_static_str("thuminal 원격 제어");
    // SAFETY: 살아 있는 글과 표식을 주고받을 변수를 넘긴다
    let e = unsafe { IOPMAssertionDeclareUserActivity(Some(&name), IOPMUserActiveType::Local, id) };
    if e != 0 {
        warn!(event = "user_activity_failed", code = e);
    }
}

/// 화면을 끄지 못하게 하는 표식
struct Hold(Option<IOPMAssertionID>);

impl Hold {
    fn display() -> Self {
        let (kind, name) = (CFString::from_static_str("PreventUserIdleDisplaySleep"), CFString::from_static_str("thuminal 원격 제어"));
        let mut id = 0;
        // SAFETY: 살아 있는 글과 표식을 받을 변수를 넘긴다
        let e = unsafe { IOPMAssertionCreateWithName(Some(&kind), kIOPMAssertionLevelOn, Some(&name), &mut id) };
        if e != 0 {
            warn!(event = "display_hold_failed", code = e);
        }
        Self((e == 0).then_some(id))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            IOPMAssertionRelease(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held() -> usize {
        let out = std::process::Command::new("pmset").args(["-g", "assertions"]).output().unwrap();
        let me = format!("pid {}(", std::process::id());
        String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(&me) && l.contains("PreventUserIdleDisplaySleep")).count()
    }

    #[test]
    fn holds_the_display_until_dropped() {
        assert_eq!(held(), 0);
        let awake = Awake::new();
        assert_eq!(held(), 1);
        drop(awake);
        assert_eq!(held(), 0);
    }
}
