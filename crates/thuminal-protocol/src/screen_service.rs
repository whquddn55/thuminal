//! 잠금 화면까지 제어하게 하는 Windows 서비스(`thuminal-screen service run`, SYSTEM)와 주고받는 말.
//!
//! 이름 있는 파이프 [`PIPE`] 위에서 JSON 한 줄씩 오간다. 붙는 쪽이 [`Ask`] 하나를 보내면 서비스가 [`Answer`] 로 답한다.
//! `Launch` 는 답한 뒤에도 연결을 둔다. 도우미의 수명이 이 연결이라, 데몬이 꺼지면 도우미도 내려간다.
//!
//! 서비스는 여기 적힌 것을 믿지 않는다. 누가 부르는지는 연결의 토큰으로, 무엇을 띄울지는 스스로 정한다.

use serde::{Deserialize, Serialize};

/// 서비스 이름 (`services.msc`)
pub const NAME: &str = "thuminal-screen";
/// `ProtectedPrefix\Administrators` 밑의 파이프는 관리자만 만들 수 있어, 다른 프로그램이 이름을 먼저 차지하지 못한다
pub const PIPE: &str = r"\\.\pipe\ProtectedPrefix\Administrators\thuminal-screen";
/// 깔린 서비스가 이것과 다르면 쓰지 않고, 설정 화면이 업데이트하라고 알린다. 앱을 업데이트해도 깔린 실행 파일은 옛것으로 남기 때문이다.
/// 이 파일의 말 · 보는 쪽과의 와이어(`thuminal_screen_core::wire::VERSION`)를 바꾸거나 서비스 · 도우미의 보안 문제를 고치면 올린다
pub const VERSION: u32 = 1;
/// 한 줄의 한도 (바이트)
pub const LONGEST: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// 떠 있는지, 어느 버전인지
    Hello,
    /// 부른 프로그램의 세션에 SYSTEM 도우미를 띄운다. 그 세션이 지금 이 컴퓨터 앞의 세션이어야 한다
    Launch { version: u32 },
    /// Ctrl+Alt+Del. SYSTEM 도우미만 부를 수 있다
    Attention,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Answer {
    Hello { version: u32 },
    Started,
    /// 도우미가 꺼졌다
    Ended,
    Done,
    /// 까닭은 로그에 적는다
    Refused { message: String },
}
