//! 이 OS 의 화면 · 입력 · 코덱 어댑터를 고른다.

use std::sync::Arc;

use thuminal_codec_openh264::OpenH264;
use thuminal_screen_core::host::InputFactory;
use thuminal_screen_core::{Codecs, ScreenSource};

pub fn codecs() -> Arc<dyn Codecs> {
    Arc::new(OpenH264)
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;
    use thuminal_screen_x11::{X11, X11Input};

    /// `THUMINAL_X11_DISPLAYS=95,96` 이면 그 X 서버만 본다 (시험용)
    fn x11() -> X11 {
        match std::env::var("THUMINAL_X11_DISPLAYS") {
            Ok(list) => X11::only(list.split(',').filter_map(|n| n.trim().parse().ok()).collect()),
            Err(_) => X11::all(),
        }
    }

    pub fn screen() -> Arc<dyn ScreenSource> {
        Arc::new(x11())
    }

    pub fn input() -> InputFactory {
        Arc::new(|| Ok(Box::new(X11Input::new(x11())?)))
    }
}

#[cfg(not(target_os = "linux"))]
mod os {
    use super::*;
    use thuminal_screen_core::{Capture, Monitor, Result, ScreenError};

    struct Missing;

    fn missing<T>() -> Result<T> {
        Err(ScreenError::Unavailable("이 OS 의 화면은 아직 내보내지 못해요".into()))
    }

    impl ScreenSource for Missing {
        fn monitors(&self) -> Result<Vec<Monitor>> {
            missing()
        }

        fn open(&self, _: u32) -> Result<Box<dyn Capture>> {
            missing()
        }
    }

    pub fn screen() -> Arc<dyn ScreenSource> {
        Arc::new(Missing)
    }

    pub fn input() -> InputFactory {
        Arc::new(missing)
    }
}

pub use os::{input, screen};
