use std::sync::Arc;

use thuminal_clipboard::ClipboardBackend;
use thuminal_clipboard_windows::Clipboard;
use thuminal_codec_openh264::OpenH264;
use thuminal_screen_core::host::InputFactory;
use thuminal_screen_core::{AudioSource, Codecs, ScreenError, ScreenSource};
use thuminal_screen_windows::Screens;

pub fn codecs() -> Arc<dyn Codecs> {
    Arc::new(OpenH264)
}

pub fn screen() -> Arc<dyn ScreenSource> {
    Arc::new(Screens)
}

pub fn input() -> InputFactory {
    Arc::new(|| Err(ScreenError::Unavailable("이 OS 에는 아직 입력을 넣지 못해요".into())))
}

pub fn audio() -> Option<Arc<dyn AudioSource>> {
    None
}

pub fn clipboard() -> Arc<dyn ClipboardBackend> {
    Arc::new(Clipboard)
}
