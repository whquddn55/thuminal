//! thuminal 데몬과 클라이언트(앱, CLI) 사이의 약속.
//!
//! 이 크레이트는 입출력을 하지 않는다. 메시지 모양, 프레임 인코딩, 버전 규칙,
//! 데이터 폴더 위치만 정한다. 그래서 어떤 언어로 클라이언트를 만들어도 이 문서와
//! 타입만 맞추면 데몬에 붙을 수 있다.

pub mod clipboard;
pub mod filename;
pub mod frame;
pub mod layout;
pub mod media;
pub mod message;
pub mod paths;
pub mod screen_service;
pub mod tickets;
pub mod transfer;

pub use clipboard::*;
pub use frame::{Frame, FrameError, FrameKind};
pub use layout::*;
pub use message::*;
pub use tickets::*;
pub use transfer::*;

/// 주 버전이 다르면 서로 붙지 않는다. 소켓 이름에도 들어간다.
pub const PROTOCOL_MAJOR: u32 = 1;
/// 데몬 빌드 id: 데몬 동작을 정하는 소스의 해시 (build.rs). 앱은 떠 있는 데몬의 id 가 이것과 다를 때만 데몬을 다시 시작한다
pub const DAEMON_BUILD: &str = env!("THUMINAL_DAEMON_BUILD");
/// 부 버전은 하위 호환으로 늘린다 (필드 추가 등).
/// 16: 데몬이 agy(Antigravity CLI) 대화 기록도 `agent_chat` 으로 읽어 준다 (요청 모양은 같다)
/// 17: 붙인 파일(그림 말고)을 데몬 임시 폴더에 쓰는 `save_paste_file` 요청
/// 18: claude 프로파일 (`AgentSettings.profiles`, `AgentInfo.profile`, `ReportAgent.profile`)
/// 19: 프로파일 공급자 모델 목록 (`claude_profile_models` 요청)
/// 20: 대화 기록 이어 읽기 검증용 `stamp` (`AgentChat` 요청 · 응답)
/// 21: 프로파일 공급자 사용량 조회 주소 (`ClaudeProfile.usage_url`)
/// 22: 저장소별 티켓 보드 (`ticket` 요청, `TicketsChanged` 이벤트)
/// 23: 대화 조각(`ChatItem` 의 assistant · thinking · tool_use)에 응답별 출력 토큰 수(`output_tokens`, 대화 보기 tok/s)
/// 24: claude 구조화 채팅 세션 (`SessionInfo.structured`, `CreateSession.structured`, `AgentInfo.permission_mode`,
///     `ChatSend` · `ChatAnswer` · `ChatControl` 요청, `ChatControl` 응답, `AgentChatPatch` 이벤트, `AgentChat.seq` · `structured` · `pending`)
/// 25: 화면이 보고 있는 세션(`SetWatching` 요청). 폰 알림은 이 세션은 보내지 않는다
/// 26: 커밋한 변경 견주기(`GitCompare` 요청, `GitDiff.committed`), 시킬 말과 함께 띄우기(`Spawn.prompt`),
///     본 때 · 일한 때(`SessionInfo.seen_at` · `worked_at`), 워크트리가 바뀐 때(`WorktreeInfo.changed_at`)
/// 27: 같은 Tailscale 계정 컴퓨터 자동 등록 (`TailnetHosts` 요청, `TailnetHostsChanged` 이벤트, `/api/hello` · `/api/peers`).
///     같은 계정 기기는 토큰 없이 붙는다. `BrowserProxy` 응답의 `ticket`, `RemoteStatus` 의 `tailnet_error` · `decided`
/// 28: 원격 제어 (`OpenScreen` · `GetScreen` · `SetScreen` · `KickScreen` 요청, `ScreenWatchersChanged` 이벤트.
///     도우미와 데몬 사이: `ScreenHost` · `ScreenListening` · `ScreenWatchers` 요청, `ScreenAdmit` · `ScreenKick` 이벤트)
/// 29: 컴퓨터끼리 클립보드 공유 ([`clipboard`]. `GetClipboard` · `ListClips` 등 요청, `ClipboardChanged` · `ClipProgress` 이벤트,
///     데몬끼리 `SyncClips` · `/api/clip/<해시>`)
/// 30: 잠든 컴퓨터 깨우기 (`WakeHost` 요청, `TailnetHost.wakeable`, `/api/hello` 의 `cards`, `/api/wake`)
/// 31: 잠금 화면 · 관리자 승인 창까지 제어하기 (`GetScreenLock` · `SetScreenLock` 요청, `ScreenQuit` 이벤트)
/// 32: 원격 제어에 필요한 OS 권한 (`ScreenAccess` 요청)
/// 33: 다른 컴퓨터에서 앱 업데이트하기 (`UpdateApp` · `GetAppUpdate` · `AppHere` · `AppUpdateProgress` 요청, `AppUpdateWanted` ·
///     `AppUpdateChanged` 이벤트), Windows 방화벽 허용 묻기 (`ScreenGrant::Inbound`)
/// 34: 백그라운드 작업의 종류(`AgentInfo.background`: 서브에이전트 · 명령), 묻는 서브에이전트(`AgentInfo.asking_agent`),
///     훅 알림에 서브에이전트 id · claude 프로세스 번호 · 백그라운드 작업 목록 (`ReportAgent.agent_id` · `pid` · `background`, `Launch`)
/// 35: 모니터가 없을 때 쓸 가상 화면 (`GetVirtualScreen` · `SetVirtualScreen` 요청)
/// 36: 원격 제어로 더한 가상 모니터 (`RemoveScreenMonitors` 요청, `ScreenStatus.monitors`. 도우미와 데몬 사이: `ScreenMonitors` 요청,
///     `ScreenRemoveMonitors` 이벤트)
/// 37: 컴퓨터 · 폰끼리 파일 보내기 ([`transfer`]. `ListTransfers` · `SendFiles` · `ControlTransfer` · `BrowseFolder` 요청,
///     `TransferChanged` · `TransferRemoved` 이벤트, `/api/transfer`)
pub const PROTOCOL_MINOR: u32 = 37;
/// 더한 가상 모니터 지우기(`remove_screen_monitors` 요청) 부터
pub const SCREEN_MONITORS_PROTOCOL_MINOR: u32 = 36;
/// 파일 보내기(`send_files` 요청, `/api/transfer`) 부터
pub const TRANSFER_PROTOCOL_MINOR: u32 = 37;
/// 가상 화면(`get_virtual_screen` · `set_virtual_screen` 요청) 부터
pub const VIRTUAL_SCREEN_PROTOCOL_MINOR: u32 = 35;
/// 앱 업데이트 부탁하기(`update_app` 요청)와 방화벽 허용 묻기 부터
pub const APP_UPDATE_PROTOCOL_MINOR: u32 = 33;
/// 원격 제어에 필요한 OS 권한 보기 · 묻기(`screen_access` 요청) 부터
pub const ACCESS_PROTOCOL_MINOR: u32 = 32;
/// 잠금 화면까지 제어하기(`get_screen_lock` · `set_screen_lock` 요청) 부터
pub const SCREEN_LOCK_PROTOCOL_MINOR: u32 = 31;
/// 잠든 컴퓨터 깨우기(`wake_host` 요청, `/api/wake`) 부터
pub const WAKE_PROTOCOL_MINOR: u32 = 30;
/// 구조화 claude 채팅 요청 부터 (`ChatSend` · `ChatAnswer` · `ChatControl` · `AgentChatPatch`)
pub const STRUCTURED_CHAT_PROTOCOL_MINOR: u32 = 24;
/// ClaudeProfileModels 요청(프로파일 공급자 모델 목록) 부터
pub const CLAUDE_PROFILE_MODELS_PROTOCOL_MINOR: u32 = 19;
/// 저장소별 티켓 보드 (`ticket` 요청, `TicketsChanged` 이벤트) 부터
pub const TICKETS_PROTOCOL_MINOR: u32 = 22;
/// 화면이 보고 있는 세션(`set_watching` 요청, 폰 알림 거르기) 부터
pub const WATCHING_PROTOCOL_MINOR: u32 = 25;
/// 커밋한 변경 견주기(`git_compare` 요청, `git_diff` 의 `committed`)와 `Spawn.prompt` 부터
pub const COMPARE_PROTOCOL_MINOR: u32 = 26;
/// thuminal 클라이언트(앱 · 데몬 · 폰 · 웹 화면)가 원격 접속 요청에 붙이는 HTTP 머리. 값은 클라이언트 종류다.
/// 웹 페이지는 다른 주소로 이 머리를 보내지 못해, 토큰 없는 요청이 우리 것인지 이것으로 가른다
pub const CLIENT_HEADER: &str = "x-thuminal-client";
/// 같은 Tailscale 계정 컴퓨터 목록(`tailnet_hosts` 요청)과 토큰 없는 접속 부터
pub const TAILNET_PROTOCOL_MINOR: u32 = 27;
/// 원격 제어(`open_screen` 요청) 부터
pub const SCREEN_PROTOCOL_MINOR: u32 = 28;
/// 클립보드 공유 부터
pub const CLIPBOARD_PROTOCOL_MINOR: u32 = 29;
