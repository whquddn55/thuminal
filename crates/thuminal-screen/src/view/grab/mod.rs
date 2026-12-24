//! 시스템 단축키(Alt+Tab · Super · ⌘Tab 등)를 창 관리자보다 먼저 받는다. OS 마다 파일 하나다.
//!
//! - `grab(창)`: 잡았으면(또는 이 화면에서는 잡을 수 없으면) 참. 다른 프로그램이 잡고 있으면 거짓이니 조금 뒤 다시 한다
//! - `release(창)`: 놓는다. 포커스를 잃거나 설정을 끄면 부른다

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

pub use os::Grabber;
