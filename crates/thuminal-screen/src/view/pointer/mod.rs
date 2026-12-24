//! 포인터가 창의 어디에 있나. OS 마다 파일 하나다.
//!
//! 다른 프로그램에서 파일을 끌고 오는 동안에는 창 라이브러리가 포인터 이동을 알려 주지 않아, 어느 자리에 놓으려는지 직접 묻는다.
//!
//! - `inside(창)`: 창 내용의 왼쪽 위를 (0, 0) 으로 한 자리 (화소). 알 수 없으면 `None`

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

pub use os::inside;
