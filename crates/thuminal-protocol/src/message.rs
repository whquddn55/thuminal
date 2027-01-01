//! JSON 메시지.
//!
//! 클라이언트는 [`ClientMessage::Request`] 를 보내고 같은 `id` 의
//! [`ServerMessage::Response`] 를 받는다. 데몬은 요청과 상관없이
//! [`ServerMessage::Event`] 를 보낼 수 있다.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::frame::FrameError;
use crate::layout::{LayoutOp, PaneId, TerminalColors, WorkspaceLayout};

/// 데몬 안에서 세션을 가리키는 번호. 데몬이 뜰 때마다 1 부터 센다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u64);

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 붙을 때 받을 화면 저장본 형식.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum SnapshotFormat {
    /// 데몬 엔진 고유 형식. 클라이언트가 같은 엔진을 쓸 때만 쓴다.
    Native = 0,
    /// 화면과 스크롤백을 다시 그리는 제어 코드. 어떤 엔진이든 먹는다.
    Vt = 1,
}

impl TryFrom<u8> for SnapshotFormat {
    type Error = FrameError;
    fn try_from(v: u8) -> Result<Self, FrameError> {
        match v {
            0 => Ok(Self::Native),
            1 => Ok(Self::Vt),
            other => Err(FrameError::UnknownSnapshotFormat(other)),
        }
    }
}

/// 화면 읽기 형식.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScreenFormat {
    /// 글자만
    #[default]
    Plain,
    /// 색과 모양을 담은 제어 코드
    Vt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum SessionState {
    Running,
    Exited { code: Option<i32> },
}

/// 세션 밑에서 찾은 에이전트 프로세스
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningAgent {
    pub session: SessionId,
    pub name: String,
}

/// 세션 정보. `labels` 는 데몬이 뜻을 모르는 꼬리표다.
/// 앱은 여기에 워크트리, 탭 같은 자기 정보를 넣어 두고 다시 붙을 때 찾는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    /// 셸이 OSC 0/2 로 정한 제목. 없으면 명령 이름.
    pub title: String,
    /// 셸이 OSC 7 로 알린 작업 폴더. 없으면 시작 폴더.
    pub cwd: String,
    pub command: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    pub pid: Option<u32>,
    pub state: SessionState,
    /// 유닉스 시간 ms
    pub created_at: u64,
    /// 마지막으로 출력이 온 때 (유닉스 시간 ms). `wait --idle` 이 쓴다.
    pub last_output_at: u64,
    /// 지금 붙어 있는 클라이언트 수
    pub attached: u32,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// 이 세션 안에서 도는 에이전트 (claude 등). 훅이 알려 준다
    #[serde(default)]
    pub agent: Option<AgentInfo>,
    /// 재부팅 등으로 데몬이 다시 뜰 때 되살린 세션이면, 이전 데몬에서의 번호
    #[serde(default)]
    pub restored_from: Option<SessionId>,
    /// 마지막으로 BEL(0x07)이 온 때 (유닉스 시간 ms, 없으면 0). 세션마다 1초에 한 번까지만 바뀐다
    #[serde(default)]
    pub bell_at: u64,
    /// claude 를 터미널 TUI 대신 `--print --output-format stream-json` 구조화 채팅으로 띄운 세션 (minor 24). 옛 데몬은 보내지 않는다
    #[serde(default)]
    pub structured: bool,
    /// 어느 화면에서든 마지막으로 본 때 (유닉스 시간 ms, 없으면 0). 폰에서 읽은 것이 데스크톱에 안 읽음으로 남지 않게 데몬이 든다 (minor 26)
    #[serde(default)]
    pub seen_at: u64,
    /// 마지막으로 일한 때의 바탕 값 (유닉스 시간 ms, 없으면 0). 읽을 때는 [`SessionInfo::last_worked`] 를 쓴다 (minor 26)
    #[serde(default)]
    pub worked_at: u64,
    /// 에이전트에게 마지막으로 시킨 말. 에이전트 상태의 `prompt` 는 이어 붙이면 비므로, 데몬을 다시 시작해도 무슨 일을 하던 대화인지 보이게 따로 든다.
    /// 새 대화를 시작하면 비운다 (minor 26)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt: Option<String>,
    /// 끝난 구조화 세션에서 이어 갈 수 있는 대화 번호 (기록 파일이 있을 때만). 끝나면 훅이 `agent` 를 비우므로 따로 든다. 옛 데몬은 보내지 않는다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_id: Option<String>,
}

impl SessionInfo {
    /// 마지막으로 일한 때: 에이전트에게 시켰거나 답이 끝난 때, 셸이면 명령을 친 때. 출력은 세지 않는다 (로그를 계속 내는 서버가 늘 맨 위에 온다).
    /// `updated_at` 은 데몬을 다시 시작해 대화를 이어 붙이기만 해도 바뀌므로 시킨 말이 있을 때만 본다
    pub fn last_worked(&self) -> u64 {
        let agent = self.agent.as_ref().map_or(0, |a| a.turn_ended_at.unwrap_or(0).max(if a.prompt.is_some() { a.updated_at } else { 0 }));
        self.worked_at.max(agent)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// 사용자 입력을 기다린다 (막 시작했거나 응답을 마쳤다)
    Idle,
    /// 일하는 중
    Working,
    /// 권한 확인 등 사용자를 부르고 있다
    NeedsAttention,
    /// 턴이 오류로 끝났다 (StopFailure). 다음 프롬프트까지 남는다
    Failed,
}

/// 에이전트가 백그라운드로 돌려 둔 작업의 종류
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundKind {
    /// 서브에이전트 · 워크플로. 끝나면 에이전트가 저절로 이어서 일하므로 턴이 끝났어도 아직 일하는 중이다
    Agent,
    /// 셸 명령 · Monitor. 개발 서버처럼 끝나지 않기도 하므로 턴이 끝났으면 답은 끝난 것이다
    Shell,
}

/// 에이전트가 백그라운드로 돌려 두고 아직 끝나지 않은 작업 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    pub kind: BackgroundKind,
    /// 무엇을 하는지 (설명, 없으면 명령). 대화 기록에서만 읽은 작업이면 턴이 끝날 때까지 모른다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    /// 에이전트 종류 (예: claude)
    pub kind: String,
    /// claude 프로파일 이름. 기본 claude 이면 None
    #[serde(default)]
    pub profile: Option<String>,
    /// 에이전트 자기 세션 id. 재부팅 뒤 `claude --resume <id>` 에 쓴다
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    pub state: AgentState,
    /// 상태가 마지막으로 바뀐 때 (유닉스 시간 ms)
    pub updated_at: u64,
    /// 마지막 사용자 프롬프트 (UserPromptSubmit 의 `prompt`, [`AGENT_TEXT_MAX`] 글자까지)
    #[serde(default)]
    pub prompt: Option<String>,
    /// 마지막 답 (Stop 의 `last_assistant_message`, 없으면 transcript 끝에서 읽은 것. [`AGENT_TEXT_MAX`] 글자까지)
    #[serde(default)]
    pub last_assistant_message: Option<String>,
    /// 지금 쓰는(또는 막 쓴) 도구 이름 (PreToolUse 등의 `tool_name`). 턴이 끝나면 비운다
    #[serde(default)]
    pub tool_name: Option<String>,
    /// 모델 (SessionStart 의 `model`)
    #[serde(default)]
    pub model: Option<String>,
    /// 일하던 턴이 Stop 으로 끝난 때 (유닉스 시간 ms). 새 프롬프트나 새 세션이면 비운다.
    /// 이것이 있고 state 가 idle 이면 "끝남", 없이 idle 이면 막 시작해 기다리는 중이다
    #[serde(default)]
    pub turn_ended_at: Option<u64>,
    /// 에이전트가 도는 폴더 (훅 JSON 의 `cwd`). 되살릴 때 이 폴더에서 `--resume` 한다
    #[serde(default)]
    pub cwd: Option<String>,
    /// 사용자가 Esc · ⌃C 로 턴을 멈췄다 (데몬이 추론한다. 훅은 멈춤을 알리지 않는다). 다음 프롬프트에서 지운다
    #[serde(default)]
    pub interrupted: bool,
    /// 이 대화 기록에서 사용자가 붙여 보낸 그림 수 (데몬이 기록을 읽어 센다. 기록이 바뀌면 0 부터).
    /// 입력창에 붙였지만 아직 보내지 않은 그림(`draft_images`)도 더한 수다
    #[serde(default)]
    pub image_count: u32,
    /// `image_count` 가운데 입력창에 붙였지만 아직 보내지 않은 그림 수
    #[serde(default)]
    pub draft_images: u32,
    /// 에이전트가 백그라운드로 돌려 두고 아직 끝나지 않은 작업 수 (`background` 의 개수). 옛 앱이 본다
    #[serde(default)]
    pub background_tasks: u32,
    /// 그 작업들 (셸 명령 · Monitor · 서브에이전트). 턴이 끝날 때 claude 가 주는 목록에 맞추고, 그 사이는 데몬이 기록을 읽어 센다 (minor 34)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background: Vec<BackgroundTask>,
    /// 사용자를 부르는 것이 본체가 아니라 서브에이전트이면 그 id. 이 서브에이전트가 다시 일하면 부름을 푼다 (minor 34)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asking_agent: Option<String>,
    /// 이 에이전트가 부른 도구 수 (PreToolUse 수). 새 세션(SessionStart, compact 말고)이면 0 부터
    #[serde(default)]
    pub tool_count: u32,
    /// 도구가 마지막으로 실패한 때 (PostToolUseFailure, 유닉스 시간 ms)
    #[serde(default)]
    pub tool_failed_at: Option<u64>,
    /// 모델 · 생각 강도 · 컨텍스트 · 사용량 (claude 상태 줄 명령이 알린다. thuminal 실행기로 띄운 claude 만)
    #[serde(default)]
    pub usage: Option<AgentUsage>,
    /// 대화를 요약(compact)하는 중이면 시작한 때 (PreCompact, 유닉스 시간 ms). claude 는 요약이 끝날 때까지 기록에 아무것도 쓰지 않는다.
    /// PostCompact 나 다른 훅이 오면 비운다
    #[serde(default)]
    pub compacting_since: Option<u64>,
    /// 지금 권한 모드 (`default` · `acceptEdits` · `plan` · `auto` · `bypassPermissions`). 구조화 세션이 init · 제어 응답으로 받는다 (minor 24)
    #[serde(default)]
    pub permission_mode: Option<String>,
}

impl AgentInfo {
    /// 턴은 끝났지만 백그라운드 서브에이전트가 일하는 중이다. 끝나면 에이전트가 저절로 이어서 일하므로 아직 마친 것이 아니다
    pub fn waits_for_agents(&self) -> bool {
        self.state == AgentState::Idle && self.background.iter().any(|t| t.kind == BackgroundKind::Agent)
    }
}

/// claude 가 상태 줄 명령(statusLine)에 넘겨 주는 값에서 뽑은 것 (`ReportAgentUsage`). 대화 보기 아래 상태 줄이 쓴다.
/// claude 가 답을 받을 때마다, 모델 · 권한 모드를 바꿀 때마다 다시 알려 온다. 모르는 값은 None
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentUsage {
    #[serde(default)]
    pub model_id: Option<String>,
    /// `Fable 5.2`
    #[serde(default)]
    pub model_name: Option<String>,
    /// 생각 강도 (`low` · `medium` · `high` …)
    #[serde(default)]
    pub effort: Option<String>,
    /// 마지막 요청이 쓴 컨텍스트 토큰 수 (입력 + 캐시)
    #[serde(default)]
    pub context_tokens: Option<u64>,
    /// 컨텍스트 창 크기
    #[serde(default)]
    pub context_size: Option<u64>,
    /// 컨텍스트를 쓴 비율 (%)
    #[serde(default)]
    pub context_pct: Option<u32>,
    /// 5시간 한도를 쓴 비율 (%)과 다시 차는 때 (유닉스 시간 초)
    #[serde(default)]
    pub five_hour_pct: Option<u32>,
    #[serde(default)]
    pub five_hour_resets: Option<u64>,
    /// 7일 한도
    #[serde(default)]
    pub seven_day_pct: Option<u32>,
    #[serde(default)]
    pub seven_day_resets: Option<u64>,
    /// 사용 금액 한도 (Enterprise 등 게이트웨이가 정한 한도, `rate_limits.spend_limit`). 쓴 비율 (%, 넘기면 100 초과)과 다시 차는 때
    #[serde(default)]
    pub spend_pct: Option<u32>,
    #[serde(default)]
    pub spend_resets: Option<u64>,
    /// 이번 기간에 쓴 금액과 한도 (USD 센트)
    #[serde(default)]
    pub spend_used_cents: Option<u64>,
    #[serde(default)]
    pub spend_limit_cents: Option<u64>,
    /// 한도 기간 (`daily` · `weekly` · `monthly`)
    #[serde(default)]
    pub spend_period: Option<String>,
    /// 로그인한 계정 (이메일)
    #[serde(default)]
    pub account: Option<String>,
}

