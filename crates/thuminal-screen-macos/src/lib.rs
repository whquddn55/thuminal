//! macOS 화면 잡기 · 입력 · 소리 · 하드웨어 코덱 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! - 화면 · 소리: ScreenCaptureKit ([`Screens`], [`Sounds`]). 그림은 CVPixelBuffer 그대로 넘겨 인코더가 내려받지 않는다
//! - 입력: CGEvent ([`MacInput`]). 한/영은 [`source`] 가 이 맥의 설정을 읽어 바꾼다
//! - 코덱: VideoToolbox ([`VideoToolbox`]). 안 되면 실행 파일이 고른 소프트웨어 코덱으로 넘긴다
//! - 보는 창: 이 맥의 시스템 단축키를 끄고([`hotkeys`]) 한/영 전환 설정을 읽는다([`source`])
//! - 권한: 화면 기록과 손쉬운 사용 ([`access`]). 도우미 앱(`thuminal-screen.app`)에 붙는다
//!
//! AppKit · 입력 소스 API 는 주 스레드에서만 부를 수 있다. 도우미는 주 스레드에 앱 루프를 두고([`app::run`]) 필요할 때 거기로 보낸다.
//!
//! 필요한 macOS: 화면은 12.3 (ScreenCaptureKit), 소리는 13. 그보다 낮으면 그 기능만 안 된다고 알린다.
#![cfg(target_os = "macos")]

pub mod access;
pub mod app;
mod audio;
mod awake;
mod capture;
mod cf;
mod codec;
mod display;
pub mod hotkeys;
mod input;
mod keys;
mod menu;
mod pointer;
pub mod source;
mod stream;
mod surface;
mod virtuals;

pub use audio::Sounds;
pub use codec::VideoToolbox;
pub use display::Screens;
pub use input::MacInput;
