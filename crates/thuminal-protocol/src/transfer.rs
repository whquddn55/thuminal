//! 컴퓨터 · 폰끼리 파일 보내기 (부 버전 37).
//!
//! 보내는 것 전체(파일들을 [`TransferEntry`] 차례로 이은 것)를 바이트 줄 하나로 보고, 그 자리(바이트)로 이어받는다.
//! 데몬끼리는 받는 쪽이 `/api/transfer/<id>/data` 에서 당겨 가고, 데몬이 없는 폰은 같은 주소에 올린다.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// 상대가 켜지거나 받기 시작하기를 기다린다
    Waiting,
    Moving,
    Done,
    Failed,
    Canceled,
}

impl TransferState {
    pub fn ended(self) -> bool {
        !matches!(self, Self::Waiting | Self::Moving)
    }
}

/// 한 번에 보낸 것 하나. 보낸 쪽과 받는 쪽이 같은 `id` 로 하나씩 든다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub id: String,
    /// 이 컴퓨터가 보내는 것이다
    pub outgoing: bool,
    /// 상대의 Tailscale 기기 id 와 이름
    pub peer: String,
    pub peer_name: String,
    /// 맨 위 이름들 (앞의 몇 개만). 다 받은 쪽은 실제로 생긴 이름이다
    pub names: Vec<String>,
    /// 맨 위 것의 수
    pub tops: u32,
    /// 파일 수 (폴더 안의 것까지)
    pub files: u32,
    pub size: u64,
    pub done: u64,
    pub state: TransferState,
    /// 실패했거나 기다리는 까닭
    #[serde(default)]
    pub error: Option<String>,
    /// 받는 컴퓨터의 폴더. 보내는 쪽이 고르지 않았으면 받는 쪽만 안다
    #[serde(default)]
    pub folder: Option<String>,
    pub at: u64,
    #[serde(default)]
    pub ended_at: u64,
}

/// 보낼 수 있는 기기
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPeer {
    pub node: String,
    pub name: String,
    pub os: String,
    #[serde(default)]
    pub phone: bool,
    /// 지금 바로 받을 수 있다. 아니어도 보내 두면 켜졌을 때 간다
    pub online: bool,
    /// thuminal 이 옛 버전이라 아직 받지 못한다
    #[serde(default)]
    pub outdated: bool,
}

/// 보내는 것 안의 파일이나 폴더 하나. 폴더가 그 안의 것보다 먼저 온다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferEntry {
    /// 맨 위부터의 이름들
    pub path: Vec<String>,
    /// 폴더면 None
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub modified_ms: Option<u64>,
    #[serde(default)]
    pub executable: bool,
}

/// 폴더 하나의 내용 (`BrowseFolder`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderView {
    pub path: String,
    #[serde(default)]
    pub parent: Option<String>,
    /// 바로 가는 곳: 홈 · 다운로드 · 바탕 화면 · 문서, Windows 는 드라이브도
    pub places: Vec<FolderPlace>,
    /// 폴더 먼저, 이름 차례
    pub entries: Vec<FolderEntry>,
    /// 너무 많아 앞부분만 줬다
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderPlace {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub dir: bool,
    pub size: u64,
    /// 고친 때 (유닉스 시간 ms, 모르면 0)
    pub modified: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferAction {
    Cancel,
    /// 실패했거나 취소한 것을 다시 보낸다 (받는 쪽이 부르면 보낸 쪽에 부탁한다). 받은 데까지는 이어 간다
    Retry,
    /// 끝난 것을 목록에서 지운다. 받은 파일은 그대로 둔다
    Remove,
}