/// 에이전트 대화 기록에서 사용자가 붙여 보낸 그림 하나 (`AgentImages`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentImage {
    /// 기록 안 자리 (`<줄 바이트 위치>:<줄 안 차례>`). 그림을 받을 때 쓴다
    pub id: String,
    /// 대화에 `[Image #N]` 으로 남은 번호
    pub n: u32,
    /// `image/png`, `image/jpeg` …
    pub media_type: String,
    /// 원본 크기 (px). 머리를 읽지 못하면 0
    pub width: u32,
    pub height: u32,
    /// 원본 바이트 수
    pub bytes: u64,
    /// 보낸 때 (유닉스 시간 ms, 모르면 0). 보내기 전 그림이면 붙인 때
    pub at: u64,
    /// 입력창에 붙였지만 아직 보내지 않은 그림
    #[serde(default)]
    pub pending: bool,
}

/// 에이전트 대화 기록 한 조각 (`AgentChat`). 대화 보기가 이것만으로 그린다. 기록(jsonl) 줄 모양은 데몬만 안다.
/// `id` 는 기록 줄의 uuid(+ 줄 안 차례)이고, 도구 호출과 그 결과는 도구 호출 id 로 짝짓는다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum ChatItem {
    /// 사용자가 보낸 글. `images` 는 같이 붙인 그림 id (`AgentImage` 요청에 쓴다)
    User {
        id: String,
        at: u64,
        text: String,
        #[serde(default)]
        images: Vec<String>,
        /// 기록에서 이 글의 앞 줄 (`parentUuid`). 같은 앞 줄을 가진 사용자 글이 뒤에 또 나오면 앞의 것부터는 버려진 갈래다
        /// (멈춰서 입력창으로 되돌린 글, 되감기). 화면이 그 갈래를 감춘다. 옛 데몬은 보내지 않는다
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
    },
    /// 에이전트의 답 (마크다운)
    Assistant {
        id: String,
        at: u64,
        text: String,
        /// 이 줄을 만든 응답의 출력 토큰 수 (`usage.output_tokens`). 한 줄의 첫 조각에만 값이 있다 (옛 데몬은 보내지 않는다)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_tokens: Option<u64>,
    },
    Thinking {
        id: String,
        at: u64,
        text: String,
        /// 이 줄을 만든 응답의 출력 토큰 수. Assistant 와 같은 규칙
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_tokens: Option<u64>,
    },
    /// 도구 호출. `id` 는 도구 호출 id, `input` 의 긴 글은 잘려 있다
    ToolUse {
        id: String,
        at: u64,
        name: String,
        input: serde_json::Value,
        /// 이 줄을 만든 응답의 출력 토큰 수. Assistant 와 같은 규칙
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_tokens: Option<u64>,
    },
    /// 도구 결과. `id` 는 짝인 도구 호출 id
    ToolResult {
        id: String,
        at: u64,
        text: String,
        #[serde(default)]
        is_error: bool,
        /// 글이 길어 잘랐다
        #[serde(default)]
        truncated: bool,
        /// 결과에 든 그림 id (Read 로 그림 파일을 읽었을 때 등. `AgentImage` 요청에 쓴다). 옛 데몬은 `[그림]` 글자만 보낸다
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
    },
    /// 대화 밖 알림. `kind`: `command`(슬래시 명령), `command_output`, `shell_output`(셸 모드 `!` 의 출력), `compact`, `interrupted`, `error`, `info`, `turn`(턴에 걸린 ms), `teammate`(팀원이 보낸 글: 첫 줄 이름, 나머지 내용)
    Notice { id: String, at: u64, kind: String, text: String },
}

/// claude 가 고를 수 있는 모델 하나 (`ClaudeModels`). claude 의 `/model` 창에 뜨는 줄과 같다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeModel {
    /// `/model` 에 붙일 값 (`default`, `opus`, `claude-opus-4-8` …)
    pub value: String,
    /// 화면 이름 (`Opus 5.5`)
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// 이 값이 가리키는 모델 id (`claude-opus-5-5`)
    #[serde(default)]
    pub resolved: String,
    /// 고를 수 있는 생각 강도 (없으면 강도를 바꿀 수 없는 모델)
    #[serde(default)]
    pub efforts: Vec<String>,
}

/// 대화 보기 입력창에 쓰다 만 글 (세션마다 하나, `ChatDraft`). 데몬이 들고 있어 다른 기기 · 앱에서 같은 세션을 열면 이어 쓴다.
/// 원본 터미널(claude 입력창)과는 따로다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChatDraft {
    #[serde(default)]
    pub text: String,
    /// 붙인 그림 (데몬 쪽 임시 파일 경로와 `[Image #N]` 번호). 다른 기기는 `AgentImage { id: "paste:<경로>" }` 로 그림을 받는다
    #[serde(default)]
    pub images: Vec<ChatDraftImage>,
    /// 마지막으로 고친 때 (ms, 고친 기기 시계). 더 옛 글이 늦게 오면 받지 않는다
    #[serde(default)]
    pub updated_at: u64,
    /// 고친 화면 (화면이 제 고침을 알림으로 다시 받았을 때 거른다)
    #[serde(default)]
    pub origin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatDraftImage {
    pub path: String,
    #[serde(default)]
    pub n: Option<u32>,
}

/// claude 의 `/` 목록에 뜨는 스킬 · 사용자 명령 하나 (`ClaudeCommands`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeCommand {
    /// `/` 뒤에 칠 이름 (`docx`, `thuthi:setup`)
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// 뒤에 붙일 값의 모양 (`[topic] [slide-count]`). 없으면 빈 글
    #[serde(default)]
    pub argument_hint: String,
    /// 무엇인지: `skill`(`SKILL.md`) · `command`(명령 md). 정의 파일을 찾지 못했으면 빈 글 (아래 셋도 minor 13 의 뒤 빌드부터)
    #[serde(default)]
    pub kind: String,
    /// 어느 범위에 정의됐는지: `managed`(조직이 관리하는 폴더) · `user`(`~/.claude`) · `project`(폴더의 `.claude`) ·
    /// `account`(claude.ai 계정에서 내려받은 스킬). 플러그인 것은 플러그인을 설치한 범위다: `user` · `project` ·
    /// `local`(그 폴더에서 나만 쓰게 깐 것. 스킬 자체에는 없는 범위다) · `app`(thuminal 이 얹는 플러그인). 모르면 빈 글
    #[serde(default)]
    pub source: String,
    /// 플러그인 이름 (플러그인이 준 것일 때)
    #[serde(default)]
    pub plugin: String,
    /// 정의 파일 경로. 찾지 못했으면 빈 글
    #[serde(default)]
    pub path: String,
}

/// 이어 갈 수 있는 지난 claude 대화 하나 (`AgentSessions`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSession {
    /// claude 세션 id (`/resume` 에 붙일 값)
    pub id: String,
    /// claude 가 붙인 제목. 없으면 사용자 글의 앞머리
    pub title: String,
    /// 기록을 마지막으로 쓴 때 (ms)
    pub modified: u64,
}

/// 대화 기록에서 읽은 에이전트 상태 (대화 보기 아래 상태 줄). 이번에 읽은 줄에 없던 것은 None 이고, 화면은 앞서 받은 값을 그대로 둔다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChatStatus {
    /// 마지막 답의 모델 id (`claude-sonnet-5-5`)나 `/model` 이 알린 이름 (`Sonnet 5.5`)
    #[serde(default)]
    pub model: Option<String>,
    /// 생각 강도 (`low` · `medium` · `high` …)
    #[serde(default)]
    pub effort: Option<String>,
    /// 마지막 요청이 쓴 컨텍스트 토큰 수 (입력 + 캐시)
    #[serde(default)]
    pub context_tokens: Option<u64>,
    /// 컨텍스트 창 크기 (`/context` 출력에서 읽는다. 한 번도 치지 않았으면 모른다)
    #[serde(default)]
    pub context_window: Option<u64>,
}

/// `AgentChat` 응답
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AgentChat {
    /// 읽은 기록 파일. 에이전트나 기록이 없으면 빈 글
    pub transcript: String,
    /// 여기까지 읽었다. 다음 요청에 그대로 돌려준다
    pub offset: u64,
    /// 이어 읽지 못해 처음부터 다시 읽었다 (첫 요청, 기록이 바뀜). 화면은 가진 것을 버리고 `items` 로 바꾼다
    pub reset: bool,
    /// 처음부터 읽었는데 `tail` 보다 많아 앞쪽을 뺐다
    pub more: bool,
    pub items: Vec<ChatItem>,
    /// 이 지점까지 읽은 내용의 지문 (minor 20). 다음 요청에 그대로 돌려주면 기록이 바뀌었는지 확인한다. 옛 데몬은 보내지 않는다
    #[serde(default)]
    pub stamp: String,
    /// 읽은 줄에서 알아낸 모델 · 생각 강도 · 컨텍스트 (minor 12 의 뒤 빌드부터)
    #[serde(default)]
    pub status: ChatStatus,
    /// 구조화 세션 대화 패치 번호 (minor 24). `agent_chat_patch` 이벤트의 `seq` 와 맞춘다. 옛 데몬은 0
    #[serde(default)]
    pub seq: u64,
    /// 구조화 세션 대화인지 (`items` 가 데몬 메모리에서 온 실시간 조각이다) (minor 24)
    #[serde(default)]
    pub structured: bool,
    /// 아직 답을 기다리는 claude 제어 요청 (권한 · 질문 · 다이얼로그). 구조화 세션만 든다 (minor 24)
    #[serde(default)]
    pub pending: Vec<PendingRequest>,
}

/// 구조화 세션이 답을 기다리는 claude 제어 요청 하나 (`can_use_tool` · `request_user_dialog`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PendingRequest {
    /// claude `control_request.request_id`. 답할 때 `chat_answer.request_id` 에 준다
    pub id: String,
    /// `can_use_tool` · `request_user_dialog` …
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_use_id: Option<String>,
    #[serde(default)]
    pub input: serde_json::Value,
    #[serde(default)]
    pub description: Option<String>,
    /// 사용자가 직접 답해야 하는 도구(AskUserQuestion · ExitPlanMode)
    #[serde(default)]
    pub requires_user_interaction: bool,
}

/// 구조화 세션 대화의 한 조각이 바뀌었다 (`agent_chat_patch`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChatPatch {
    /// 같은 종류 · id 의 조각을 바꿔 끼운다 (없으면 뒤에 붙인다)
    Upsert { item: ChatItem },
    /// 이 지점의 모델 · 생각 강도 · 컨텍스트 (값이 있는 칸만 덮는다)
    Status { status: ChatStatus },
    /// 답을 기다리는 제어 요청 목록 전체
    Pending { requests: Vec<PendingRequest> },
    /// 대화를 새로 시작했다 (`/clear` · 되감기 · 새 대화 이어 가기). 가진 조각을 버린다
    Reset,
}

