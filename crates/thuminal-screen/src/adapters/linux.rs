use std::sync::Arc;

use thuminal_audio_pulse::Pulse;
use thuminal_clipboard::ClipboardBackend;
use thuminal_clipboard_x11::X11Clipboard;
use thuminal_codec_openh264::OpenH264;
use thuminal_screen_core::host::InputFactory;
use thuminal_screen_core::{AudioSource, Codecs, ScreenSource};
use thuminal_screen_x11::{X11, X11Input};

/// `THUMINAL_X11_DISPLAYS=95,96` 이면 그 X 서버만 본다 (시험용)
fn x11() -> X11 {
    match std::env::var("THUMINAL_X11_DISPLAYS") {
        Ok(list) => X11::only(list.split(',').filter_map(|n| n.trim().parse().ok()).collect()),
        Err(_) => X11::all(),
    }
}

pub fn codecs() -> Arc<dyn Codecs> {
    Arc::new(OpenH264)
}

pub fn screen() -> Arc<dyn ScreenSource> {
    Arc::new(x11())
}

pub fn input() -> InputFactory {
    Arc::new(|| Ok(Box::new(X11Input::new(x11())?)))
}

pub fn audio() -> Option<Arc<dyn AudioSource>> {
    let pulse = Pulse::new();
    pulse.found().then(|| Arc::new(pulse) as _)
}

pub fn clipboard() -> Arc<dyn ClipboardBackend> {
    Arc::new(X11Clipboard::new(x11()))
}
