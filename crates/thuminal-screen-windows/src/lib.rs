//! Windows 화면 잡기 · 입력 · 소리 · 하드웨어 코덱 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! 자리와 크기는 모두 실제 픽셀이다. 부르는 프로세스의 배율 설정과 상관없이 이 크레이트가 스레드마다 맞춘다 ([`system::physical`]).
//! 로그인한 사용자의 권한으로 돌면 잠금 화면 · 관리자 승인 창(보안 데스크톱)은 볼 수도 누를 수도 없어 까닭을 알린다. SYSTEM 으로 돌면
//! (`thuminal-screen-service` 가 띄운다) 데스크톱이 바뀔 때마다 따라간다 ([`system::follow_desktop`]).
#![cfg(windows)]

mod awake;
mod capture;
mod codec;
mod cursor;
mod display;
mod firewall;
mod gpu;
mod input;
mod keygrab;
mod sound;
mod system;

pub use capture::Way;
pub use codec::HardwareFirst;
pub use display::Screens;
pub use firewall::lets_tailscale_in;
pub use input::WindowsInput;
pub use keygrab::KeyGrab;
pub use sound::Loopback;
