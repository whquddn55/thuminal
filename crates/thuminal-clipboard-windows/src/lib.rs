//! Windows 클립보드 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! 아직 뼈대뿐이다. 채울 때 지킬 것은 `thuminal-clipboard` 의 모듈 설명에 있다: `AddClipboardFormatListener` +
//! `WM_CLIPBOARDUPDATE` 로 지켜보고, `GetClipboardSequenceNumber` 로 우리가 쓴 것을 가르고, `CF_UNICODETEXT` · `CF_HTML` ·
//! `PNG`(없으면 `CF_DIBV5`) · `CF_HDROP` 을 읽고 쓴다. 채운 뒤 `thuminald` 의 `screen_helper` 가 도우미를 띄우는지 본다
#![cfg(target_os = "windows")]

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
