//! 컴퓨터끼리 클립보드 공유 (부 버전 29).
//!
//! 말하는 쪽이 셋이다.
//! - 화면 · CLI 와 데몬: 기록([`Clip`])과 상태([`ClipboardStatus`])
//! - 클립보드 도우미(`thuminal-screen clipboard`)와 데몬: 복사한 것([`ClipCapture`])과 넣을 것([`ClipPut`])
//! - 데몬끼리: 서로 없는 변화([`ClipEntry`])를 주고받는다. 내용(그림 · 파일)은 `/api/clip/<해시>` 로 받는다

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 데몬이 다른 데몬에 기록을 맞추러 붙을 때, 그리고 도우미가 붙을 때 쓰는 클라이언트 이름.
/// 이 이름의 연결에는 클립보드 이벤트만 보낸다 (세션 출력 소식까지 컴퓨터마다 흘려보내지 않게)
pub const CLIPBOARD_PEER: &str = "clipboard-peer";
pub const CLIPBOARD_HELPER: &str = "clipboard-helper";
/// 이 컴퓨터에서는 클립보드를 읽고 쓸 수 없다는 도우미의 종료 코드. 데몬은 다시 띄우지 않는다
pub const CLIPBOARD_UNSUPPORTED: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Text,
    Image,
    Files,
}

// ---- 화면 · CLI ----

/// 기록 한 줄
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    /// 이 데몬 안에서 쓰는 번호 (다른 컴퓨터 데몬에서는 다르다)
    pub id: u64,
    pub kind: ClipKind,
    /// 글이면 앞부분, 파일이면 맨 위 이름들(줄마다 하나), 그림이면 빈 글
    pub text: String,
    /// `text` 가 전부가 아니다
    #[serde(default)]
    pub truncated: bool,
    /// 내용 전체 크기 (바이트)
    pub size: u64,
    /// 파일 수 (폴더 안의 것까지)
    #[serde(default)]
    pub files: u32,
    /// 복사한 컴퓨터
    pub device: String,
    pub device_name: String,
    /// 이 컴퓨터에서 복사했다
    #[serde(default)]
    pub mine: bool,
    /// 복사한 때 (이 데몬 시계의 ms)
    pub at: u64,
    #[serde(default)]
    pub pinned: bool,
    pub state: ClipState,
    /// 받는 중이면 받은 바이트
    #[serde(default)]
    pub received: u64,
    /// 받지 못한 까닭
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipState {
    /// 내용이 이 컴퓨터에 있다
    Here,
    /// 받는 중이거나 받을 차례다
    Receiving,
    /// 커서 저절로 받지 않았다. `FetchClip` 으로 받는다
    Remote,
}

/// 클립보드 공유 상태와 설정 (`GetClipboard`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardStatus {
    /// 이 컴퓨터의 클립보드를 읽고 쓸 수 있다 (도우미가 있고 이 OS 를 안다). 아니어도 기록은 맞추고 본다
    pub available: bool,
    /// 이 컴퓨터가 공유하는지. 정한 적이 없으면 None (화면이 한 번 묻는다)
    #[serde(default)]
    pub on: Option<bool>,
    #[serde(default)]
    pub paused: bool,
    /// 잠시 멈춤이 끝나는 때 (ms). 정하지 않고 멈췄으면 None
    #[serde(default)]
    pub paused_until: Option<u64>,
    pub devices: Vec<ClipDeviceStatus>,
    /// 이 컴퓨터가 기록에 쓰는 용량과 한도 (바이트)
    pub used: u64,
    pub limit: u64,
    /// 사용자가 고른 한도. 디스크 여유가 적으면 `limit` 은 이보다 작다
    pub limit_set: u64,
    /// 고정하지 않은 기록을 두는 날 수
    pub days: u32,
    pub count: u64,
    /// 마지막 복사를 공유하지 못한 까닭 (너무 크다 등)
    #[serde(default)]
    pub notice: Option<String>,
    /// 다른 컴퓨터와 맞추지 못하는 까닭 (원격 접속이 꺼져 있다 등)
    #[serde(default)]
    pub offline: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipDeviceStatus {
    /// 클립보드 기기 id. 아직 만난 적이 없는 컴퓨터(옛 버전 등)는 빈 글
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub os: String,
    /// 이 컴퓨터다
    #[serde(default)]
    pub me: bool,
    #[serde(default)]
    pub on: Option<bool>,
    pub link: ClipLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipLink {
    /// 이 컴퓨터이거나, 지금 기록을 맞추고 있다
    Connected,
    /// 꺼져 있거나 답이 없다. 다시 켜지면 맞춘다
    Offline,
    /// thuminal 이 옛 버전이다
    Outdated,
}

// ---- 도우미와 데몬 ----

/// 다른 프로그램이 복사한 것 (도우미 → 데몬). 그림은 도우미가 데이터 폴더 `clipboard/in/` 에 쓴 PNG 파일의 경로다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ClipCapture {
    Text {
        text: String,
        #[serde(default)]
        html: Option<String>,
    },
    Image { path: String },
    Files { paths: Vec<String> },
    /// 너무 커서 보내지 않았다. 화면에 알리기만 한다
    TooBig,
}

