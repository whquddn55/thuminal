//! 이 OS 의 화면 · 입력 · 소리 · 코덱 · 클립보드 어댑터를 고른다. OS 마다 파일 하나다.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

use std::sync::Arc;

use thuminal_screen_core::sound::AudioOutput;

pub use os::{audio, clipboard, codecs, input, screen};

/// 보는 쪽에서 상대의 소리를 낼 장치
pub fn speakers() -> Arc<dyn AudioOutput> {
    #[cfg(target_os = "linux")]
    return Arc::new(thuminal_audio_pulse::Pulse::new());
    #[cfg(not(target_os = "linux"))]
    return Arc::new(thuminal_audio_cpal::Speakers);
}

/// Ctrl+Alt+Del 을 보낼 수 있다. Windows 는 관리자 권한 서비스가 있어야 해서 아직 아니다
pub const SECURE_ATTENTION: bool = cfg!(target_os = "linux");
