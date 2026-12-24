use std::sync::Arc;

use thuminal_codec_openh264::OpenH264;
use thuminal_screen_core::host::InputFactory;
use thuminal_screen_core::{AudioSource, Codecs, ScreenError, ScreenSource};
use thuminal_screen_windows::{Screens, Way};

pub fn codecs() -> Arc<dyn Codecs> {
    Arc::new(OpenH264)
}

/// `THUMINAL_SCREEN_CAPTURE=wgc` · `dxgi` · `gdi` 이면 그 길로만 잡는다 (진단용)
pub fn screen() -> Arc<dyn ScreenSource> {
    Arc::new(Screens::only(std::env::var("THUMINAL_SCREEN_CAPTURE").ok().and_then(|w| Way::parse(&w))))
}

pub fn input() -> InputFactory {
    Arc::new(|| Err(ScreenError::Unavailable("이 OS 에는 아직 입력을 넣지 못해요".into())))
}

pub fn audio() -> Option<Arc<dyn AudioSource>> {
    None
}
