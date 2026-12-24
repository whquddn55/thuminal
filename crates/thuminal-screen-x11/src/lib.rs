//! X11 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! 한 컴퓨터에 X 서버가 여럿일 수 있다 (모니터의 `:0` 과 가상 화면 `:99` 처럼). 볼 수 있는 서버의 모니터를 모두 낸다.
#![cfg(target_os = "linux")]

mod awake;
mod capture;
mod display;
mod fit;
mod input;

pub use display::{Display, Keys, X11};
pub use input::X11Input;
