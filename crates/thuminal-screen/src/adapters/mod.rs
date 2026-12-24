//! 이 OS 의 화면 · 입력 · 소리 · 코덱 · 클립보드 어댑터를 고른다. OS 마다 파일 하나다.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use thuminal_screen_core::files::Place;
use thuminal_screen_core::sound::AudioOutput;

#[cfg(target_os = "linux")]
pub use os::check_encoder;
pub use os::{audio, clipboard, codecs, input, screen};

static HOME: OnceLock<PathBuf> = OnceLock::new();

/// 어댑터가 적어 둘 것이 있으면 쓰는 데이터 폴더. 어댑터를 만들기 전에 한 번 정한다
pub fn set_home(home: PathBuf) {
    let _ = HOME.set(home);
}

#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "Wayland 허용 표만 쓴다"))]
fn home() -> PathBuf {
    HOME.get().cloned().unwrap_or_else(|| thuminal_protocol::paths::Paths::default_home().home)
}

/// 끌어 놓은 파일을 받을 폴더
pub fn folder(place: Place) -> Option<PathBuf> {
    match place {
        Place::Downloads => dirs::download_dir().or_else(|| dirs::home_dir().map(|h| h.join("Downloads"))),
        Place::Desktop => dirs::desktop_dir().or_else(|| dirs::home_dir().map(|h| h.join("Desktop")).filter(|d| d.is_dir())),
    }
}

/// 보는 쪽에서 상대의 소리를 낼 장치
pub fn speakers() -> Arc<dyn AudioOutput> {
    #[cfg(target_os = "linux")]
    return Arc::new(thuminal_audio_pulse::Pulse::new());
    #[cfg(not(target_os = "linux"))]
    return Arc::new(thuminal_audio_cpal::Speakers);
}

/// Ctrl+Alt+Del 을 보낼 수 있다. Windows 는 관리자 권한 서비스가 있어야 해서 아직 아니다
pub const SECURE_ATTENTION: bool = cfg!(target_os = "linux");
