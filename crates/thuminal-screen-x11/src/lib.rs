//! X11 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! 한 컴퓨터에 X 서버가 여럿일 수 있다 (모니터의 `:0` 과 가상 화면 `:99` 처럼). 볼 수 있는 서버의 모니터를 모두 낸다.
#![cfg(target_os = "linux")]

mod awake;
mod capture;
mod display;
mod fit;
mod input;

pub use display::{Display, Keys, VIRTUAL_AUTH, X11};
pub use fit::Held;
pub use input::X11Input;

pub fn uid() -> u32 {
    // SAFETY: 언제나 성공하는 시스템 호출이다
    unsafe { libc::getuid() }
}

/// 띄운 스레드가 끝나면 이 프로세스도 끝나게 한다 (갑자기 죽어도 X 서버가 남지 않는다)
pub fn end_with_parent(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: fork 뒤 exec 전에 prctl 만 부른다 (async-signal-safe)
    unsafe {
        cmd.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        })
    };
}
