//! 잠금 화면 · 관리자 승인 창(UAC)까지 제어하게 하는, 권한 높은 도우미.
//!
//! 관리자 권한으로 도는 코드라 안전 규칙이 기능보다 먼저다. 권한을 다루는 것은 모두 이 크레이트에 있다.
//!
//! 1. 관리자만 쓸 수 있는 자리의 파일만 실행한다 ([`trust`]). 사용자가 쓸 수 있는 앱 폴더의 것은 SYSTEM 으로 돌리지 않는다.
//! 2. 이 컴퓨터 안의 프로그램이 권한을 빌려 쓰지 못하게 한다. 데몬은 사용자 권한이라 그 말을 믿지 않고, 들일 상대를 [`guard`] 가
//!    스스로 확인한다. 확인하지 못하면 들이지 않는다.
//! 3. 파이프는 만든 쪽이 권한을 정하고, 붙는 쪽이 상대가 누구인지 확인한다 ([`token`]).
//! 4. 파일 받기와 소리는 로그인한 사용자의 권한으로 한다.
//!
//! Windows 의 짜임:
//! ```text
//! thuminal-screen service run    SYSTEM 서비스 (세션 0). 화면은 만지지 않는다. 도우미를 띄우고 Ctrl+Alt+Del 을 보낸다
//!    └ thuminal-screen service host    이 컴퓨터 앞의 세션 안에서 도는 SYSTEM 도우미. 화면을 내고 입력을 넣는다
//!         └ thuminal-screen service sound    소리만 잡는 사용자 권한 프로세스
//! ```

pub mod guard;

#[cfg(windows)]
mod address;
#[cfg(windows)]
mod attention;
#[cfg(windows)]
mod inbound;
#[cfg(windows)]
mod install;
#[cfg(windows)]
mod launch;
#[cfg(windows)]
mod seat;
#[cfg(windows)]
mod service;
#[cfg(windows)]
mod talk;
#[cfg(windows)]
pub mod token;
#[cfg(windows)]
pub mod trust;

#[cfg(windows)]
pub use inbound::{allow_inbound, ask_inbound};
#[cfg(windows)]
pub use install::{Trouble, disable, enable, install, status, uninstall};
#[cfg(windows)]
pub use launch::Child;
#[cfg(windows)]
pub use seat::Seat;
#[cfg(windows)]
pub use service::run;

/// 권한 있는 프로세스가 맨 먼저 부른다. DLL 을 시스템 폴더에서만 찾는다
#[cfg(windows)]
pub fn only_system_libraries() -> Result<(), String> {
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
    // SAFETY: 이 프로세스의 설정만 바꾼다
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.map_err(failed("DLL 을 찾는 자리를 정하지 못했다"))
}

/// 무엇을 하다 난 오류인지 붙인다
#[cfg(windows)]
fn failed(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}: {e}")
}

#[cfg(windows)]
fn wide(path: &std::path::Path) -> windows::core::HSTRING {
    windows::core::HSTRING::from(path.as_os_str())
}
