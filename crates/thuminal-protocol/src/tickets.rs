//! 저장소마다 하나씩 있는 티켓 보드.
//!
//! 데이터는 데몬이 `tickets.sqlite` 에 들고, 앱과 CLI 는 `TicketOp` 하나로 읽고 쓴다.
//! 상태·종류·중요도는 화면과 저장소가 같은 한국어 문자열을 쓴다.

use serde::{Deserialize, Serialize};

pub const TICKET_STATUSES: [&str; 3] = ["할 일", "진행 중", "완료"];
pub const TICKET_KINDS: [&str; 3] = ["작업", "결함", "스토리"];
pub const TICKET_PRIORITIES: [&str; 3] = ["높음", "보통", "낮음"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketProject {
    pub repo: String,
    pub repo_path: String,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketWorktree {
    pub path: String,
    pub repo: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub key: String,
    pub repo: String,
    pub project: String,
    pub number: u32,
    pub title: String,
    pub body: String,
    pub kind: String,
    pub status: String,
    pub priority: Option<String>,
    pub due: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub resolved_at: Option<String>,
    pub worktrees: Vec<TicketWorktree>,
    pub comment_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketComment {
    pub id: String,
    pub ticket: String,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketChangeItem {
    pub field: String,
    pub label: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketChange {
    pub id: i64,
    pub created_at: String,
    pub author: String,
    pub items: Vec<TicketChangeItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketBoard {
    /// 아직 티켓을 만든 적이 없으면 None
    pub project: Option<TicketProject>,
    pub tickets: Vec<Ticket>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketDetail {
    pub ticket: Ticket,
    pub comments: Vec<TicketComment>,
    pub changes: Vec<TicketChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TicketOp {
    Board {
        repo: String,
        repo_path: String,
    },
    Ticket {
        key: String,
    },
    Create {
        repo: String,
        repo_path: String,
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        priority: Option<String>,
        #[serde(default)]
        due: Option<String>,
    },
    /// 고칠 수 있는 값을 통째로 보낸다. `expect_updated_at` 이 지금 값과 다르면 `Conflict` 로 거절한다
    Update {
        key: String,
        title: String,
        #[serde(default)]
        body: String,
        kind: String,
        priority: Option<String>,
        due: Option<String>,
        #[serde(default)]
        expect_updated_at: Option<String>,
    },
    Move {
        key: String,
        status: String,
        #[serde(default)]
        expect_updated_at: Option<String>,
    },
    Comment {
        key: String,
        body: String,
    },
    LinkWorktree {
        key: String,
        path: String,
        repo: String,
    },
    UnlinkWorktree {
        key: String,
        path: String,
    },
    Delete {
        key: String,
    },
}