/// 이 컴퓨터 클립보드에 넣을 것 (데몬 → 도우미). 모두 비었으면 우리가 넣은 것을 치운다.
/// `*_path` 는 데이터 폴더 안 파일이다 (이벤트 하나에 큰 내용을 싣지 않는다)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipPut {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub text_path: Option<String>,
    #[serde(default)]
    pub html_path: Option<String>,
    #[serde(default)]
    pub png_path: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

// ---- 데몬끼리 ----

/// 기록의 변화 하나. `(origin, seq)` 로 가리키고, 어느 데몬이든 자기가 가진 것을 넘겨준다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipEntry {
    /// 만든 컴퓨터의 클립보드 기기 id
    pub origin: String,
    /// 그 컴퓨터가 1 부터 센 순번
    pub seq: u64,
    /// 램포트 시계: 만든 컴퓨터가 그때까지 본 것보다 하나 크다. 고정 · 켜기처럼 마지막 것이 이기는 값을 가른다
    pub clock: u64,
    /// 만든 지 몇 ms 지났는지. 시각 대신 이것을 보내 컴퓨터마다 시계가 달라도 차례가 뒤집히지 않는다
    pub age: u64,
    pub change: ClipChange,
}

/// 기록 하나를 가리키는 이름 (만든 컴퓨터, 순번)
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClipRef {
    pub origin: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "op")]
pub enum ClipChange {
    Copy {
        content: ClipContent,
        /// 고정했는지와 그 시계 (고정 변화가 정리된 뒤에 온 컴퓨터도 알게 함께 싣는다)
        #[serde(default)]
        pin: Option<(bool, u64)>,
    },
    Delete { target: ClipRef },
    Pin { target: ClipRef, pinned: bool },
}

/// 복사한 내용. 큰 것은 해시만 있고 내용은 따로 받는다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipContent {
    pub kind: ClipKind,
    /// 같은 내용인지 견주는 값. 글은 글자로, 그림은 화소로 만들어 형식이나 인코딩이 달라져도 같다
    pub print: String,
    /// 글이면 전부 (`text_part` 가 있으면 앞부분), 파일이면 맨 위 이름들
    #[serde(default)]
    pub text: String,
    /// `text` 에 다 싣지 못한 긴 글
    #[serde(default)]
    pub text_part: Option<ClipBlob>,
    #[serde(default)]
    pub html: Option<ClipBlob>,
    #[serde(default)]
    pub png: Option<ClipBlob>,
    #[serde(default)]
    pub files: Vec<ClipFile>,
    /// 폰이 준 것이면 그 폰의 이름 (폰에는 데몬이 없어 받은 컴퓨터가 만든 것으로 남는다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// `/api/clip/<hash>` 로 받는 내용
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipBlob {
    /// SHA-256 (소문자 16진수 64자)
    pub hash: String,
    pub size: u64,
}

/// 복사한 파일이나 폴더 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipFile {
    /// 맨 위 이름부터의 상대 경로. OS 와 상관없이 `/` 로 나눈다
    pub path: String,
    /// 폴더면 None
    #[serde(default)]
    pub blob: Option<ClipBlob>,
    /// 커서 해시를 내지 않은 파일. `hash` 는 만든 컴퓨터가 지은 이름이라 받은 뒤 크기만 맞춰 본다
    #[serde(default)]
    pub unhashed: bool,
    /// 실행 파일이다 (유닉스)
    #[serde(default)]
    pub executable: bool,
}

/// 컴퓨터 하나의 이름과 공유 여부. 마지막에 바꾼 것(`clock`, 같으면 `by`)이 이긴다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub on: Option<bool>,
    pub clock: u64,
    /// 바꾼 컴퓨터
    pub by: String,
}

/// 맞추기 요청(`SyncClips`)의 답
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipSync {
    /// 답한 컴퓨터의 클립보드 기기 id
    pub me: String,
    pub devices: Vec<ClipDevice>,
    /// 물은 쪽에 없는 변화들. 기기마다 순번 차례다
    pub entries: Vec<ClipEntry>,
    /// 기기마다 몇 번까지 보았는지. `more` 가 거짓이면 물은 쪽도 여기까지 본 것이 된다 (사이에 빠진 순번은 지워진 것이다)
    pub have: BTreeMap<String, u64>,
    /// 한 번에 싣지 못해 더 있다
    #[serde(default)]
    pub more: bool,
}