/// 에이전트 글 필드(프롬프트, 마지막 답)를 이 글자 수까지 남긴다
pub const AGENT_TEXT_MAX: usize = 200;

/// 앞뒤 공백을 지우고 `max` 글자까지 자른다 (자르면 끝에 `…`). 비면 None
pub fn clip_text(s: &str, max: usize) -> Option<String> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    match s.char_indices().nth(max) {
        Some((i, _)) => Some(format!("{}…", s[..i].trim_end())),
        None => Some(s.to_string()),
    }
}

/// 등록한 git 저장소
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoInfo {
    /// 경로에서 만든 짧은 id
    pub id: String,
    pub name: String,
    /// 메인 워크트리 경로
    pub path: String,
    /// 이 프로젝트의 워크트리 그룹, 사이드바 차례 (minor 11). 비어도 늘 보낸다 (화면은 이 필드가 있으면 그룹을 쓸 수 있다고 본다)
    #[serde(default)]
    pub groups: Vec<WorktreeGroup>,
}

/// 한 프로젝트 안의 워크트리 그룹 (크롬 탭 그룹처럼 이름 · 색을 붙여 고른 워크트리끼리 묶는다).
/// 데몬은 색의 뜻을 모르고 글 그대로 남긴다 (화면이 `blue` 같은 이름을 쓴다)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeGroup {
    /// `set_worktree_groups` 에 빈 글로 주면 데몬이 새 id 를 붙인다
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: String,
}

/// 기본 워크스페이스의 id. 지울 수 없고, 다른 워크스페이스에 넣지 않은 프로젝트가 여기 든다
pub const DEFAULT_GROUP: &str = "default";

/// 사이드바 워크스페이스: 프로젝트(저장소) 묶음. 목록 차례가 사이드바 차례다.
/// (코드의 `workspace` 는 워크트리 경로·floating·other 를 뜻하므로 묶음은 `group` 이라 부른다)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoGroup {
    /// 기본은 [`DEFAULT_GROUP`]. `set_groups` 에 빈 글로 주면 데몬이 새 id 를 붙인다
    #[serde(default)]
    pub id: String,
    pub name: String,
    /// 든 프로젝트(저장소 id), 사이드바 차례
    #[serde(default)]
    pub repos: Vec<String>,
}

/// 저장소 안에서 찾은 아이콘 그림 (`RepoIcon` 요청). 사이드바 프로젝트 머리에 그린다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoIcon {
    /// `image/png` 또는 `image/webp` (파일 머리 바이트로 가른다)
    pub mime: String,
    /// 파일 내용 base64
    pub data: String,
    /// 저장소 기준 상대 경로
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub repo: String,
    pub path: String,
    /// 브랜치 이름 (detached 면 None)
    pub branch: Option<String>,
    pub head: String,
    /// 저장소를 처음 만든 메인 워크트리인지
    pub is_main: bool,
    /// 사용자가 붙인 이름 (없으면 브랜치 이름으로 보인다)
    #[serde(default)]
    pub name: Option<String>,
    /// 프로젝트 맨 위에 고정
    #[serde(default)]
    pub pinned: bool,
    /// 부모 워크트리 경로 (하위 워크트리면). 사이드바가 부모 카드 밑에 들여 그린다
    #[serde(default)]
    pub parent: Option<String>,
    /// 든 워크트리 그룹 id (`RepoInfo.groups`). 하위 워크트리는 화면이 맨 위 부모의 그룹을 따른다 (minor 11)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// 마지막으로 커밋하거나 브랜치를 옮긴 때 (유닉스 시간 ms, 모르면 0). 터미널이 없는 프로젝트도 최근 차례로 세운다 (minor 26)
    #[serde(default)]
    pub changed_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
}

/// 바뀐 파일 하나. `staged` 는 스테이지된 변경, `unstaged` 는 작업 폴더의 변경
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// 워크트리 기준 상대 경로
    pub path: String,
    /// 이름이 바뀌었으면 이전 경로
    pub orig_path: Option<String>,
    pub staged: Option<ChangeKind>,
    pub unstaged: Option<ChangeKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GitStatus {
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<FileChange>,
}

/// 워크트리 브랜치가 기준 브랜치보다 앞선 것 (`git_compare`). 커밋하지 않은 변경은 [`GitStatus`] 가 준다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BranchCompare {
    /// 견준 브랜치 (`main`, `origin/main`). 견줄 브랜치가 없으면 None
    pub base: Option<String>,
    /// 앞선 커밋 수 (`commits` 는 최근 것부터 일부만 담는다)
    pub ahead: u32,
    pub commits: Vec<CommitInfo>,
    pub files: Vec<ComparedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub id: String,
    pub title: String,
    /// 유닉스 시간 ms
    pub at: u64,
}

/// 기준 브랜치와 갈라진 뒤 커밋으로 바뀐 파일 하나. 줄 수는 바이너리면 None
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparedFile {
    pub path: String,
    pub kind: ChangeKind,
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BranchList {
    pub local: Vec<String>,
    /// `origin/main` 꼴
    pub remote: Vec<String>,
    pub current: Option<String>,
    /// 원격의 기본 브랜치 (`origin/HEAD` 가 가리키는 것)
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    /// git 이 무시하는 파일 (.gitignore)
    #[serde(default)]
    pub ignored: bool,
}

/// 파일 내용 찾기 결과 한 줄
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    /// 워크트리 기준 상대 경로
    pub path: String,
    /// 1 부터
    pub line: u32,
    /// 그 줄 (너무 길면 자른다)
    pub text: String,
}

/// 파일 하나의 바뀐 줄 수 (`git diff --numstat`). 바이너리면 None
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineCount {
    pub path: String,
    /// 스테이지된 변경의 줄 수인지 (아니면 작업 폴더 변경)
    pub staged: bool,
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContent {
    /// 글자 파일이면 내용 (너무 크면 앞부분만)
    pub text: Option<String>,
    pub binary: bool,
    pub truncated: bool,
    pub size: u64,
    /// 마지막으로 바뀐 때 (유닉스 밀리초). 고쳐 쓸 때 그사이 바뀌었는지 보는 데 쓴다. 옛 데몬은 보내지 않는다
    #[serde(default)]
    pub modified: Option<u64>,
}

/// 파일 바이트 한 조각 (`ReadFileBytes`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBytes {
    /// base64
    pub data: String,
    /// 이 조각이 시작하는 자리
    pub offset: u64,
    /// 파일 전체 크기
    pub size: u64,
    pub modified: Option<u64>,
}

/// 세션 꼬리표 중 워크트리 경로를 담는 키. 데몬이 세션을 만들 때 시작 폴더로 채운다
pub const WORKTREE_LABEL: &str = "worktree";

/// 에이전트 팀원 세션 꼬리표. 팀원은 칸에 넣지 않고(`layout=none`) 리더 세션에 딸려 그린다
pub const TEAM_LEADER_LABEL: &str = "team.leader";
/// 팀원 이름 (claude 가 `select-pane -T` 로 붙인다)
pub const TEAM_NAME_LABEL: &str = "team.name";
/// 팀원 색 이름 (claude 가 tmux 색으로 준다: red, blue, colour208 …)
pub const TEAM_COLOR_LABEL: &str = "team.color";
/// claude 가 아는 팀원 칸 번호 (`%12`). 팀원을 다시 띄워 세션이 바뀌어도 그대로다
pub const TEAM_PANE_LABEL: &str = "team.pane";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CreateSession {
    /// 비우면 사용자 로그인 셸
    #[serde(default)]
    pub command: Vec<String>,
    /// 비우면 사용자 홈
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// claude 를 구조화 채팅(`stream-json`)으로 띄울지 (minor 24). None 이면 `agent-settings.json` 의 `claude.structured` 를 따른다.
    /// false 면 터미널 TUI 로 띄운다
    #[serde(default)]
    pub structured: Option<bool>,
}

/// 구조화 claude 세션에 보내는 제어 요청 (`ChatControl`, minor 24)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChatControlOp {
    /// 모델을 바꾼다 (claude `set_model`)
    SetModel { model: String },
    /// 권한 모드를 바꾼다 (claude `set_permission_mode`)
    SetPermissionMode { mode: String },
    /// 생각 강도를 바꾼다 (claude `apply_flag_settings` 의 `settings.effort`)
    SetEffort { effort: String },
    /// 진행 중인 턴을 멈춘다 (claude `interrupt`)
    Interrupt {
        #[serde(default)]
        cancel_queued: bool,
    },
    /// 줄 서 있는 메시지 하나를 취소한다 (claude `cancel_async_message`)
    CancelMessage { message_uuid: String },
    /// 지금 컨텍스트 사용량을 묻는다 (claude `get_context_usage`)
    ContextUsage,
    /// 파일 변경을 `user_message_id` 지점으로 되돌린다 (claude `rewind_files`)
    RewindFiles {
        user_message_id: String,
        #[serde(default)]
        dry_run: bool,
    },
    /// 대화를 `user_message_id` 지점으로 되감는다. 데몬이 `--resume --resume-session-at` 으로 프로세스를 다시 띄운다
    Rewind {
        #[serde(default)]
        user_message_id: Option<String>,
    },
    /// 지금 대화를 복제해 새 세션으로 이어 간다 (`--fork-session`). `at` 이 있으면 그 지점에서
    Fork {
        #[serde(default)]
        at: Option<String>,
    },
    /// 지난 대화 id 로 이어 간다 (`--resume <id>`)
    Resume { session_id: String },
    /// 백그라운드 작업을 멈춘다 (claude `stop_task`)
    StopTask { task_id: String },
    /// claude 제어 요청을 그대로 보낸다 (`params` 를 request 객체에 합친다)
    Raw {
        subtype: String,
        #[serde(default)]
        params: serde_json::Value,
    },
}

