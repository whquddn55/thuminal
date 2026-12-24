//! 이 OS 의 화면 · 입력 · 소리 · 코덱 · 클립보드 어댑터를 고른다. OS 마다 파일 하나다.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

pub use os::{audio, clipboard, codecs, input, screen};
