use std::sync::Arc;

use thuminal_clipboard::ClipboardBackend;
use thuminal_clipboard_windows::Clipboard;
use thuminal_codec_openh264::OpenH264;
use thuminal_protocol::{ScreenAccess, ScreenGrant};
use thuminal_screen_core::host::InputFactory;
use thuminal_screen_core::{AudioSource, Codecs, ScreenSource};
use thuminal_screen_windows::{HardwareFirst, Loopback, Screens, Way, WindowsInput};

/// `THUMINAL_SCREEN_CODEC=cpu` 이면 하드웨어 코덱을 쓰지 않는다 (진단용)
pub fn codecs() -> Arc<dyn Codecs> {
    if std::env::var("THUMINAL_SCREEN_CODEC").is_ok_and(|c| c == "cpu") {
        return Arc::new(OpenH264);
    }
    Arc::new(HardwareFirst::new(Arc::new(OpenH264)))
}

/// `THUMINAL_SCREEN_CAPTURE=wgc` · `dxgi` · `gdi` 이면 그 길로만 잡는다 (진단용)
pub fn screen() -> Arc<dyn ScreenSource> {
    Arc::new(Screens::only(std::env::var("THUMINAL_SCREEN_CAPTURE").ok().and_then(|w| Way::parse(&w))))
}

pub fn input() -> InputFactory {
    Arc::new(|| Ok(Box::new(WindowsInput::new()?)))
}

pub fn audio() -> Option<Arc<dyn AudioSource>> {
    Some(Arc::new(Loopback))
}

/// 화면 · 입력은 따로 허락받지 않고, 다른 컴퓨터의 연결을 방화벽이 받아 줘야 한다
pub fn permissions(ask: Option<ScreenGrant>) -> ScreenAccess {
    if ask == Some(ScreenGrant::Inbound) {
        let asked = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| rt.block_on(thuminal_screen_service::ask_inbound()));
        if let Err(e) = asked {
            eprintln!("{e}");
        }
    }
    let inbound = thuminal_screen_windows::lets_tailscale_in().unwrap_or_else(|e| {
        eprintln!("{e}");
        None
    });
    ScreenAccess { inbound, ..Default::default() }
}

pub fn clipboard() -> Arc<dyn ClipboardBackend> {
    Arc::new(Clipboard::default())
}