/// `SendKeys` 의 한 걸음: 글을 넣고 다음 것까지 `wait_ms` 만큼 기다린다 (받는 프로그램이 화면을 다시 그릴 시간)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStep {
    pub text: String,
    #[serde(default)]
    pub wait_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Request {
    /// 붙자마자 처음 보낸다. 주 버전이 다르면 데몬이 오류로 답하고 끊는다.
    Hello { protocol_major: u32, protocol_minor: u32, client: String },
    Status,
    CreateSession(CreateSession),
    ListSessions,
    /// 저장본(Snapshot 프레임) → `Attached` 응답 → 출력(Output 프레임) 순서로 온다.
    Attach { session: SessionId, snapshot: SnapshotFormat },
    Detach { session: SessionId },
    Resize { session: SessionId, cols: u16, rows: u16 },
    /// 글자로 입력을 보낸다 (CLI 용). 바이트는 Input 프레임으로 보낸다.
    SendText { session: SessionId, text: String },
    /// 글 · 키를 차례로 넣는다. 사이 틈은 데몬이 둔다: 화면이 하나씩 보내면 도중에 화면을 닫았을 때 반만 들어간다.
    /// `asked_at` 이 있으면 에이전트가 그때(`AgentInfo::updated_at`)부터 묻던 것을 아직 묻고 있을 때만 넣고,
    /// 아니면 아무것도 하지 않는다 (이미 답한 창에 다시 답한 키가 새 메시지로 들어가지 않게) (minor 26)
    SendKeys {
        session: SessionId,
        keys: Vec<KeyStep>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked_at: Option<u64>,
    },
    ReadScreen {
        session: SessionId,
        #[serde(default)]
        format: ScreenFormat,
        /// 스크롤백까지 포함할지
        #[serde(default)]
        scrollback: bool,
    },
    SetLabels { session: SessionId, labels: BTreeMap<String, String> },
    /// 화면이 지금 보고 있는 세션들 (앞에 있는 창의 보이는 탭). 폰 알림(`push.rs`)은 이 세션은 보내지 않는다 (minor 25)
    SetWatching { sessions: Vec<SessionId> },
    /// 에이전트 훅이 보내는 알림. `event` 는 훅 이름 (SessionStart, UserPromptSubmit, PreToolUse, PostToolUse,
    /// PostToolUseFailure, PermissionRequest, Notification, Stop, StopFailure, SubagentStop, SessionEnd).
    /// `Launch` 는 훅이 아니라 claude 실행기가 claude 를 띄우기 직전에 보내는 것이다 (minor 34).
    /// 나머지 필드는 훅 JSON 에서 그대로 옮긴 것이고 없으면 비운다
    ReportAgent {
        session: SessionId,
        kind: String,
        /// claude 프로파일 이름 (`THUMINAL_AGENT_PROFILE`). 기본 claude 이면 비운다
        #[serde(default)]
        profile: Option<String>,
        event: String,
        #[serde(default)]
        agent_session_id: Option<String>,
        #[serde(default)]
        transcript: Option<String>,
        /// UserPromptSubmit 의 `prompt`
        #[serde(default)]
        prompt: Option<String>,
        /// Stop 의 `last_assistant_message` (없으면 CLI 가 transcript 끝에서 읽는다)
        #[serde(default)]
        last_assistant_message: Option<String>,
        /// PreToolUse, PostToolUse, PermissionRequest 의 `tool_name`
        #[serde(default)]
        tool_name: Option<String>,
        /// Notification 의 `notification_type` (permission_prompt, elicitation_dialog, idle_prompt, auth_success …)
        #[serde(default)]
        notification_type: Option<String>,
        /// SessionStart 의 `source` (startup, resume, clear, compact)
        #[serde(default)]
        source: Option<String>,
        /// SessionStart 의 `model`
        #[serde(default)]
        model: Option<String>,
        /// 에이전트가 도는 폴더 (훅 JSON 의 `cwd`). 셸이 알린 폴더와 다를 수 있다 (`cd x && claude`)
        #[serde(default)]
        cwd: Option<String>,
        /// 서브에이전트가 보낸 훅이면 그 id (훅 JSON 의 `agent_id`). 본체가 보낸 것이면 비운다 (minor 34)
        #[serde(default)]
        agent_id: Option<String>,
        /// 훅을 보낸 claude 프로세스 (`CLAUDE_PID`). 끝난 claude 와 지난 claude 의 늦은 훅을 가려낸다 (minor 34)
        #[serde(default)]
        pid: Option<u32>,
        /// Stop 의 `background_tasks`: 아직 끝나지 않은 백그라운드 작업. claude 가 주지 않으면 비운다 (minor 34)
        #[serde(default)]
        background: Option<Vec<BackgroundTask>>,
    },
    /// claude 상태 줄 명령(`thuminal agent statusline`)이 알리는 모델 · 컨텍스트 · 사용량. 에이전트가 없는 세션이면 버린다
    ReportAgentUsage { session: SessionId, usage: AgentUsage },
    Kill { session: SessionId },
    /// 끝난 세션을 목록에서 지운다
    Remove { session: SessionId },
    /// 모든 세션을 끝내고 데몬을 내린다
    Shutdown,
    /// 세션 기록 · 화면 저장본을 남기고 데몬을 내린다. 다음에 뜬 데몬이 되살린다 (앱 업데이트 때 데몬을 새 버전으로 바꾼다).
    /// 부 버전 7 부터
    Restart,
    ListRepos,
    /// 사이드바 워크스페이스 목록. 기본 워크스페이스가 늘 들어 있고, 프로젝트마다 꼭 한 워크스페이스에 든다
    ListGroups,
    /// 워크스페이스 목록을 통째로 바꾼다 (만들기·이름·차례·지우기·프로젝트 옮기기). 데몬이 고른 뒤 `groups` 로 돌려준다.
    /// 빠진 기본 워크스페이스는 다시 넣고, 어디에도 없는 프로젝트는 기본으로 보낸다
    SetGroups { groups: Vec<RepoGroup> },
    /// 경로가 든 git 저장소를 등록한다 (워크트리 안의 경로여도 메인 저장소를 찾는다)
    AddRepo { path: String },
    RemoveRepo { repo: String },
    /// 폴더가 git 저장소가 아니면 바로 아래 폴더들에서 저장소를 찾아 모두 등록한다
    AddRepos { path: String },
    /// `repo` 를 비우면 모든 저장소
    ListWorktrees {
        #[serde(default)]
        repo: Option<String>,
    },
    /// 새 브랜치로 저장소 옆 폴더에 워크트리를 만든다. `base` 를 비우면 지금 HEAD
    CreateWorktree {
        repo: String,
        branch: String,
        #[serde(default)]
        base: Option<String>,
        /// 사용자가 붙인 이름
        #[serde(default)]
        name: Option<String>,
        /// 부모 워크트리 경로 (하위 워크트리로 만든다)
        #[serde(default)]
        parent: Option<String>,
    },
    /// 워크트리 이름·고정·부모·그룹을 바꾼다 (None 이면 그대로 둔다. 이름·부모·그룹을 빈 글로 주면 지운다)
    UpdateWorktree {
        path: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        parent: Option<String>,
        /// 그 워크트리 프로젝트의 그룹 id (minor 11)
        #[serde(default)]
        group: Option<String>,
    },
    /// 프로젝트 하나의 워크트리 그룹 목록을 통째로 바꾼다 (만들기 · 이름 · 색 · 차례 · 지우기). 빈 id 는 새로 붙인다.
    /// 빠진 그룹에 들었던 워크트리는 그룹 밖으로 나온다. 맞춘 저장소를 `repo` 로 돌려준다 (minor 11)
    SetWorktreeGroups { repo: String, groups: Vec<WorktreeGroup> },
    GitStatus { worktree: String },
    /// 파일 하나의 diff. `staged` 면 스테이지된 변경, 아니면 작업 폴더 변경 (새 파일 포함)
    GitDiff {
        worktree: String,
        file: String,
        #[serde(default)]
        staged: bool,
        /// 기준 브랜치와 갈라진 뒤 커밋한 변경 (`git_compare` 의 파일, minor 26). `staged` 는 보지 않는다
        #[serde(default)]
        committed: bool,
    },
    /// 워크트리 브랜치가 기준 브랜치보다 앞선 커밋과 파일 (minor 26)
    GitCompare { worktree: String },
    GitStage { worktree: String, files: Vec<String> },
    GitUnstage { worktree: String, files: Vec<String> },
    /// 작업 폴더 변경을 버린다 (새 파일은 지운다)
    GitDiscard { worktree: String, files: Vec<String> },
    GitCommit {
        worktree: String,
        message: String,
        /// 스테이지된 것이 없으면 바뀐 파일을 모두 담는다
        #[serde(default)]
        all: bool,
    },
    GitPush { worktree: String },
    ListBranches { repo: String },
    /// 저장소(id) 안의 흔한 자리(favicon, logo, Tauri 아이콘 …)에서 아이콘 그림을 찾는다. 없으면 None
    RepoIcon { repo: String },
    /// 워크트리 안 폴더 목록. `dir` 은 워크트리 기준 상대 경로 (빈 글이면 맨 위)
    ListDir {
        worktree: String,
        #[serde(default)]
        dir: String,
    },
    ReadFile { worktree: String, file: String },
    /// 파일 바이트를 `offset` 부터 `len` 만큼 (그림 · 영상). `len` 은 데몬이 `MAX_READ_BYTES` 로 줄인다 (minor 5)
    ReadFileBytes { worktree: String, file: String, offset: u64, len: u64 },
    /// 브라우저 칸 주소를 원격 기기에서 열 수 있게 대리 포트를 연다 (minor 6). 이 컴퓨터의 http `localhost` 개발 서버
    /// 주소면 대리 포트를, 아니면(공개 주소 · 원격 접속이 꺼짐) None 을 준다. 보는 기기는 자기가 붙은 데몬 호스트의 그 포트로 연다
    BrowserProxy { url: String },
    /// 글자 파일을 통째로 쓴다. 답은 `File` (글은 빼고 새 크기 · 바뀐 때). `expect_modified` 를 주면
    /// 파일이 그때 그대로일 때만 쓰고, 그사이 바뀌었으면 `Conflict` 로 거절한다 (minor 5)
    WriteFile {
        worktree: String,
        file: String,
        text: String,
        #[serde(default)]
        expect_modified: Option<u64>,
    },
    /// 워크트리 안 파일 내용에서 글을 찾는다 (git grep, 무시하는 파일은 뺀다). 결과가 많으면 앞부분만
    SearchText {
        worktree: String,
        query: String,
        #[serde(default)]
        case_sensitive: bool,
    },
    /// 워크트리 안 파일 경로 전부 (추적 + 무시하지 않는 새 파일). 이름 거르기·빠른 열기에 쓴다
    ListFiles { worktree: String },
    /// 바뀐 파일마다 더하고 지운 줄 수
    GitLineCounts { worktree: String },
    /// 워크트리를 지운다. 답은 `Text`: 알릴 것(예: 브랜치를 남긴 까닭)이 있으면 그 글, 없으면 빈 글
    RemoveWorktree {
        repo: String,
        path: String,
        /// 바뀐 파일이 있어도 워크트리를 지운다 (`git worktree remove --force`). 브랜치에는 쓰지 않는다
        #[serde(default)]
        force: bool,
        #[serde(default)]
        delete_branch: bool,
        /// 합치지 않은 커밋이 있어도 브랜치를 지운다 (`git branch -D`). 아니면 `-d` 로 지우고, git 이 거절하면 남긴다
        #[serde(default)]
        force_branch: bool,
    },
    /// 저장소마다 하나씩 있는 티켓 보드를 읽고 고친다 (minor 22)
    Ticket { op: crate::tickets::TicketOp },
    /// workspace 를 비우면 모든 workspace 배치
    GetLayout {
        #[serde(default)]
        workspace: Option<String>,
    },
    /// 배치를 바꾸는 요청 하나. 결과는 바뀐 workspace 배치(들)와 새로 만든 칸 id
    Layout { op: LayoutOp },
    /// 여러 op 를 순서대로. 하나라도 실패하면 그 앞까지는 반영되고 오류를 돌려준다 (오류 메시지에 몇 번째인지)
    LayoutBatch { ops: Vec<LayoutOp> },
    /// 모든 세션 엔진과 앞으로 만들 엔진의 기본색을 바꾼다
    SetTerminalColors { colors: TerminalColors },
    GetTerminalColors,
    /// 사용자 로그인 셸의 PATH 에서 찾을 수 있는 명령만 돌려준다 (새 탭 메뉴가 설치된 에이전트를 보이려고 쓴다)
    FindCommands { names: Vec<String> },
    /// 터미널에서 찾은 경로가 정말 있는지 본다. `~` 를 풀고, 상대 경로는 `bases`(절대 경로) 앞에서부터 붙여 보아
    /// 처음 있는 것을 돌려준다 (터미널 링크를 열 때 쓴다)
    ResolvePath { path: String, bases: Vec<String> },
    /// 붙여넣은 그림을 임시 폴더에 파일로 쓴다. `data` 는 base64, `ext` 는 확장자(png, jpg …).
    /// 앱은 돌려받은 경로를 터미널에 붙여 넣는다 (claude 는 붙여 넣은 그림 경로를 그림으로 붙인다)
    SavePasteImage { data: String, ext: String },
    /// 붙인 파일(그림 말고 문서 등)을 임시 폴더에 원래 이름으로 쓴다. `data` 는 base64, `name` 은 파일 이름.
    /// 앱은 돌려받은 경로를 입력창에 넣는다 (claude 가 그 경로의 파일을 읽는다)
    SavePasteFile { data: String, name: String },
    /// 세션 셸 밑에서 도는 프로세스 중 이름(실행 파일, node 스크립트)이 `names` 에 든 것을 찾는다.
    /// 에이전트 훅이 알려 오지 않은 claude 도 닫기 전에 묻게 한다
    RunningAgents { sessions: Vec<SessionId>, names: Vec<String> },
    /// Orca 에 등록한 저장소·워크트리 이름·claude 세션을 읽는다 (바꾸지 않는다)
    ScanOrca,
    /// 이 claude 세션으로 떠 있는 claude 프로세스를 끝낸다 (SIGTERM, 끝날 때까지 기다린다). 가져와 이어 붙이기 전에 쓴다
    StopClaudeSession { session_id: String },
    GetAgentSettings,
    /// 에이전트를 띄울 때 붙일 옵션을 바꾼다. 다음에 띄우는 에이전트부터 적용된다 (이미 뜬 셸에서 치는 `claude` 도)
    SetAgentSettings { settings: AgentSettings },
    /// 원격 접속(폰·다른 컴퓨터 브라우저) 상태. 원격 연결에서는 원격 설정 요청을 받지 않는다
    GetRemote,
    /// 원격 접속을 켜고 끄거나 포트·LAN 허용을 바꾼다. 준 것만 바꾼다
    SetRemote {
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        lan: Option<bool>,
    },
    /// 접속 주소(토큰이 든)를 돌려준다. 원격 접속이 꺼져 있으면 켠다. 토큰은 컴퓨터마다 하나라 `name` 은 쓰지 않는다
    /// (부 버전 8 전에는 기기마다 토큰을 새로 만들었다)
    PairRemote { name: String },
    /// 접속 토큰을 새로 만든다. 예전 기기 토큰도 지우고 붙어 있던 원격 연결을 모두 끊는다. 부 버전 8 부터
    RotateRemoteToken,
    /// 등록한 기기를 지운다. 붙어 있던 연결은 바로 끊는다
    RemoveRemoteDevice { id: String },
    /// 같은 Tailscale 계정의 다른 컴퓨터들과 거기서 thuminal 이 도는지 (minor 27). 앱이 이것을 등록한다.
    /// `refresh` 면 지금 다시 찾은 뒤 답한다
    TailnetHosts {
        #[serde(default)]
        refresh: bool,
    },
    /// 잠든 컴퓨터를 깨우는 신호를 보낸다 (minor 30). `node` 는 `TailnetHost.wakeable` 인 것. 켜져 있는 다른 컴퓨터들에게도 보내 달라고 한다
    WakeHost { node: String },
    /// 이 컴퓨터의 앱을 최신 버전으로 업데이트해 달라 (minor 33). 앱이 꺼져 있으면 켠다. 받을 버전은 앱이 정한다.
    /// 원격 연결은 같은 Tailscale 계정으로 확인한 상대에게서만 받는다. 답은 시작한 뒤의 `AppUpdate` 이고, 진행은 `AppUpdateChanged` 로 온다
    UpdateApp,
    /// 앱 버전과 업데이트 진행 (minor 33)
    GetAppUpdate,
    /// 이 연결이 이 컴퓨터의 앱이다 (minor 33). `exe` 는 앱이 꺼졌을 때 켤 자리. 답의 단계가 `waiting` 이면 바로 업데이트를 시작한다.
    /// 원격 연결에서는 받지 않는다
    AppHere { version: String, exe: String },
    /// 앱이 업데이트 진행을 알린다 (minor 33). 원격 연결에서는 받지 않는다
    AppUpdateProgress {
        phase: AppUpdatePhase,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        percent: Option<u8>,
        #[serde(default)]
        error: Option<String>,
    },
    /// 이 컴퓨터 화면을 볼 표를 달라 (minor 28). 원격 연결이 보내고, 답의 포트로 직접 붙는다 (`thuminal-screen view`)
    OpenScreen,
    /// 원격 제어 상태 (minor 28)
    GetScreen,
    /// 원격 제어를 허용할지 정한다. 끄면 보고 있던 상대도 끊는다. 원격 연결에서는 받지 않는다 (minor 28)
    SetScreen { allowed: bool },
    /// 이 컴퓨터 화면을 내보내는 데 필요한 OS 권한 (minor 32). `ask` 를 주면 그 권한을 묻는 OS 창을 먼저 띄운다.
    /// 묻는 것은 원격 연결에서 받지 않는다
    ScreenAccess {
        #[serde(default)]
        ask: Option<ScreenGrant>,
    },
    /// 이 컴퓨터를 보고 있는 상대를 끊는다. `id` 가 없으면 모두. 원격 연결에서는 받지 않는다 (minor 28)
    KickScreen {
        #[serde(default)]
        id: Option<u64>,
    },
    /// 잠금 화면 · 관리자 승인 창까지 제어할 수 있는지 (minor 31)
    GetScreenLock,
    /// 그것을 켜고 끈다. 그 컴퓨터에 관리자 승인 창이 뜨고, 고를 때까지 답하지 않는다. 원격 연결에서는 받지 않는다 (minor 31)
    SetScreenLock { on: bool },
    /// 모니터가 없을 때 쓸 가상 화면의 상태 (minor 35)
    GetVirtualScreen,
    /// 그것을 켜고 끈다. 원격 연결에서는 받지 않는다 (minor 35)
    SetVirtualScreen { on: bool },
    /// 이 연결이 화면 도우미(`thuminal-screen host`)다. 뒤로 `ScreenAdmit` · `ScreenKick` 이벤트를 이 연결에만 보낸다 (minor 28)
    ScreenHost,
    /// 도우미가 `ScreenAdmit` 에 답한다: 문을 연 포트와 인증서 지문, 또는 열지 못한 까닭 (minor 28)
    ScreenListening {
        ticket: String,
        #[serde(default)]
        port: u16,
        #[serde(default)]
        fingerprint: String,
        #[serde(default)]
        error: Option<String>,
    },
    /// 도우미가 지금 보고 있는 상대들을 알린다 (minor 28)
    ScreenWatchers { watchers: Vec<ScreenWatcher> },
    /// 도우미가 지금 더해 둔 가상 모니터 수를 알린다 (minor 36)
    ScreenMonitors { count: u32 },
    /// 다른 컴퓨터가 이 컴퓨터에 더한 가상 모니터를 모두 지운다. 원격 연결에서는 받지 않는다 (minor 36)
    RemoveScreenMonitors,
    /// 클립보드 공유 상태 (minor 29). 아래 클립보드 요청은 모두 같은 Tailscale 계정으로 확인한 상대에게만 답한다
    GetClipboard,
    /// 준 것만 바꾼다. `pause_minutes` 가 없이 `paused` 면 다시 켤 때까지 멈춘다 (minor 29)
    SetClipboard {
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        paused: Option<bool>,
        #[serde(default)]
        pause_minutes: Option<u32>,
        /// 기록에 쓸 용량 (바이트)
        #[serde(default)]
        limit: Option<u64>,
    },
    /// 다른 컴퓨터(`ClipDeviceStatus.id`)를 공유에 넣거나 뺀다. 모든 컴퓨터에 퍼진다 (minor 29)
    SetClipboardDevice { device: String, on: bool },
    /// 기록을 최근 것부터. `query` 는 글 · 파일 이름에서 찾고, `pinned` 면 고정한 것만 (minor 29)
    ListClips {
        #[serde(default)]
        query: String,
        #[serde(default)]
        pinned: bool,
        #[serde(default)]
        skip: u32,
        #[serde(default)]
        limit: u32,
    },
    /// 이 기록을 다시 복사한다: 가장 최근 복사가 되어 모든 컴퓨터의 클립보드에 들어간다 (minor 29)
    CopyClip { id: u64 },
    /// 지운다. 다른 컴퓨터에서도 지워진다. `all` 이면 고정하지 않은 것 모두 (minor 29)
    RemoveClips {
        #[serde(default)]
        ids: Vec<u64>,
        #[serde(default)]
        all: bool,
    },
    PinClip { id: u64, pinned: bool },
    /// 커서 받지 않은 것을 이 데몬의 컴퓨터로 받는다. 다 받으면 클립보드에 넣는다. `stop` 이면 받던 것을 멈춘다 (minor 29)
    FetchClip {
        id: u64,
        #[serde(default)]
        stop: bool,
    },
    /// 그림 기록의 내용. `thumb` 이면 긴 변을 줄인 작은 그림이다. `AgentImageData` 로 답한다 (minor 29)
    ClipImage {
        id: u64,
        #[serde(default)]
        thumb: bool,
    },
    /// 글 기록의 전체 글 (`Clip.truncated` 일 때). `Text` 로 답한다 (minor 29)
    ClipText { id: u64 },
    /// 이 연결이 클립보드 도우미(`thuminal-screen clipboard`)다. 뒤로 `ClipboardPut` 이벤트를 이 연결에만 보낸다.
    /// `empty` 면 지금 클립보드가 비었다 (minor 29)
    ClipboardHost { empty: bool },
    /// 도우미: 다른 프로그램이 클립보드를 바꿨다. 읽어도 되면 `ClipboardRead { read: true }` 로 답한다 (minor 29)
    ClipboardTouched,
    /// 도우미가 읽은 것. `ClipboardRead` 의 `read` 는 기록에 남겼는지다 (minor 29)
    ClipboardCaptured { capture: crate::clipboard::ClipCapture },
    /// 주고받은 파일과 보낼 수 있는 기기 (minor 37). 아래 파일 보내기 요청은 모두 같은 Tailscale 계정으로 확인한 상대에게만 답한다
    ListTransfers,
    /// 이 데몬 컴퓨터의 파일 · 폴더(절대 경로)를 기기 `to` 로 보낸다 (minor 37). `to` 가 없으면 부탁한 기기에게 보낸다
    /// (다른 컴퓨터에서 가져오기). `folder` 는 받는 컴퓨터의 절대 경로이고, 없으면 다운로드다
    SendFiles {
        paths: Vec<String>,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        folder: Option<String>,
    },
    /// minor 37
    ControlTransfer { id: String, action: crate::transfer::TransferAction },
    /// 이 데몬 컴퓨터의 폴더를 본다 (minor 37). `path` 가 없으면 홈. `hidden` 이면 숨은 파일도
    BrowseFolder {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        hidden: bool,
    },
    /// 다른 데몬이 자기에게 없는 변화를 달라고 한다. `have` 는 기기마다 몇 번까지 보았는지 (minor 29)
    SyncClips {
        me: String,
        #[serde(default)]
        devices: Vec<crate::clipboard::ClipDevice>,
        #[serde(default)]
        have: BTreeMap<String, u64>,
    },
    /// 세션 에이전트 대화 기록에서 사용자가 붙여 보낸 그림 목록 (보낸 차례대로). 에이전트가 없으면 빈 목록
    AgentImages { session: SessionId },
    /// 그림 하나의 내용. `thumb` 이면 긴 변을 줄인 작은 그림이다
    AgentImage {
        session: SessionId,
        id: String,
        #[serde(default)]
        thumb: bool,
    },
    /// 세션 에이전트의 대화 기록을 대화 보기용 조각으로 읽는다 (minor 12). `transcript` · `offset` 은 지난 응답 것을 돌려준다.
    /// 그 기록을 이어 읽을 수 있으면 늘어난 부분만, 아니면 처음부터 읽어 끝의 `tail` 개만 준다 (0 이면 모두)
    AgentChat {
        session: SessionId,
        #[serde(default)]
        transcript: Option<String>,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        tail: u32,
        /// 지난 응답의 기록 지문 (minor 20). 다르면 기록이 다시 쓰인 것으로 보고 처음부터 읽는다
        #[serde(default)]
        stamp: Option<String>,
        /// 서브에이전트를 부른 도구 호출 id. 있으면 그 서브에이전트의 기록(`<기록>/subagents/agent-*.jsonl`)을 읽는다
        #[serde(default)]
        subagent: Option<String>,
    },
    /// 구조화 세션에 사용자 글이나 슬래시 명령을 보낸다 (minor 24). claude 구조화 세션이 아니면 오류
    ChatSend {
        session: SessionId,
        text: String,
        /// 붙인 그림 파일 경로 (`SavePasteImage` 가 준 것). 데몬이 읽어 image 조각으로 보낸다
        #[serde(default)]
        images: Vec<String>,
        /// 메시지 uuid (화면이 취소 · 대기와 짝짓는다). 없으면 데몬이 만든다
        #[serde(default)]
        uuid: Option<String>,
        /// `now`(지금 끼어들기 · steer) · `next` · `later`(줄 세우기). 없으면 `now`
        #[serde(default)]
        priority: Option<String>,
    },
    /// 구조화 세션이 답을 기다리는 제어 요청(권한 · 질문 · 다이얼로그)에 답한다 (minor 24)
    ChatAnswer {
        session: SessionId,
        request_id: String,
        /// `allow` · `deny`
        behavior: String,
        /// 허용할 때 claude 에 돌려줄 바꾼 입력 (AskUserQuestion 의 answers 등)
        #[serde(default)]
        updated_input: Option<serde_json::Value>,
        /// 거절할 때 claude 에게 보일 글
        #[serde(default)]
        message: Option<String>,
    },
    /// 구조화 세션에 claude 제어 요청을 보낸다 (모델 · 권한 모드 · 중단 · 되감기 등, minor 24)
    ChatControl { session: SessionId, control: ChatControlOp },
    /// claude 가 고를 수 있는 모델 목록 (minor 12 의 뒤 빌드부터). claude 에게 물어 10분 기억한다. 못 얻으면 빈 목록
    ClaudeModels,
    /// 세션 에이전트와 같은 프로젝트에서 이어 갈 수 있는 지난 대화 목록, 최근 것부터 (minor 13).
    /// 대화 보기의 `/resume` 이 고르게 보인다. 지금 대화는 뺀다
    AgentSessions { session: SessionId },
    /// 세션 에이전트의 폴더에서 claude 의 `/` 목록에 뜨는 스킬 · 사용자 명령 (minor 13. claude 내장 명령은 뺀다).
    /// claude 를 한 번 실행해 묻고 폴더마다 2분 기억한다. 못 얻으면 빈 목록
    ClaudeCommands { session: SessionId },
    /// 프로파일의 공급자 모델 목록 API(OpenAI/Anthropic `/v1/models`)를 불러 정규화한다 (minor 19).
    /// `models_url` 이 있으면 그 주소, 없으면 `base_url` 에서 `/v1/models` 등을 추측한다
    ClaudeProfileModels { profile: ClaudeProfile },
    /// 대화 보기 입력창에 쓰다 만 글 (minor 14). 없으면 빈 글
    GetChatDraft { session: SessionId },
    /// 쓰다 만 글을 바꾼다 (minor 14). 들고 있는 것보다 `updated_at` 이 옛것이면 받지 않고 들고 있는 것을 돌려준다.
    /// 바뀌면 `chat_draft_changed` 로 알린다. 빈 글이면 지운다
    SetChatDraft { session: SessionId, draft: ChatDraft },
    /// 명령 한 줄을 PTY 없이 실행해 출력과 종료 코드를 돌려받는다 (minor 15, `thuminal run`). 다른 컴퓨터에 ssh 로 명령 하나를
    /// 돌리는 것과 같다. 유닉스는 사용자 셸 `-lc`, Windows 는 PowerShell `-Command` 로 돌린다
    Exec {
        command: String,
        /// 없으면 홈 폴더. `~` 로 시작하면 홈 폴더로 푼다
        #[serde(default)]
        cwd: Option<String>,
        /// 이만큼(ms) 지나면 멈춘다. 없으면 10분
        #[serde(default)]
        timeout_ms: Option<u64>,
        /// 표준 입력으로 줄 글. 없으면 표준 입력은 비어 있다
        #[serde(default)]
        stdin: Option<String>,
    },
    /// claude 에이전트 팀이 부르는 tmux 명령 하나 (`thuminal tmux …`). 데몬이 팀원 세션으로 흉내 낸다
    /// 세션마다 셸 밑 프로세스(pid · CPU · 메모리)와 이 컴퓨터에서 LISTEN 중인 TCP 포트, 포트를 붙인 곳 (minor 6)
    ListProcesses,
    /// 포트를 연 프로세스 하나를 멈춘다 (SIGTERM, `force` 면 SIGKILL). 데몬이 다시 읽어 그 pid 가 아직 그 포트에서 LISTEN 이고
    /// 세션 · 워크트리 소유일 때만 보낸다. 밖(external) 프로세스와 데몬 자신은 거절한다 (minor 6).
    /// 이미 그 포트를 닫았으면 멈춘 것으로 보고 Ok 다 (minor 10, 그 전에는 오류)
    StopProcess {
        pid: u32,
        port: u16,
        /// SIGTERM 을 받고도 끝나지 않는 프로세스를 바로 끝낸다 (minor 10)
        #[serde(default)]
        force: bool,
    },
    Tmux {
        /// 부른 프로세스가 든 세션 (`THUMINAL_SESSION_ID`)
        session: SessionId,
        /// `TMUX_PANE`
        #[serde(default)]
        pane: Option<String>,
        argv: Vec<String>,
        #[serde(default)]
        cwd: Option<String>,
        /// 팀원에게 물려줄 부른 쪽 환경 (PATH, TMUX, 프로필 자격증명 등)
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Response {
    Hello {
        daemon_version: String,
        protocol_major: u32,
        protocol_minor: u32,
        pid: u32,
        engine: String,
        /// [`crate::DAEMON_BUILD`]. 옛 데몬은 보내지 않는다 (빈 글)
        #[serde(default)]
        daemon_build: String,
    },
    Status { daemon_version: String, pid: u32, started_at: u64, sessions: usize, engine: String },
    Session { session: SessionInfo },
    Sessions { sessions: Vec<SessionInfo> },
    Attached { session: SessionInfo },
    Screen { text: String },
    Repos { repos: Vec<RepoInfo> },
    Repo { repo: RepoInfo },
    Groups { groups: Vec<RepoGroup> },
    Text { text: String },
    GitStatus { status: GitStatus },
    Branches { branches: BranchList },
    RepoIcon { icon: Option<RepoIcon> },
    Dir { entries: Vec<DirEntry> },
    File { file: FileContent },
    FileBytes { bytes: FileBytes },
    BrowserProxy {
        port: Option<u16>,
        /// 그 대리 포트만 여는 표. 처음 여는 주소에 `thuminal_proxy=` 로 싣는다 (minor 27. 옛 데몬은 접속 토큰을 받는다)
        #[serde(default)]
        ticket: Option<String>,
    },
    SearchHits { hits: Vec<SearchHit>, truncated: bool },
    FileList { files: Vec<String>, truncated: bool },
    LineCounts { counts: Vec<LineCount> },
    GitCompare { compare: BranchCompare },
    Worktrees { worktrees: Vec<WorktreeInfo> },
    Worktree { worktree: WorktreeInfo },
    Layouts { layouts: Vec<WorkspaceLayout> },
    LayoutResult { layouts: Vec<WorkspaceLayout>, created: Vec<PaneId> },
    TerminalColors { colors: Option<TerminalColors> },
    Commands { found: Vec<String> },
    /// 있는 경로 (없으면 None)
    ResolvedPath { path: Option<String>, is_dir: bool },
    /// 데몬이 쓴 파일
    Saved { path: String },
    RunningAgents { found: Vec<RunningAgent> },
    AgentSettings {
        settings: AgentSettings,
        /// thuminal claude 플러그인에 든 스킬들 (설정에서 켜고 끈다). 옛 데몬은 보내지 않는다
        #[serde(default)]
        skills: Vec<PluginSkill>,
    },
    Tmux { stdout: String, stderr: String, code: i32 },
    Processes { report: Box<ProcessReport> },
    AgentImages { images: Vec<AgentImage> },
    AgentChat { chat: AgentChat },
    /// 구조화 세션 제어 요청의 결과 (`value` 는 claude `control_response` 의 `response`, 없으면 null) (minor 24)
    ChatControl {
        #[serde(default)]
        value: serde_json::Value,
    },
    ClaudeModels { models: Vec<ClaudeModel> },
    /// 프로파일 공급자에서 받은 모델 목록 (chat 모델만, 차례는 공급자 응답 순)
    ClaudeProfileModels { models: Vec<ClaudeProfileModel> },
    AgentSessions { sessions: Vec<AgentSession> },
    ClaudeCommands { commands: Vec<ClaudeCommand> },
    ChatDraft { draft: ChatDraft },
    Exec { result: ExecResult },
    /// 그림 내용 (`data` 는 base64)
    AgentImageData { media_type: String, data: String },
    OrcaScan { scan: OrcaScan },
    TicketBoard { board: crate::tickets::TicketBoard },
    Ticket { detail: crate::tickets::TicketDetail },
    Remote { remote: RemoteStatus },
    /// `error` 는 Tailscale 상태를 읽지 못한 까닭
    TailnetHosts {
        hosts: Vec<TailnetHost>,
        #[serde(default)]
        error: Option<String>,
    },
    /// 깨우는 신호를 보냈다. `by` 는 그 컴퓨터와 같은 네트워크로 보이는 켜진 컴퓨터 이름들. 비었으면 닿지 않았을 수 있다
    HostWoken { by: Vec<String> },
    /// 화면을 내는 QUIC 포트(원격 접속과 같은 주소), 그 인증서의 SHA-256 지문, 30초 안에 한 번 쓰는 표
    ScreenOffer { port: u16, fingerprint: String, ticket: String },
    ScreenStatus { screen: ScreenStatus },
    Clipboard { clipboard: crate::clipboard::ClipboardStatus },
    Clips { clips: Vec<crate::clipboard::Clip>, more: bool },
    ClipboardRead { read: bool },
    ClipSync { sync: crate::clipboard::ClipSync },
    /// `me` 는 물어본 기기의 id (이 컴퓨터의 화면이면 없다)
    Transfers {
        transfers: Vec<crate::transfer::Transfer>,
        peers: Vec<crate::transfer::TransferPeer>,
        #[serde(default)]
        me: Option<String>,
    },
    Transfer { transfer: crate::transfer::Transfer },
    Folder { folder: crate::transfer::FolderView },
    ScreenAccess { access: ScreenAccess },
    ScreenLock { lock: ScreenLock },
    VirtualScreen { screen: VirtualScreen },
    AppUpdate { update: AppUpdateStatus },
    /// 새로 등록한 기기와 그 기기가 열 주소들 (주소마다 토큰이 들어 있다. 이 응답에서만 보인다)
    RemotePaired { device: RemoteDevice, urls: Vec<String> },
    Ok,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Event {
    SessionCreated { session: SessionInfo },
    /// 제목, 작업 폴더, 크기, 꼬리표가 바뀌었다
    SessionUpdated { session: SessionInfo },
    SessionExited { session: SessionId, code: Option<i32> },
    SessionRemoved { session: SessionId },
    /// 저장소나 워크트리, 워크스페이스 목록이 바뀌었다. 다시 읽는다
    WorkspaceChanged,
    /// 이 워크트리의 git 상태가 바뀌었다 (스테이지, 커밋, 푸시 등)
    GitChanged { worktree: String },
    /// 이 workspace 배치가 바뀌었다 (전체를 보낸다. 앱은 통째로 바꿔 끼운다)
    LayoutChanged { layout: WorkspaceLayout },
    /// workspace 배치가 없어졌다
    LayoutRemoved { workspace: String },
    TerminalColorsChanged { colors: TerminalColors },
    /// 세션 에이전트의 대화 기록이 자랐거나 다른 기록으로 바뀌었다 (minor 12). 대화 보기가 `AgentChat` 으로 이어 읽는다
    AgentChatChanged { session: SessionId },
    /// 구조화 세션 대화의 조각이 바뀌었다 (minor 24). `seq` 가 앞 이벤트 +1 이면 `ops` 를 이어 붙이고, 아니면 `agent_chat` 을 다시 읽는다
    AgentChatPatch { session: SessionId, seq: u64, ops: Vec<ChatPatch> },
    /// 세션의 쓰다 만 글이 바뀌었다 (minor 14)
    ChatDraftChanged { session: SessionId, draft: ChatDraft },
    /// 세션 프로그램이 OSC 9 / OSC 777 로 데스크톱 알림을 청했다 (세션마다 1초에 한 번까지)
    SessionNotification { session: SessionId, title: String, body: String },
    /// 저장소의 티켓이 바뀌었다. 열린 보드가 다시 읽는다 (minor 22)
    TicketsChanged { repo: String },
    /// 같은 계정 컴퓨터 목록이 바뀌었다. `TailnetHosts` 로 다시 읽는다 (minor 27)
    TailnetHostsChanged,
    /// 이 컴퓨터 화면을 보고 있는 상대가 바뀌었다 (minor 28)
    ScreenWatchersChanged { watchers: Vec<ScreenWatcher> },
    /// 도우미에게만: `from` 이 이 표로 붙는 것을 받고, `listen` 주소에 문을 열어 `ScreenListening` 으로 답하라 (minor 28)
    ScreenAdmit { ticket: String, from: std::net::IpAddr, listen: std::net::IpAddr, name: String },
    /// 도우미에게만: 이 상대(없으면 모두)를 끊어라 (minor 28)
    ScreenKick {
        #[serde(default)]
        id: Option<u64>,
    },
    /// 클립보드 기록이나 상태가 바뀌었다. `ListClips` · `GetClipboard` 로 다시 읽는다. `head` 는 다른 데몬에 넘겨줄 변화가
    /// 생길 때만 는다 (minor 29)
    ClipboardChanged { head: u64 },
    /// 받는 중인 기록의 진행. 초에 몇 번만 보낸다 (minor 29)
    ClipProgress { id: u64, received: u64, size: u64 },
    /// 클립보드 도우미에게만: 이것을 클립보드에 넣어라 (minor 29)
    ClipboardPut { put: crate::clipboard::ClipPut },
    /// 파일 보내기가 생겼거나 나아갔다. 나아가는 동안은 초에 몇 번만 보낸다 (minor 37)
    TransferChanged { transfer: crate::transfer::Transfer },
    TransferRemoved { id: String },
    /// 도우미에게만: 보던 상대를 모두 닫고 꺼져라. 다음 것은 다른 권한으로 뜬다 (minor 31)
    ScreenQuit,
    /// 도우미에게만: 더한 가상 모니터를 모두 지워라 (minor 36)
    ScreenRemoveMonitors,
    /// 앱에게만 뜻이 있다: 지금 업데이트하라 (minor 33)
    AppUpdateWanted,
    /// 앱 업데이트가 나아갔거나 앱 버전이 바뀌었다 (minor 33)
    AppUpdateChanged { update: AppUpdateStatus },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    VersionMismatch,
    NotFound,
    InvalidRequest,
    SpawnFailed,
    Vcs,
    /// 고쳐 쓰려는 파일이 그사이 바뀌었다
    Conflict,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ClientMessage {
    Request { id: u64, request: Request },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ServerMessage {
    Response {
        id: u64,
        #[serde(flatten)]
        result: ResponseResult,
    },
    Event { event: Event },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseResult {
    Ok(Response),
    Err(ErrorBody),
}

/// Orca 에서 가져올 수 있는 것 (`ScanOrca`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrcaScan {
    pub repos: Vec<OrcaRepo>,
    /// 표시 이름·메모·부모가 있는 워크트리
    pub worktrees: Vec<OrcaWorktree>,
    /// Orca 탭에 붙은 claude 세션 (최근에 쓴 것부터)
    pub sessions: Vec<OrcaSession>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrcaRepo {
    pub path: String,
    pub name: String,
    /// 폴더가 아직 있는지
    pub exists: bool,
    /// thuminal 에 이미 등록했는지
    pub registered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrcaWorktree {
    pub path: String,
    pub name: Option<String>,
    pub comment: Option<String>,
    /// Orca 에서 이 워크트리의 부모 워크트리 경로 (하위 워크트리)
    #[serde(default)]
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrcaSession {
    pub session_id: String,
    pub title: String,
    /// Orca 워크트리 경로. 떠 있는 터미널이면 None
    pub worktree: Option<String>,
    /// claude 를 띄운 폴더 (세션 기록에서 읽는다. `--resume` 은 이 폴더에서 해야 한다)
    pub cwd: String,
    /// 세션 기록을 마지막으로 쓴 때 (ms)
    pub updated_at: u64,
    /// Orca 떠 있는 터미널에서 쓰던 세션
    pub floating: bool,
    /// Orca 에서 에이전트 팀으로 띄웠다
    pub teams: bool,
    /// 지금 이 세션으로 떠 있는 claude 가 있다 (Orca 든 어디든). 또 띄우면 두 claude 가 한 세션을 같이 쓴다
    pub running: bool,
}

/// 원격 접속 상태 (`GetRemote`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteStatus {
    pub enabled: bool,
    pub port: u16,
    /// Tailscale 말고 같은 Wi‑Fi(모든 주소)에서도 받는다. 끄면 Tailscale 주소와 이 컴퓨터(127.0.0.1)에서만 받는다
    pub lan: bool,
    /// 지금 받고 있는 주소들 (`100.80.1.2:6780`)
    pub listening: Vec<String>,
    /// 찾은 Tailscale 주소들 (100.64.0.0/10, fd7a:115c:a1e0::/48)
    pub tailnet: Vec<String>,
    /// 받기를 시작하지 못한 까닭 (포트를 다른 프로그램이 쓴다 등)
    #[serde(default)]
    pub error: Option<String>,
    /// 웹 화면 파일을 찾았는지 (없으면 브라우저로 열어도 빈 화면이다)
    pub web: bool,
    /// 안드로이드 앱 파일을 내려받을 수 있는지 (`/download/thuminal.apk`)
    pub apk: bool,
    /// 이 컴퓨터의 접속 주소들 (`http://100.x.y.z:6780/#token=…`). 설정에서 언제든 다시 보인다
    #[serde(default)]
    pub urls: Vec<String>,
    /// 접속 주소(공용 토큰)로 지금 붙어 있는 연결 수
    #[serde(default)]
    pub connected: u32,
    /// 접속 주소로 마지막으로 붙은 때 (ms). 붙은 적이 없으면 0
    #[serde(default)]
    pub last_seen: u64,
    /// 예전(기기마다 토큰을 주던 때)에 등록한 기기. 토큰을 바꾸면 지워진다
    pub devices: Vec<RemoteDevice>,
    /// 원격 접속을 켤지 사용자가 정한 적이 있는지 (minor 27). 없으면 앱이 한 번 묻는다
    #[serde(default)]
    pub decided: bool,
    /// Tailscale 계정을 읽지 못한 까닭 (minor 27). 있으면 같은 계정 기기도 토큰 없이는 붙지 못한다
    #[serde(default)]
    pub tailnet_error: Option<String>,
}

/// 이 컴퓨터의 원격 제어 상태 (`GetScreen`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenStatus {
    /// 이 설치본에 화면 도우미가 들어 있다
    pub available: bool,
    /// 같은 계정의 다른 컴퓨터가 이 화면을 보고 조작해도 된다
    pub allowed: bool,
    pub watchers: Vec<ScreenWatcher>,
    /// 다른 컴퓨터가 더해 둔 가상 모니터 수 (minor 36)
    #[serde(default)]
    pub monitors: u32,
}

/// 묻는 창을 띄울 수 있는 OS 권한 (`Request::ScreenAccess`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenGrant {
    Screen,
    Input,
    /// Windows 방화벽이 들어오는 연결을 받게 한다. 관리자 승인 창이 뜬다 (minor 33)
    Inbound,
}

/// 앱 업데이트의 단계
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppUpdatePhase {
    #[default]
    Idle,
    /// 앱에 부탁했다. 앱을 켜는 중일 수 있다
    Waiting,
    Checking,
    Downloading,
    /// 설치하고 앱을 다시 켜는 중. 데몬도 바뀌면 여기서 연결이 끊긴다
    Installing,
    /// 이미 최신 버전이다
    Latest,
    Failed,
}

/// 이 컴퓨터 앱의 버전과 업데이트 진행 (`GetAppUpdate`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdateStatus {
    /// 마지막으로 켜진 앱의 버전. 데몬이 뜬 뒤 앱이 켜진 적이 없으면 비운다
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub phase: AppUpdatePhase,
    /// 받고 있는 새 버전
    #[serde(default)]
    pub version: Option<String>,
    /// 받은 만큼 (0~100)
    #[serde(default)]
    pub percent: Option<u8>,
    #[serde(default)]
    pub error: Option<String>,
}

/// 화면을 내보내고 클립보드를 나누는 데 필요한 OS 권한이 있는지. 이 OS 에 없는 것과 알 수 없는 것은 비운다. `thuminal-screen permissions` 가 찍는 것도 이것이다
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenAccess {
    /// macOS 화면 기록 (화면 · 소리 잡기)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<bool>,
    /// macOS 손쉬운 사용 (입력 넣기)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<bool>,
    /// Windows 방화벽이 Tailscale 로 들어오는 연결을 받는다. Tailscale 이 꺼져 있으면 비운다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbound: Option<bool>,
    /// 다른 앱에서 복사한 것을 묻지 않고 읽어도 된다 (클립보드 공유). macOS 가 이 앱에 대해 정해 둔 것이 없으면 비운다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<bool>,
}

/// 잠금 화면 · 관리자 승인 창까지 보고 조작하게 하는 권한 높은 도우미의 상태 (`GetScreenLock`). 처음에는 꺼져 있다
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenLock {
    pub state: ScreenLockState,
    /// 켜면 이 컴퓨터에서 함께 바뀌는 설정. 켜기 전에 스위치 옆에 보인다
    #[serde(default)]
    pub notice: Option<String>,
    /// 켜졌지만 안 되는 것과 그 까닭 (회사 정책이 Ctrl+Alt+Del 을 막았다, 서비스가 답하지 않는다)
    #[serde(default)]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenLockState {
    /// 이 OS · 설치본에는 없다. 스위치를 보이지 않는다
    #[default]
    Unsupported,
    Off,
    On,
    /// 깔린 것이 이 앱보다 옛것(또는 새것)이라 쓰지 않는다. 다시 켜면(`SetScreenLock { on: true }`) 바꾼다
    Outdated,
    /// 깔렸지만 돌지 않는다. 그동안은 사용자 권한 도우미를 쓴다
    Broken,
}

/// 모니터가 없는 컴퓨터에 만드는 가상 화면 (`GetVirtualScreen`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualScreen {
    pub state: VirtualScreenState,
    /// 꽂힌 모니터가 없다. 켜 두는 것이 좋다
    #[serde(default)]
    pub headless: bool,
    /// 우리가 만들어 지금 떠 있는 화면의 번호. 다른 화면이 있어 만들지 않았으면 비운다
    #[serde(default)]
    pub display: Option<u32>,
    /// 켰지만 안 되는 까닭
    #[serde(default)]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualScreenState {
    /// Linux 가 아니거나 systemd 사용자 서비스가 없다
    #[default]
    Unsupported,
    Off,
    /// 켜 두었다. 쓸 화면이 없을 때만 만든다
    On,
}

/// 이 컴퓨터 화면을 보고 있는 상대
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenWatcher {
    pub id: u64,
    pub name: String,
}

/// 같은 Tailscale 계정의 다른 컴퓨터 하나 (`TailnetHosts`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailnetHost {
    /// Tailscale 기기 id (주소가 바뀌어도 그대로다)
    pub node: String,
    /// 그 컴퓨터가 정한 이름. 아직 묻지 못했으면 Tailscale 기기 이름
    pub name: String,
    /// 원격 접속 주소 (`100.80.1.2:6780`)
    pub address: String,
    /// `linux` · `macos` · `windows`
    pub os: String,
    pub state: TailnetHostState,
    /// 그 데몬의 기기 id (`/api/hello`). 아직 모르면 빈 글
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub protocol: Option<(u32, u32)>,
    /// 랜카드 주소를 알아 깨울 수 있다 (`WakeHost`, minor 30)
    #[serde(default)]
    pub wakeable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TailnetHostState {
    /// thuminal 이 돌고 이 컴퓨터를 받아 준다
    Ready,
    /// thuminal 이 돌지만 옛 버전이라 토큰 없이는 붙지 못한다
    Outdated,
    /// thuminal 이 돌지만 이 컴퓨터를 같은 계정으로 확인하지 못했다
    Denied,
    /// 켜져 있지만 답이 없다 (thuminal 이 없거나 원격 접속이 꺼져 있다)
    Silent,
    /// Tailscale 에 연결돼 있지 않다
    Offline,
}

/// 원격 접속을 허락한 기기
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDevice {
    pub id: String,
    pub name: String,
    pub created_at: u64,
    /// 마지막으로 붙은 때 (ms). 붙은 적이 없으면 0
    #[serde(default)]
    pub last_seen: u64,
    /// 지금 붙어 있는 연결 수
    #[serde(default)]
    pub connected: u32,
}

/// 세션 프로세스와 포트 (`ListProcesses`). CPU 는 `ps` 의 %CPU (코어 하나가 100), 메모리는 RSS 바이트
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessReport {
    /// 데몬 자신 (thuminald)
    pub daemon: ProcessInfo,
    /// 셸 pid 가 있는 세션마다 하나 (팀원 세션도 든다)
    pub sessions: Vec<SessionProcesses>,
    /// LISTEN 중인 TCP 포트. 세션 · 워크트리 것 먼저, 그다음 밖. 그 안에서는 포트 번호 차례
    pub ports: Vec<ListenPort>,
    /// 포트가 [`MAX_PORTS`] 개를 넘어 뒤를 잘랐다
    #[serde(default)]
    pub ports_truncated: bool,
    /// 포트를 읽지 못한 까닭 (lsof 가 없다, 시간 초과). 그때 `ports` 는 비어 있다
    #[serde(default)]
    pub ports_error: Option<String>,
}

/// 포트 목록 최대 개수
pub const MAX_PORTS: usize = 200;
/// 세션 하나에 보이는 프로세스 최대 개수 (합계는 모두 센다)
pub const MAX_SESSION_PROCESSES: usize = 200;

/// `Exec` 결과. 출력은 UTF-8 로 읽고(못 읽는 바이트는 바꾼다) 하나마다 [`EXEC_OUTPUT_MAX`] 바이트까지 담는다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ExecResult {
    /// 종료 코드. 신호로 끝났거나 시간이 넘어 멈췄으면 None
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    #[serde(default)]
    pub timed_out: bool,
    /// 출력이 한도를 넘어 뒤를 버렸다
    #[serde(default)]
    pub truncated: bool,
}

/// `Exec` 출력 하나(stdout, stderr)에 담는 최대 바이트
pub const EXEC_OUTPUT_MAX: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionProcesses {
    pub session: SessionId,
    /// 셸 pid
    pub pid: u32,
    /// 셸과 그 자손 합계
    pub cpu: f32,
    pub rss: u64,
    /// 셸부터 자손을 트리 차례(깊이 우선)로. 다른 세션 셸 밑의 것은 그 세션에 든다
    pub processes: Vec<ProcessInfo>,
    /// 프로세스가 [`MAX_SESSION_PROCESSES`] 개를 넘어 뒤를 잘랐다
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: u32,
    /// 세션 셸에서 몇 단계 아래인지 (셸이 0)
    #[serde(default)]
    pub depth: u32,
    pub cpu: f32,
    pub rss: u64,
    /// 명령줄 (길면 자른다)
    pub command: String,
    /// 이 프로세스가 LISTEN 중인 포트
    #[serde(default)]
    pub ports: Vec<u16>,
}

/// 포트를 무엇에 붙였는지
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortVia {
    /// 연 프로세스가 세션 셸의 자손이다
    Tree,
    /// 연 프로세스의 작업 폴더가 워크트리 안이다
    Cwd,
    /// 연 프로세스의 명령줄에 워크트리 경로가 들어 있다
    Command,
    /// 어디에도 붙지 않았다 (이 컴퓨터의 다른 프로그램)
    External,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListenPort {
    pub port: u16,
    /// 받는 주소 (`*`, `127.0.0.1`, `[::1]` …)
    pub address: String,
    pub pid: u32,
    /// 프로세스 이름 (lsof 의 command)
    pub process: String,
    /// 명령줄 (길면 자른다)
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    /// 세션 셸 밑이면 그 세션
    #[serde(default)]
    pub session: Option<SessionId>,
    /// 붙인 워크트리 (세션이면 그 세션의 `worktree` 꼬리표)
    #[serde(default)]
    pub worktree: Option<String>,
    pub via: PortVia,
}

/// 데몬이 에이전트를 띄울 때 쓰는 설정 (`agent-settings.json`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSettings {
    #[serde(default)]
    pub claude: ClaudeSettings,
    /// 별칭 명령으로 고르는 claude 프로파일들. 설정 폴더는 격리하지 않고 `~/.claude` 를 같이 쓴다
    #[serde(default)]
    pub profiles: Vec<ClaudeProfile>,
}

/// claude 프로파일 하나. 실행기가 공통 claude 플래그는 그대로 두고 이 프로파일의 env · args 만 얹는다.
/// 기본 프로파일은 목록에 두지 않는다 (`claude`, `claude --resume` 그대로)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ClaudeProfile {
    /// 프로파일을 가리키는 내부 이름. 실행기 파일 이름(`shell/profiles/<name>`)에 쓴다
    pub name: String,
    /// 새 탭 메뉴 · 설정에 보일 이름. 비면 name
    pub label: String,
    /// 셸에 정의하는 별칭 명령 (예: `qlaude`). 다른 명령처럼 칠 수 있는 이름이며 비면 이 프로파일은 쓸 수 없다
    pub alias: String,
    /// `ANTHROPIC_BASE_URL`
    pub base_url: String,
    /// 기본 모델. 정하면 `ANTHROPIC_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL`, `ANTHROPIC_DEFAULT_*_MODEL` 을 채운다 (env 가 덮는다)
    pub model: String,
    /// `ANTHROPIC_AUTH_TOKEN` 으로 넣을 값. 비면 `auth_token_file` 에서 읽는다
    pub auth_token: String,
    /// `ANTHROPIC_AUTH_TOKEN` 을 읽을 파일. 읽으면 `ANTHROPIC_API_KEY` 를 지운다
    pub auth_token_file: String,
    /// 이 프로파일의 상태줄 명령. 비면 사용자 `settings.json` 의 `statusLine.command`
    pub statusline: String,
    /// 모델 목록을 받을 주소. 비면 `base_url` 에서 추측한다 (`.../anthropic` → `/v1/models` 등)
    pub models_url: String,
    /// 공급자 사용량 조회 주소 (OpenCode Go 는 `.../inference/go/v1/usage`). 비면 OpenCode Go 주소를 추측한다
    pub usage_url: String,
    /// 공급자에서 불러온 모델 목록. 있으면 `modelPicker.replaceBuiltInOptions` 로 기본 4종 대신 이 목록만 `/model` 에 띄운다
    pub models: Vec<ClaudeProfileModel>,
    /// 추가 환경 변수 (KEY → VALUE). 모델 env 뒤에 덮어쓴다
    pub env: BTreeMap<String, String>,
    /// claude 에 넘길 추가 인자 (예: `--mcp-config`, …)
    pub args: Vec<String>,
}

/// 프로파일이 공급자에서 불러온 모델 하나 (`/model` 목록 줄)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ClaudeProfileModel {
    /// 공급자에 보내는 모델 id
    pub id: String,
    /// 화면에 보일 이름. 비면 id
    pub name: String,
    /// 짧은 설명
    pub description: String,
}

