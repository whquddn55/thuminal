//! macOS 화면 잡기 · 입력 · 소리 · 하드웨어 코덱 어댑터. 다른 OS 에서는 빈 크레이트다.
#![cfg(target_os = "macos")]

use thuminal_screen_core::{Capture, Monitor, Result, ScreenError, ScreenSource};

/// 이 컴퓨터의 모니터들
pub struct Screens;

fn missing<T>() -> Result<T> {
    Err(ScreenError::Unavailable("이 OS 의 화면은 아직 내보내지 못해요".into()))
}

impl ScreenSource for Screens {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        missing()
    }

    fn open(&self, _: u32) -> Result<Box<dyn Capture>> {
        missing()
    }
}
