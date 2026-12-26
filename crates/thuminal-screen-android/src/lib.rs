//! 안드로이드 앱의 원격 제어. 화면과 손짓은 자바(`ScreenActivity`)가, 연결과 영상은 여기가 맡는다.
//!
//! 자바와는 글(JSON) 두 갈래로만 말한다: 자바 → [`session::Say`], 여기 → [`session::Tell`]. 자바가 스레드 하나로 소식을 기다려 읽으므로
//! Rust 스레드가 자바를 부르는 일이 없다. OS 에 매이지 않는 것은 모두 [`session`] 에 있어 PC 에서 시험한다.

pub mod session;

#[cfg(target_os = "android")]
mod decoder;
#[cfg(target_os = "android")]
mod java;