/// 프로파일 내부 이름으로 쓸 수 있는지. 파일 이름이 되므로 글자를 좁힌다
pub fn valid_profile_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 프로파일 별칭 명령으로 쓸 수 있는지. 셸 함수 이름이 되므로 숫자로 시작할 수 없고 `claude` · `agy` 는 가로채지 않는다
pub fn valid_profile_alias(s: &str) -> bool {
    valid_profile_name(s) && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && s != "claude" && s != "agy"
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClaudeSettings {
    /// `--dangerously-skip-permissions` 를 붙인다 (기본 켬)
    pub skip_permissions: bool,
    /// 에이전트 팀을 켜고, 팀원을 리더 칸에 딸린 thuminal 터미널로 연다 (기본 켬)
    pub teams: bool,
    /// thuminal claude 플러그인에서 끈 스킬 이름들. 없는 이름은 켜진 것이다 (새 스킬은 처음에 켜져 있다)
    pub disabled_skills: Vec<String>,
    /// claude 새 세션을 구조화 채팅(`stream-json`)으로 띄운다 (기본 켬, minor 24). 끄면 지금처럼 터미널 TUI 로 돈다
    pub structured: bool,
}

impl Default for ClaudeSettings {
    fn default() -> Self {
        Self { skip_permissions: true, teams: true, disabled_skills: Vec::new(), structured: true }
    }
}

/// thuminal claude 플러그인의 스킬 하나 (`skills/<name>/SKILL.md`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSkill {
    pub name: String,
    /// SKILL.md 머리의 description
    #[serde(default)]
    pub description: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_stable() {
        let m = ClientMessage::Request { id: 3, request: Request::Attach { session: SessionId(2), snapshot: SnapshotFormat::Vt } };
        assert_eq!(
            serde_json::to_string(&m).unwrap(),
            r#"{"kind":"request","id":3,"request":{"type":"attach","session":2,"snapshot":"vt"}}"#
        );
        let r = ServerMessage::Response { id: 3, result: ResponseResult::Err(ErrorBody { code: ErrorCode::NotFound, message: "x".into() }) };
        let s = serde_json::to_string(&r).unwrap();
        assert_eq!(s, r#"{"kind":"response","id":3,"err":{"code":"not_found","message":"x"}}"#);
        assert_eq!(serde_json::from_str::<ServerMessage>(&s).unwrap(), r);
    }

    #[test]
    fn new_fields_default_when_missing() {
        // 예전 클라이언트가 보내는 모양도 그대로 받는다
        let r: Request = serde_json::from_str(r#"{"type":"report_agent","session":1,"kind":"claude","event":"Stop"}"#).unwrap();
        assert!(matches!(r, Request::ReportAgent { prompt: None, notification_type: None, .. }));
        let r: Request = serde_json::from_str(r#"{"type":"remove_worktree","repo":"a","path":"/p","force":true,"delete_branch":true}"#).unwrap();
        assert!(matches!(r, Request::RemoveWorktree { force: true, force_branch: false, .. }));
        let a: AgentInfo = serde_json::from_str(r#"{"kind":"claude","session_id":null,"transcript":null,"state":"idle","updated_at":1}"#).unwrap();
        assert_eq!((a.prompt, a.turn_ended_at), (None, None));
        let e = Event::SessionNotification { session: SessionId(3), title: "t".into(), body: "b".into() };
        assert_eq!(serde_json::to_string(&e).unwrap(), r#"{"type":"session_notification","session":3,"title":"t","body":"b"}"#);
    }

    #[test]
    fn clips_text_by_chars() {
        assert_eq!(clip_text("  hi  ", 5).as_deref(), Some("hi"));
        assert_eq!(clip_text("   ", 5), None);
        assert_eq!(clip_text("가나다라마바", 3).as_deref(), Some("가나다…"));
        assert_eq!(clip_text("abc", 3).as_deref(), Some("abc"));
    }
}

#[cfg(test)]
mod chat_draft_tests {
    use super::*;

    /// 데몬은 세션 번호를 키로 `chat-drafts.json` 에 쓴다. 다시 읽을 수 있어야 한다
    #[test]
    fn drafts_file_roundtrips() {
        let mut all = BTreeMap::new();
        all.insert(SessionId(7), ChatDraft { text: "쓰다 만 글 [Image #1]".into(), images: vec![ChatDraftImage { path: "/tmp/a.png".into(), n: Some(1) }], updated_at: 5, origin: "x".into() });
        let back: BTreeMap<SessionId, ChatDraft> = serde_json::from_slice(&serde_json::to_vec(&all).unwrap()).unwrap();
        assert_eq!(back, all);
    }
}
