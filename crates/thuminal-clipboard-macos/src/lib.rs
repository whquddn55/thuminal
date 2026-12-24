//! macOS 클립보드 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! 아직 뼈대뿐이다. 채울 때 지킬 것은 `thuminal-clipboard` 의 모듈 설명에 있다: `NSPasteboard.general` 의 `changeCount` 를
//! 0.2초쯤마다 보고(알림이 없다), 쓴 뒤의 값을 기억해 우리가 쓴 것을 가르고, `public.utf8-plain-text` · `public.html` ·
//! `public.png`(없으면 `public.tiff`) · `public.file-url` 을 읽고 쓴다. 채운 뒤 `thuminald` 의 `screen_helper` 가 도우미를 띄우는지 본다
#![cfg(target_os = "macos")]

use thuminal_clipboard::{Changed, ClipboardBackend, ClipboardError, Content, Reading, Result};

pub struct Clipboard;

fn missing<T>() -> Result<T> {
    Err(ClipboardError::Unsupported("이 OS 의 클립보드는 아직 공유하지 못해요".into()))
}

impl ClipboardBackend for Clipboard {
    fn start(&self, _: Changed) -> Result<bool> {
        missing()
    }

    fn read(&self) -> Result<Reading> {
        missing()
    }

    fn write(&self, _: Content) -> Result<()> {
        missing()
    }
}
