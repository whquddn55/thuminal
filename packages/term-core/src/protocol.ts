// 데몬 프로토콜 타입의 TypeScript 쪽 모양.
// 원본은 crates/thuminal-protocol/src/message.rs 다. 바꾸면 같이 바꾼다.

export type SessionId = number;

export type SnapshotFormat = "native" | "vt";
export type ScreenFormat = "plain" | "vt";

export type SessionState = { state: "running" } | { state: "exited"; code: number | null };

export interface SessionInfo {
  id: SessionId;
  title: string;
  cwd: string;
  command: string[];
  cols: number;
  rows: number;
  pid: number | null;
  state: SessionState;
  created_at: number;
  last_output_at: number;
  attached: number;
  labels: Record<string, string>;
  /** 이 세션 안에서 도는 에이전트 (훅이 알려 준다) */
  agent: AgentInfo | null;
  /** 데몬이 다시 뜨며 되살린 세션이면 이전 번호 */
  restored_from: SessionId | null;
  /** 마지막 BEL 때 (ms, 없으면 0). 세션마다 1초에 한 번까지만 바뀐다 */
  bell_at: number;
  /** claude 를 터미널 TUI 대신 `--print --output-format stream-json` 구조화 채팅으로 띄운 세션 (부 버전 24. 옛 데몬은 보내지 않는다) */
  structured?: boolean;
  /** 어느 화면에서든 마지막으로 본 때 (ms, 부 버전 26) */
  seen_at?: number;
  /** 마지막으로 일한 때의 바탕 값 (ms, 부 버전 26). 읽을 때는 화면의 `lastWorked` 를 쓴다 */
  worked_at?: number;
  /** 에이전트에게 마지막으로 시킨 말. 데몬을 다시 시작해 대화를 이어 붙여도 남는다 (부 버전 26) */
  last_prompt?: string | null;
  /** 끝난 구조화 세션에서 이어 갈 수 있는 대화 번호. 이어 갈 수 없거나 옛 데몬이면 없다 */
  resume_id?: string | null;
}

export type AgentState = "idle" | "working" | "needs_attention" | "failed";

/**
 * 에이전트가 백그라운드로 돌려 둔 작업의 종류.
 * - agent: 서브에이전트 · 워크플로. 끝나면 에이전트가 저절로 이어서 일하므로 턴이 끝났어도 아직 일하는 중이다
 * - shell: 셸 명령 · Monitor. 개발 서버처럼 끝나지 않기도 하므로 턴이 끝났으면 답은 끝난 것이다
 */
export type BackgroundKind = "agent" | "shell";

export interface BackgroundTask {
  id: string;
  kind: BackgroundKind;
  /** 무엇을 하는지 (설명, 없으면 명령) */
  label?: string | null;
}

export interface AgentInfo {
  kind: string;
  /** claude 프로파일 이름. 기본 claude 이면 null */
  profile?: string | null;
  session_id: string | null;
  transcript: string | null;
  state: AgentState;
  /** 상태가 마지막으로 바뀐 때 (ms) */
  updated_at: number;
  /** 마지막 사용자 프롬프트 (200자까지) */
  prompt: string | null;
  /** 마지막 답 (Stop 의 last_assistant_message, 200자까지) */
  last_assistant_message: string | null;
  /** 지금 쓰는(또는 막 쓴) 도구. 턴이 끝나면 비운다 */
  tool_name: string | null;
  model: string | null;
  /** 턴이 Stop 으로 끝난 때 (ms). 있고 state 가 idle 이면 "끝남", 없이 idle 이면 막 시작해 기다리는 중 */
  turn_ended_at: number | null;
  /** 에이전트가 도는 폴더 (훅의 cwd). 셸이 알린 폴더와 다를 수 있다 */
  cwd?: string | null;
  /** 사용자가 Esc · ⌃C 로 턴을 멈췄다 (데몬이 추론한다). 다음 프롬프트에서 지운다 */
  interrupted?: boolean;
  /** 이 대화 기록에서 사용자가 붙여 보낸 그림 수 (데몬이 센다. 기록이 바뀌면 0 부터). 보내기 전 그림도 더한 수 */
  image_count?: number;
  /** image_count 가운데 입력창에 붙였지만 아직 보내지 않은 그림 수 */
  draft_images?: number;
  /** 에이전트가 백그라운드로 돌려 두고 아직 끝나지 않은 작업 수 */
  background_tasks?: number;
  /** 그 작업들. 비었으면 오지 않고, 옛 데몬(부 버전 34 전)은 수(`background_tasks`)만 준다 */
  background?: BackgroundTask[];
  /** 사용자를 부르는 것이 본체가 아니라 서브에이전트이면 그 id (부 버전 34) */
  asking_agent?: string | null;
  /** 이 에이전트가 부른 도구 수 (PreToolUse 수). 새 세션이면 0 부터 */
  tool_count?: number;
  /** 도구가 마지막으로 실패한 때 (ms) */
  tool_failed_at?: number | null;
  /** 모델 · 생각 강도 · 컨텍스트 · 사용량 (claude 상태 줄 명령이 알린다. thuminal 실행기로 실행한 claude 만) */
  usage?: AgentUsage | null;
  /** 대화를 요약(compact)하는 중이면 시작한 때 (ms). claude 는 요약이 끝날 때까지 기록에 아무것도 쓰지 않는다 */
  compacting_since?: number | null;
  /** 지금 권한 모드 (default · acceptEdits · plan · auto · bypassPermissions). 구조화 세션이 받는다 (부 버전 24) */
  permission_mode?: string | null;
}

/** claude 가 상태 줄 명령에 넘겨 주는 값에서 뽑은 것. 모르는 값은 null */
export interface AgentUsage {
  model_id?: string | null;
  /** Fable 5.2 */
  model_name?: string | null;
  effort?: string | null;
  /** 마지막 요청이 쓴 컨텍스트 토큰 수 */
  context_tokens?: number | null;
  context_size?: number | null;
  /** 컨텍스트를 쓴 비율 (%) */
  context_pct?: number | null;
  /** 5시간 한도를 쓴 비율 (%)과 다시 차는 때 (유닉스 시간 초) */
  five_hour_pct?: number | null;
  five_hour_resets?: number | null;
  seven_day_pct?: number | null;
  seven_day_resets?: number | null;
  /** 사용 금액 한도 (Enterprise 등). 쓴 비율 (%, 넘기면 100 초과)과 다시 차는 때 */
  spend_pct?: number | null;
  spend_resets?: number | null;
  /** 이번 기간에 쓴 금액과 한도 (USD 센트) */
  spend_used_cents?: number | null;
  spend_limit_cents?: number | null;
  /** daily · weekly · monthly */
  spend_period?: string | null;
  /** 로그인한 계정 (이메일) */
  account?: string | null;
}

/** 에이전트 대화 기록에서 사용자가 붙여 보낸 그림 하나 (`agent_images` 요청) */
export interface AgentImage {
  /** 기록 안 자리. 그림을 받을 때 쓴다 */
  id: string;
  /** 대화에 `[Image #N]` 으로 남은 번호 */
  n: number;
  media_type: string;
  /** 원본 크기 (px). 모르면 0 */
  width: number;
  height: number;
  bytes: number;
  /** 보낸 때 (ms, 모르면 0). 보내기 전 그림이면 붙인 때 */
  at: number;
  /** 입력창에 붙였지만 아직 보내지 않은 그림 */
  pending?: boolean;
}

export interface CreateSession {
  command?: string[];
  cwd?: string | null;
  env?: Record<string, string>;
  cols: number;
  rows: number;
  labels?: Record<string, string>;
  /** claude 를 구조화 채팅(stream-json)으로 띄울지 (부 버전 24). 없으면 `agent-settings.json` 설정을 따르고 false 면 TUI */
  structured?: boolean | null;
}

export interface RepoInfo {
  id: string;
  name: string;
  path: string;
  /** 이 프로젝트의 워크트리 그룹, 사이드바 차례. 데몬 부 버전 `WORKTREE_GROUPS_PROTOCOL_MINOR` 부터 늘 들어 있다 (옛 데몬은 없다) */
  groups?: WorktreeGroup[];
}

/** 한 프로젝트 안의 워크트리 그룹 (크롬 탭 그룹처럼 이름 · 색을 붙여 고른 워크트리끼리 묶는다) */
export interface WorktreeGroup {
  /** `set_worktree_groups` 에 빈 글로 주면 데몬이 새 id 를 붙인다 */
  id: string;
  name: string;
  /** 색 이름 (`blue` 등, ui `worktree-groups.ts`). 데몬은 뜻을 모른다 */
  color: string;
}

/** 기본 워크스페이스의 id. 지울 수 없고, 다른 워크스페이스에 넣지 않은 프로젝트가 여기 든다 */
export const DEFAULT_GROUP = "default";

/**
 * 사이드바 워크스페이스: 프로젝트(저장소) 묶음. 목록 차례가 사이드바 차례다.
 * (`WorkspaceId` 는 워크트리 경로·floating·other 를 뜻하므로 묶음은 코드에서 `group` 이라 부른다)
 */
export interface RepoGroup {
  /** 기본은 `DEFAULT_GROUP`. `set_groups` 에 빈 글로 주면 데몬이 새 id 를 붙인다 */
  id: string;
  name: string;
  /** 든 프로젝트(저장소 id), 사이드바 차례 */
  repos: string[];
}

/** 저장소 안에서 찾은 아이콘 그림 (`repo_icon` 요청) */
export interface RepoIcon {
  /** `image/png` 또는 `image/webp` */
  mime: string;
  /** 파일 내용 base64 */
  data: string;
  /** 저장소 기준 상대 경로 */
  file: string;
}

export interface WorktreeInfo {
  repo: string;
  path: string;
  branch: string | null;
  head: string;
  is_main: boolean;
  /** 사용자가 붙인 이름 */
  name: string | null;
  pinned: boolean;
  /** 부모 워크트리 경로 (하위 워크트리면) */
  parent?: string | null;
  /** 든 워크트리 그룹 id (`RepoInfo.groups`). 하위 워크트리는 화면이 맨 위 부모의 그룹을 따른다 */
  group?: string | null;
  /** 마지막으로 커밋하거나 브랜치를 옮긴 때 (ms, 모르면 0. 부 버전 26) */
  changed_at?: number;
}

export type ChangeKind = "added" | "modified" | "deleted" | "renamed" | "copied" | "type_changed" | "untracked" | "conflicted";

/** 워크트리 브랜치가 기준 브랜치보다 앞선 것 (`git_compare`). 커밋하지 않은 변경은 `GitStatus` 가 준다 */
export interface BranchCompare {
  /** 견준 브랜치 (`main`, `origin/main`). 견줄 브랜치가 없으면 null */
  base: string | null;
  /** 앞선 커밋 수 (`commits` 는 최근 것부터 일부만 담는다) */
  ahead: number;
  commits: { id: string; title: string; at: number }[];
  /** 갈라진 뒤 커밋으로 바뀐 파일. 줄 수는 바이너리면 null */
  files: { path: string; kind: ChangeKind; added: number | null; removed: number | null }[];
}

export interface FileChange {
  path: string;
  orig_path: string | null;
  staged: ChangeKind | null;
  unstaged: ChangeKind | null;
}

export interface GitStatus {
  branch: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  files: FileChange[];
}

export interface BranchList {
  local: string[];
  remote: string[];
  current: string | null;
  default: string | null;
}

export interface DirEntry {
  name: string;
  is_dir: boolean;
  /** git 이 무시하는 파일 */
  ignored: boolean;
}

/** 파일 내용 찾기 결과 한 줄 */
export interface SearchHit {
  path: string;
  /** 1 부터 */
  line: number;
  text: string;
}

/** 파일 하나의 바뀐 줄 수. 바이너리면 null */
export interface LineCount {
  path: string;
  staged: boolean;
  added: number | null;
  removed: number | null;
}

export interface FileContent {
  text: string | null;
  binary: boolean;
  truncated: boolean;
  size: number;
  /** 마지막으로 바뀐 때 (유닉스 밀리초). 고쳐 쓸 때 그사이 바뀌었는지 본다. 옛 데몬은 보내지 않는다 */
  modified?: number | null;
}

/** 데몬 프로토콜 부 판이 이 값 이상이어야 파일 쓰기(`write_file`) · 바이트 읽기(`read_file_bytes`)가 된다 */
export const FILES_PROTOCOL_MINOR = 5;

/** 데몬 프로토콜 부 판이 이 값 이상이어야 원격 기기용 브라우저 칸 대리(`browser_proxy`)가 된다 */
export const BROWSER_PROXY_PROTOCOL_MINOR = 6;

/** 데몬 프로토콜 부 판이 이 값 이상이어야 프로세스 · 포트 읽기(`list_processes`) · 멈추기(`stop_process`)가 된다 */
export const PROCESSES_PROTOCOL_MINOR = 6;

/** 데몬 프로토콜 부 판이 이 값 이상이어야 파일 칸이 워크트리 밖 파일을 절대 경로로 읽고 쓴다 */
export const OUTSIDE_FILES_PROTOCOL_MINOR = 9;
/** 이 부 버전부터 데몬이 에이전트 대화 기록을 대화 조각으로 읽어 준다 (`agent_chat`, `agent_chat_changed`) */
export const AGENT_CHAT_PROTOCOL_MINOR = 12;
/**
 * 이 부 버전부터 데몬이 지난 대화 목록(`agent_sessions`)과 스킬 · 사용자 명령 목록(`claude_commands`)을 준다.
 * 이보다 옛 데몬은 모르는 요청을 받으면 연결을 끊으므로 보내지 않는다
 */
export const CHAT_LISTS_PROTOCOL_MINOR = 13;
/** 이 부 버전부터 데몬이 대화 보기 입력창에 쓰다 만 글을 들고 기기들에 알린다 (`get_chat_draft` · `set_chat_draft` · `chat_draft_changed`) */
export const CHAT_DRAFT_PROTOCOL_MINOR = 14;
/** 붙인 파일(그림 말고)을 데몬 임시 폴더에 쓰는 `save_paste_file` 부터 */
export const PASTE_FILE_PROTOCOL_MINOR = 17;

/** 대화 보기 입력창에 쓰다 만 글 (세션마다 하나, 데몬이 든다). 원본 터미널(claude 입력창)과는 따로다 */
export interface ChatDraftWire {
  text: string;
  /** 붙인 그림: 데몬 쪽 임시 파일 경로와 `[Image #N]` 번호 */
  images: { path: string; n?: number | null }[];
  /** 마지막으로 고친 때 (ms). 더 옛 글은 데몬이 받지 않는다 */
  updated_at: number;
  /** 고친 화면 (제 고침을 알림으로 다시 받았을 때 거른다) */
  origin: string;
}

/** 이 부 버전부터 데몬이 명령 한 줄을 PTY 없이 실행해 출력과 종료 코드를 돌려준다 (`exec`, `thuminal run`) */
export const EXEC_PROTOCOL_MINOR = 15;

/**
 * 이 부 버전부터 데몬이 agy(Antigravity CLI, `AgentInfo.kind` 가 `"agy"`) 대화 기록도 `agent_chat` 으로 읽어 준다.
 * 옛 데몬은 agy 기록을 claude 기록으로 읽어 빈 대화를 주므로 agy 칸은 원본으로만 본다
 */
export const AGY_CHAT_PROTOCOL_MINOR = 16;
/** 이 부 버전부터 데몬이 `AgentChat` 응답에 기록 지문(`stamp`)을 실어 보내고, 이어 읽을 때 그것으로 기록이 다시 쓰였는지 본다 */
export const CHAT_STAMP_PROTOCOL_MINOR = 20;

/** 이 부 버전부터 데몬이 claude 프로파일 (`AgentSettings.profiles`, `AgentInfo.profile`)을 지원한다 */
export const CLAUDE_PROFILES_PROTOCOL_MINOR = 18;
/** 이 부 버전부터 데몬이 프로파일 공급자의 모델 목록을 불러 준다 (`claude_profile_models`) */
export const CLAUDE_PROFILE_MODELS_PROTOCOL_MINOR = 19;
/** 이 부 버전부터 데몬이 프로파일 공급자 사용량 조회 주소(`ClaudeProfile.usage_url`)를 실행기에 넘긴다 */
export const CLAUDE_PROFILE_USAGE_PROTOCOL_MINOR = 21;

/** 데몬 프로토콜 부 판이 이 값 이상이어야 claude 구조화 채팅(`chat_send` · `chat_answer` · `chat_control` · `agent_chat_patch`)이 된다 */
export const STRUCTURED_CHAT_PROTOCOL_MINOR = 24;

/** 데몬 프로토콜 부 판이 이 값 이상이어야 화면이 보고 있는 세션(`set_watching`)을 알려 폰 알림에서 거른다 */
export const WATCHING_PROTOCOL_MINOR = 25;

/** 데몬 프로토콜 부 버전이 이 값 이상이어야 커밋한 변경 견주기(`git_compare`, `git_diff` 의 `committed`)와 시킬 말과 함께 실행하기(`Spawn.prompt`)가 된다 */
export const COMPARE_PROTOCOL_MINOR = 26;
/** 데몬 프로토콜 부 버전이 이 값 이상이어야 원격 제어(`open_screen` · `get_screen` · `set_screen` · `kick_screen`)가 된다 */
export const SCREEN_PROTOCOL_MINOR = 28;
/** 데몬 프로토콜 부 버전이 이 값 이상이어야 컴퓨터끼리 클립보드 공유(`get_clipboard` · `list_clips` …)가 된다 */
export const CLIPBOARD_PROTOCOL_MINOR = 29;
/** 데몬 프로토콜 부 버전이 이 값 이상이어야 파일 보내기(`list_transfers` · `send_files` · `control_transfer` · `browse_folder`)가 된다 */
export const TRANSFER_PROTOCOL_MINOR = 37;
/** 데몬 프로토콜 부 버전이 이 값 이상이어야 원격 제어에 필요한 OS 권한을 보고 묻는다 (`screen_access`) */
export const ACCESS_PROTOCOL_MINOR = 32;
/** 데몬 프로토콜 부 버전이 이 값 이상이어야 잠금 화면까지 제어하기(`get_screen_lock` · `set_screen_lock`)가 된다 */
export const SCREEN_LOCK_PROTOCOL_MINOR = 31;
/** 데몬 프로토콜 부 버전이 이 값 이상이어야 모니터가 없을 때 쓸 가상 화면(`get_virtual_screen` · `set_virtual_screen`)을 켜고 끈다 */
export const VIRTUAL_SCREEN_PROTOCOL_MINOR = 35;
/** 데몬 프로토콜 부 버전이 이 값 이상이어야 다른 컴퓨터가 더한 가상 모니터를 지운다 (`remove_screen_monitors`, `ScreenStatus.monitors`) */
export const SCREEN_MONITORS_PROTOCOL_MINOR = 36;
/** 데몬이 글 · 키를 틈을 두고 끝까지 넣어 주는(`send_keys`) 부 버전 */
export const KEYS_PROTOCOL_MINOR = 26;
/** 앱 원격 업데이트(`update_app`)와 Windows 방화벽 허용 묻기(`screen_access` 의 `inbound`)를 아는 데몬 */
export const APP_UPDATE_PROTOCOL_MINOR = 33;

/** `send_keys` 의 한 걸음: 글을 넣고 다음 것까지 `wait_ms` 만큼 기다린다 */
export interface KeyStep {
  text: string;
  wait_ms?: number;
}

/** `exec` 결과 (Rust `ExecResult`). 출력은 하나마다 4MB 까지 */
export interface ExecResult {
  /** 신호로 끝났거나 시간이 넘어 멈췄으면 null */
  code: number | null;
  stdout: string;
  stderr: string;
  timed_out: boolean;
  truncated: boolean;
}

/** 데몬 프로토콜 부 판이 이 값 이상이어야 `stop_process` 의 강제 종료(`force`, SIGKILL)가 된다 */
export const FORCE_STOP_PROTOCOL_MINOR = 10;

/** 데몬 프로토콜 부 판이 이 값 이상이어야 워크트리 그룹(`set_worktree_groups`, `update_worktree` 의 `group`)이 된다 */
export const WORKTREE_GROUPS_PROTOCOL_MINOR = 11;

// ---- 리소스 관리자 (세션 프로세스와 LISTEN 포트, `list_processes`) ----

/** 프로세스 하나. cpu 는 ps 의 %CPU (코어 하나가 100), rss 는 바이트 */
export interface ProcessInfo {
  pid: number;
  ppid: number;
  /** 세션 셸에서 몇 단계 아래인지 (셸이 0) */
  depth: number;
  cpu: number;
  rss: number;
  /** 명령줄 (길면 자른다) */
  command: string;
  /** 이 프로세스가 LISTEN 중인 포트 */
  ports: number[];
}

export interface SessionProcesses {
  session: SessionId;
  /** 셸 pid */
  pid: number;
  /** 셸과 그 자손 합계 */
  cpu: number;
  rss: number;
  /** 셸부터 자손을 트리 차례로 */
  processes: ProcessInfo[];
  truncated: boolean;
}

/** 포트를 붙인 근거: 세션 셸 자손, 작업 폴더가 워크트리 안, 명령줄에 워크트리 경로, 어디에도 없음 */
export type PortVia = "tree" | "cwd" | "command" | "external";

export interface ListenPort {
  port: number;
  /** 받는 주소 (`*`, `127.0.0.1`, `[::1]` …) */
  address: string;
  pid: number;
  /** 프로세스 이름 */
  process: string;
  command: string;
  cwd: string | null;
  /** 세션 셸 밑이면 그 세션 */
  session: SessionId | null;
  /** 붙인 워크트리 */
  worktree: string | null;
  via: PortVia;
}

export interface ProcessReport {
  /** 데몬 자신 (thuminald) */
  daemon: ProcessInfo;
  sessions: SessionProcesses[];
  /** 세션 · 워크트리 것 먼저, 그다음 밖. 그 안에서는 포트 번호 차례 */
  ports: ListenPort[];
  ports_truncated: boolean;
  /** 포트를 읽지 못한 까닭 */
  ports_error: string | null;
}
/**
 * 에이전트 대화 기록 한 조각 (`agent_chat` 요청). 대화 보기가 이것만으로 그린다.
 * 도구 호출(`tool_use`)과 결과(`tool_result`)는 같은 `id`(도구 호출 id)로 짝짓는다
 */
export type ChatItem =
  /** 사용자가 보낸 글. images 는 같이 붙인 그림 id (`agentImage` 로 받는다) */
  | { type: "user"; id: string; at: number; text: string; images?: string[]; /** 기록에서 이 글의 앞 줄. 같은 앞 줄의 사용자 글이 뒤에 또 오면 앞의 것부터는 버려진 갈래다 */ parent?: string | null }
  | { type: "assistant"; id: string; at: number; text: string; /** 이 줄을 만든 응답의 출력 토큰 수 (부 버전 23부터, 옛 데몬은 보내지 않는다) */ output_tokens?: number }
  | { type: "thinking"; id: string; at: number; text: string; /** 이 줄을 만든 응답의 출력 토큰 수 */ output_tokens?: number }
  | { type: "tool_use"; id: string; at: number; name: string; input: unknown; /** 이 줄을 만든 응답의 출력 토큰 수 */ output_tokens?: number }
  | { type: "tool_result"; id: string; at: number; text: string; is_error?: boolean; truncated?: boolean; /** 결과에 든 그림 id (`agent_image` 에 쓴다) */ images?: string[] }
  /** kind: command(슬래시 명령) · command_output · compact · interrupted · error · info · turn(턴에 걸린 ms) · teammate(팀원이 보낸 글: 첫 줄 이름, 나머지 내용) */
  | { type: "notice"; id: string; at: number; kind: string; text: string };

/** claude 가 고를 수 있는 모델 하나 (`claude_models`). claude 의 `/model` 창에 뜨는 줄과 같다 */
export interface ClaudeModel {
  /** `/model` 에 붙일 값 (default, opus, claude-opus-4-8 …) */
  value: string;
  /** 화면 이름 (Opus 5.5) */
  label: string;
  description?: string;
  /** 이 값이 가리키는 모델 id */
  resolved?: string;
  /** 고를 수 있는 생각 강도 (없으면 바꿀 수 없는 모델) */
  efforts?: string[];
}

/** claude 의 `/` 목록에 뜨는 스킬 · 사용자 명령 하나 (`claude_commands`) */
export interface ClaudeCommand {
  /** `/` 뒤에 칠 이름 (docx, thuthi:setup) */
  name: string;
  description?: string;
  /** 뒤에 붙일 값의 모양. 없으면 빈 글 */
  argument_hint?: string;
  /** 무엇인지: skill(SKILL.md) · command(명령 md). 정의 파일을 찾지 못했으면 빈 글 */
  kind?: string;
  /** 어느 범위에 정의됐는지: managed(조직) · user · project · account(claude.ai 계정에서 내려받은 스킬). 플러그인 것은 플러그인을 설치한 범위다 (user · project · local · app = thuminal 이 얹는 것). 모르면 빈 글 */
  source?: string;
  /** 플러그인 이름 (플러그인이 준 것일 때) */
  plugin?: string;
  /** 정의 파일 경로. 찾지 못했으면 빈 글 */
  path?: string;
}

/** 이어 갈 수 있는 지난 claude 대화 하나 (`agent_sessions`) */
export interface AgentSession {
  /** claude 세션 id (`/resume` 에 붙일 값) */
  id: string;
  /** claude 가 붙인 제목. 없으면 사용자 글의 앞머리 */
  title: string;
  /** 기록을 마지막으로 쓴 때 (ms) */
  modified: number;
}

/** 대화 기록에서 읽은 에이전트 상태. 이번에 읽은 줄에 없던 것은 null 이고, 화면은 앞서 받은 값을 그대로 둔다 */
export interface ChatStatus {
  /** 마지막 답의 모델 id (`claude-sonnet-5-5`)나 `/model` 이 알린 이름 (`Sonnet 5.5`) */
  model?: string | null;
  /** 생각 강도 (low · medium · high …) */
  effort?: string | null;
  /** 마지막 요청이 쓴 컨텍스트 토큰 수 */
  context_tokens?: number | null;
  /** 컨텍스트 창 크기 (`/context` 를 친 적이 있어야 안다) */
  context_window?: number | null;
}

/** `agent_chat` 응답 */
export interface AgentChat {
  /** 읽은 기록 파일. 에이전트나 기록이 없으면 빈 글 */
  transcript: string;
  /** 여기까지 읽었다. 다음 요청에 그대로 돌려준다 */
  offset: number;
  /** 처음부터 다시 읽었다. 가진 것을 버리고 items 로 바꾼다 */
  reset: boolean;
  /** 처음부터 읽었는데 tail 보다 많아 앞쪽을 뺐다 */
  more: boolean;
  items: ChatItem[];
  /** 이 지점까지 읽은 내용의 지문 (부 버전 `CHAT_STAMP_PROTOCOL_MINOR` 부터). 다음 요청에 돌려준다. 옛 데몬은 보내지 않는다 */
  stamp?: string;
  /** 읽은 줄에서 알아낸 모델 · 생각 강도 · 컨텍스트 (옛 빌드는 보내지 않는다) */
  status?: ChatStatus;
  /** 구조화 세션 대화 패치 번호 (부 버전 24). `agent_chat_patch` 이벤트의 seq 와 맞춘다. 옛 데몬은 0 */
  seq?: number;
  /** 구조화 세션 대화인지 (items 가 데몬 메모리에서 온 실시간 조각이다). 옛 데몬은 false */
  structured?: boolean;
  /** 아직 답을 기다리는 claude 제어 요청 (권한 · 질문 · 다이얼로그). 구조화 세션만 */
  pending?: PendingRequest[];
}

/** 구조화 세션이 답을 기다리는 claude 제어 요청 하나 (`can_use_tool` · `request_user_dialog`) */
export interface PendingRequest {
  /** claude control_request.request_id. 답할 때 chatAnswer 에 준다 */
  id: string;
  /** can_use_tool · request_user_dialog … */
  kind: string;
  tool_name?: string | null;
  tool_use_id?: string | null;
  input: unknown;
  description?: string | null;
  /** 사용자가 직접 답해야 하는 도구(AskUserQuestion · ExitPlanMode) */
  requires_user_interaction?: boolean;
}

/** 구조화 세션 대화의 한 조각이 바뀌었다 (`agent_chat_patch` 이벤트) */
export type ChatPatch =
  | { op: "upsert"; item: ChatItem }
  /** 값이 있는 칸만 덮는다 */
  | { op: "status"; status: ChatStatus }
  /** 답을 기다리는 제어 요청 목록 전체 */
  | { op: "pending"; requests: PendingRequest[] }
  /** 대화를 새로 시작했다 (`/clear` · 되감기 · 새 대화 이어 가기). 가진 조각을 버린다 */
  | { op: "reset" };

/** 구조화 세션에 보내는 제어 요청 (`chat_control`, 부 버전 24) */
export type ChatControlOp =
  | { op: "set_model"; model: string }
  | { op: "set_permission_mode"; mode: string }
  | { op: "set_effort"; effort: string }
  | { op: "interrupt"; cancel_queued?: boolean }
  | { op: "cancel_message"; message_uuid: string }
  | { op: "context_usage" }
  | { op: "rewind_files"; user_message_id: string; dry_run?: boolean }
  | { op: "rewind"; user_message_id?: string | null }
  | { op: "fork"; at?: string | null }
  | { op: "resume"; session_id: string }
  | { op: "stop_task"; task_id: string }
  | { op: "raw"; subtype: string; params?: unknown };


/** 세션 꼬리표 중 워크트리 경로를 담는 키 (데몬이 시작 폴더로 채운다) */
export const WORKTREE_LABEL = "worktree";


// ---- 저장소마다 하나씩 있는 티켓 보드 (`ticket` 요청, 머리말 화면 참고) ----

/** 데몬 부 판이 이 값 이상이어야 티켓 보드(`ticket` 요청)가 된다 */
export const TICKETS_PROTOCOL_MINOR = 22;

export interface TicketProject {
  repo: string;
  repo_path: string;
  key: string;
}

export interface TicketWorktree {
  path: string;
  repo: string;
}

export interface Ticket {
  key: string;
  repo: string;
  project: string;
  number: number;
  title: string;
  body: string;
  kind: string;
  status: string;
  priority: string | null;
  due: string | null;
  created_at: string;
  updated_at: string;
  resolved_at: string | null;
  worktrees: TicketWorktree[];
  comment_count: number;
}

export interface TicketComment {
  id: string;
  ticket: string;
  author: string;
  body: string;
  created_at: string;
}

export interface TicketChangeItem {
  field: string;
  label: string;
  from: string | null;
  to: string | null;
}

export interface TicketChange {
  id: number;
  created_at: string;
  author: string;
  items: TicketChangeItem[];
}

export interface TicketBoard {
  project: TicketProject | null;
  tickets: Ticket[];
}

export interface TicketDetail {
  ticket: Ticket;
  comments: TicketComment[];
  changes: TicketChange[];
}

export type TicketOp =
  | { op: "board"; repo: string; repo_path: string }
  | { op: "ticket"; key: string }
  | { op: "create"; repo: string; repo_path: string; title: string; body?: string; kind?: string; status?: string; priority?: string | null; due?: string | null }
  | { op: "update"; key: string; title: string; body?: string; kind: string; priority: string | null; due: string | null; expect_updated_at?: string | null }
  | { op: "move"; key: string; status: string; expect_updated_at?: string | null }
  | { op: "comment"; key: string; body: string }
  | { op: "link_worktree"; key: string; path: string; repo: string }
  | { op: "unlink_worktree"; key: string; path: string }
  | { op: "delete"; key: string };

export type DaemonEvent =
  | { type: "session_created"; session: SessionInfo }
  | { type: "session_updated"; session: SessionInfo }
  | { type: "session_exited"; session: SessionId; code: number | null }
  | { type: "session_removed"; session: SessionId }
  | { type: "workspace_changed" }
  | { type: "git_changed"; worktree: string }
  | { type: "layout_changed"; layout: WorkspaceLayout }
  | { type: "layout_removed"; workspace: string }
  | { type: "terminal_colors_changed"; colors: TerminalColors }
  /** 세션 프로그램이 OSC 9 / 777 로 데스크톱 알림을 청했다 (세션마다 1초에 한 번까지) */
  | { type: "session_notification"; session: SessionId; title: string; body: string }
  /** 세션 에이전트의 대화 기록이 자랐거나 바뀌었다. 대화 보기가 `agent_chat` 으로 이어 읽는다 */
  | { type: "agent_chat_changed"; session: SessionId }
  /** 구조화 세션 대화의 조각이 바뀌었다 (부 버전 24). seq 가 앞 이벤트 +1 이면 ops 를 이어 붙이고, 아니면 agent_chat 을 다시 읽는다 */
  | { type: "agent_chat_patch"; session: SessionId; seq: number; ops: ChatPatch[] }
  /** 세션의 쓰다 만 글이 바뀌었다 */
  | { type: "chat_draft_changed"; session: SessionId; draft: ChatDraftWire }
  /** 저장소의 티켓이 바뀌었다 */
  | { type: "tickets_changed"; repo: string }
  /** 같은 Tailscale 계정 컴퓨터 목록이 바뀌었다 (부 버전 27). `tailnet_hosts` 로 다시 읽는다 */
  | { type: "tailnet_hosts_changed" }
  /** 이 컴퓨터 화면을 보고 있는 상대가 바뀌었다 (부 버전 28) */
  | { type: "screen_watchers_changed"; watchers: ScreenWatcher[] }
  /** 클립보드 기록이나 공유 상태가 바뀌었다 (부 버전 29). `list_clips` · `get_clipboard` 로 다시 읽는다 */
  | { type: "clipboard_changed"; head: number }
  /** 받는 중인 클립보드 기록의 진행 (부 버전 29) */
  | { type: "clip_progress"; id: number; received: number; size: number }
  /** 파일 보내기가 생겼거나 나아갔거나 끝났다 (부 버전 37) */
  | { type: "transfer_changed"; transfer: Transfer }
  | { type: "transfer_removed"; id: string }
  /** 그 컴퓨터 앱의 업데이트가 나아갔다 (부 버전 33) */
  | { type: "app_update_changed"; update: AppUpdateStatus }
  /** 앱 껍데기가 데몬에 다시 붙었다 (데몬이 다시 떴다). 세션 목록을 다시 읽고 다시 붙는다 */
  | { type: "daemon_reconnected" };

// ---- 배치: 워크스페이스마다 탭, 탭마다 칸 트리 (tmux 식) ----

/** 워크트리 경로, 또는 플로팅 워크스페이스, 워크트리 밖 세션 */
export type WorkspaceId = string;
export const FLOATING_WORKSPACE = "floating";
export const OTHER_WORKSPACE = "other";

/** 절대 경로인지: 유닉스 `/…`, Windows `C:\…` · `C:/…` · `\\서버\…`. 다른 OS 데몬의 경로도 가른다 */
export function isAbsolutePath(p: string): boolean {
  return /^(\/|[A-Za-z]:[\\/]|\\\\)/.test(p);
}

/** 워크트리 workspace 인지 (워크트리 workspace 는 그 절대 경로다. floating · other 가 아니다) */
export const isWorktreeWorkspace = (ws: string): boolean => isAbsolutePath(ws);

/** 경로의 마지막 이름 (`/` 와 Windows `\` 를 모두 가른다) */
export function baseName(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}

export type PaneId = number;
export type TabId = number;
/** row: 좌우로 늘어놓는다, column: 위아래로 늘어놓는다 */
export type Axis = "row" | "column";
export type Side = "left" | "right" | "up" | "down";

export type PaneContent = { type: "terminal"; session: SessionId } | { type: "doc"; doc: Record<string, string> };
export type Pane = { id: PaneId } & PaneContent;

export type PaneNode = { type: "split"; axis: Axis; children: PaneNode[]; sizes: number[] } | { type: "pane"; pane: Pane };

export interface Tab {
  id: TabId;
  /** 사용자가 붙인 이름 (없으면 포커스 칸 세션 제목) */
  title: string | null;
  root: PaneNode;
  focused: PaneId;
  zoomed: PaneId | null;
}

export interface WorkspaceLayout {
  workspace: WorkspaceId;
  tabs: Tab[];
  active_tab: TabId | null;
}

/** 새 세션. command 를 비우면 로그인 셸, input 은 셸이 뜬 뒤 입력할 명령 */
export interface Spawn {
  command?: string[];
  input?: string | null;
  /** input 이 `claude` 일 때 처음 시킬 말 (부 버전 26) */
  prompt?: string | null;
  cwd?: string | null;
  env?: Record<string, string>;
}

export type PaneRef = { by: "id"; value: PaneId } | { by: "session"; value: SessionId } | { by: "focused"; value: WorkspaceId };
export type TabRef = { by: "id"; value: TabId } | { by: "pane"; value: PaneRef } | { by: "active"; value: WorkspaceId };

export type LayoutSpec =
  | { type: "split"; axis: Axis; children: LayoutSpec[]; sizes?: number[] | null }
  | { type: "pane"; pane: PaneRef }
  | { type: "spawn"; spawn?: Spawn };

export type LayoutOp =
  | { op: "new_tab"; workspace: WorkspaceId; spawn?: Spawn; index?: number | null; focus?: boolean; title?: string | null; doc?: Record<string, string> | null }
  | { op: "open_doc"; workspace: WorkspaceId; doc: Record<string, string> }
  | { op: "split"; target: PaneRef; side: Side; size?: number | null; spawn?: Spawn; focus?: boolean; doc?: Record<string, string> | null }
  /** 문서 칸 내용을 바꾼다 (브라우저 칸 주소 남기기) */
  | { op: "update_doc"; pane: PaneRef; doc: Record<string, string> }
  | { op: "resize"; target: PaneRef; size: number; axis?: Axis | null }
  | { op: "resize_by"; target: PaneRef; delta: number; axis?: Axis | null }
  | { op: "set_sizes"; tab: TabId; path: number[]; sizes: number[] }
  | { op: "equalize"; tab: TabRef }
  | { op: "focus"; target: PaneRef }
  | { op: "focus_dir"; from: PaneRef; side: Side }
  | { op: "focus_cycle"; from: PaneRef; delta: number }
  | { op: "zoom"; target: PaneRef; on?: boolean | null }
  | { op: "move_pane"; pane: PaneRef; to: PaneRef; side: Side }
  | { op: "swap"; a: PaneRef; b: PaneRef }
  | { op: "break_pane"; pane: PaneRef; workspace?: WorkspaceId | null; index?: number | null }
  | { op: "join_tab"; tab: TabRef; to: PaneRef; side: Side }
  | { op: "move_tab"; tab: TabRef; workspace?: WorkspaceId | null; index: number }
  | { op: "select_tab"; tab: TabRef }
  | { op: "rename_tab"; tab: TabRef; title?: string | null }
  | { op: "close_pane"; target: PaneRef }
  | { op: "close_tab"; tab: TabRef }
  | { op: "apply"; workspace: WorkspaceId; tab?: TabRef | null; spec: LayoutSpec; focus?: boolean };

export interface LayoutResult {
  layouts: WorkspaceLayout[];
  created: PaneId[];
}

// ---- 원격 접속 (폰·다른 컴퓨터 브라우저가 Tailscale 로 데몬에 붙는다) ----

export interface RemoteDevice {
  id: string;
  name: string;
  created_at: number;
  /** 마지막으로 붙은 때 (ms). 붙은 적이 없으면 0 */
  last_seen: number;
  /** 지금 붙어 있는 연결 수 */
  connected: number;
}

export interface RemoteStatus {
  enabled: boolean;
  port: number;
  /** 같은 Wi‑Fi(모든 주소)에서도 받는다 */
  lan: boolean;
  /** 지금 받고 있는 주소들 */
  listening: string[];
  /** 찾은 Tailscale 주소들 */
  tailnet: string[];
  error?: string | null;
  /** 웹 화면 파일을 찾았는지 */
  web: boolean;
  /** 안드로이드 앱을 내려받을 수 있는지 (`/download/thuminal.apk`) */
  apk: boolean;
  /** 이 컴퓨터의 접속 주소들 (`http://100.x.y.z:6780/#token=…`, 데몬 부 버전 8 부터). 토큰은 컴퓨터마다 하나다 */
  urls?: string[];
  /** 접속 주소로 지금 붙어 있는 연결 수 */
  connected?: number;
  /** 접속 주소로 마지막으로 붙은 때 (ms) */
  last_seen?: number;
  /** 예전(기기마다 토큰을 주던 때)에 등록한 기기. 토큰을 바꾸면 지워진다 */
  devices: RemoteDevice[];
  /** 원격 접속을 켤지 사용자가 정한 적이 있는지 (부 버전 27) */
  decided?: boolean;
  /** Tailscale 계정을 읽지 못한 까닭 (부 버전 27). 있으면 같은 계정 기기도 토큰 없이는 붙지 못한다 */
  tailnet_error?: string | null;
}

/** 이 컴퓨터 화면을 보고 있는 상대 */
export interface ScreenWatcher {
  id: number;
  name: string;
}

/** 이 컴퓨터의 원격 제어 상태 (`get_screen`, 부 버전 28) */
export interface ScreenStatus {
  /** 이 컴퓨터가 화면을 내보낼 수 있다 */
  available: boolean;
  /** 같은 계정의 다른 컴퓨터가 이 화면을 보고 조작해도 된다 */
  allowed: boolean;
  watchers: ScreenWatcher[];
  /** 다른 컴퓨터가 더해 둔 가상 모니터 수 (부 버전 36) */
  monitors?: number;
}

/** 화면을 내보내고 클립보드를 나누는 데 필요한 OS 권한이 있는지 (`screen_access`, 부 버전 32). 이 OS 에 없는 것과 알 수 없는 것은 빠진다 */
export interface ScreenAccess {
  /** macOS 화면 기록 */
  screen?: boolean;
  /** macOS 손쉬운 사용 */
  input?: boolean;
  /** Windows 방화벽이 Tailscale 로 들어오는 연결을 받는다. Tailscale 이 꺼져 있으면 빠진다 */
  inbound?: boolean;
  /** 다른 앱에서 복사한 것을 묻지 않고 읽어도 된다 (클립보드 공유). macOS 가 이 앱에 대해 정해 둔 것이 없으면 빠진다 */
  clipboard?: boolean;
}

/**
 * unsupported: 이 OS · 설치본에는 없다 (스위치를 보이지 않는다) · outdated: 깔린 것이 이 앱과 버전이 달라 쓰지 않는다 (다시 켜면 바꾼다) ·
 * broken: 깔렸지만 돌지 않는다
 */
export type ScreenLockState = "unsupported" | "off" | "on" | "outdated" | "broken";

/** 잠금 화면 · 관리자 승인 창까지 제어하기의 상태 (`get_screen_lock` · `set_screen_lock`, 부 버전 31) */
export interface ScreenLock {
  state: ScreenLockState;
  /** 켜면 이 컴퓨터에서 함께 바뀌는 설정. 켜기 전에 스위치 옆에 보인다 */
  notice?: string | null;
  /** 켜졌지만 안 되는 것과 그 까닭 */
  problem?: string | null;
}

/** 모니터가 없는 Linux 컴퓨터에 만드는 가상 화면 (`get_virtual_screen` · `set_virtual_screen`, 부 버전 35) */
export interface VirtualScreen {
  /** on: 켜 두었다. 쓸 화면이 없을 때만 만든다 */
  state: "unsupported" | "off" | "on";
  /** 꽂힌 모니터가 없다 */
  headless: boolean;
  /** 우리가 만들어 지금 떠 있는 화면의 번호 */
  display?: number | null;
  /** 켰지만 안 되는 까닭 */
  problem?: string | null;
}

/** waiting: 앱이 켜지기를 기다린다 · latest: 이미 최신이거나 업데이트를 마쳤다 */
export type AppUpdatePhase = "idle" | "waiting" | "checking" | "downloading" | "installing" | "latest" | "failed";

/** 그 컴퓨터 앱의 업데이트 (`update_app` · `get_app_update`, 부 버전 33) */
export interface AppUpdateStatus {
  /** 그 컴퓨터에 깔린 앱 버전. 앱을 켠 적이 없으면 없다 */
  app?: string | null;
  phase: AppUpdatePhase;
  /** 받고 있는 버전 */
  version?: string | null;
  percent?: number | null;
  /** 실패한 까닭 */
  error?: string | null;
}

export type ClipKind = "text" | "image" | "files";

/** 클립보드 기록 한 줄 (`list_clips`, 부 버전 29) */
export interface Clip {
  /** 이 데몬 안에서 쓰는 번호 */
  id: number;
  kind: ClipKind;
  /** 글이면 앞부분, 파일이면 맨 위 이름들(줄마다 하나), 그림이면 빈 글 */
  text: string;
  /** `text` 가 전부가 아니다. 전부는 `clip_text` 로 읽는다 */
  truncated: boolean;
  size: number;
  /** 파일 수 (폴더 안의 것까지) */
  files: number;
  /** 복사한 컴퓨터 */
  device: string;
  device_name: string;
  mine: boolean;
  /** 복사한 때 (데몬 시계의 ms) */
  at: number;
  pinned: boolean;
  /** here: 내용이 이 데몬의 컴퓨터에 있다 · receiving: 받는 중이거나 받을 차례다 · remote: 커서 저절로 받지 않았다 */
  state: "here" | "receiving" | "remote";
  /** 받는 중이면 받은 바이트 */
  received: number;
  /** 받지 못한 까닭 */
  error?: string | null;
}

/** waiting: 상대가 켜지거나 받기 시작하기를 기다린다 */
export type TransferState = "waiting" | "moving" | "done" | "failed" | "canceled";

/** 한 번에 보낸 것 하나. 보낸 쪽과 받는 쪽이 같은 id 로 하나씩 든다 (부 버전 37) */
export interface Transfer {
  id: string;
  /** 이 데몬의 컴퓨터가 보내는 것이다 */
  outgoing: boolean;
  /** 상대의 Tailscale 기기 id */
  peer: string;
  peer_name: string;
  /** 맨 위 이름들 (앞의 몇 개만) */
  names: string[];
  /** 맨 위 것의 수 */
  tops: number;
  /** 파일 수 (폴더 안의 것까지) */
  files: number;
  size: number;
  done: number;
  state: TransferState;
  /** 실패했거나 기다리는 까닭 */
  error?: string | null;
  /** 받는 컴퓨터의 폴더. 보내는 쪽이 고르지 않았으면 받는 쪽만 안다 */
  folder?: string | null;
  at: number;
  ended_at: number;
}

/** 파일을 보낼 수 있는 기기 */
export interface TransferPeer {
  node: string;
  name: string;
  os: string;
  phone: boolean;
  /** 지금 바로 받을 수 있다. 아니어도 보내 두면 켜졌을 때 간다 */
  online: boolean;
  /** thuminal 이 옛 버전이라 아직 받지 못한다 */
  outdated: boolean;
}

/** 보내는 것 안의 파일이나 폴더 하나 */
export interface TransferEntry {
  path: string[];
  /** 폴더면 null */
  size?: number | null;
  modified_ms?: number | null;
}

/** 폴더 하나의 내용 (`browse_folder`) */
export interface FolderView {
  path: string;
  parent?: string | null;
  /** 바로 가는 곳: 홈 · 다운로드 · 바탕 화면 … */
  places: { name: string; path: string }[];
  entries: { name: string; path: string; dir: boolean; size: number; modified: number }[];
  /** 너무 많아 앞부분만 줬다 */
  truncated: boolean;
}

/** 클립보드를 공유하는 컴퓨터 하나 */
export interface ClipDevice {
  /** 아직 만난 적이 없는 컴퓨터(옛 버전 등)는 빈 글 */
  id: string;
  name: string;
  os: string;
  /** 이 데몬의 컴퓨터다 */
  me: boolean;
  /** 공유하는지. 정한 적이 없으면 null */
  on?: boolean | null;
  link: "connected" | "offline" | "outdated";
}

/** 클립보드 공유 상태 (`get_clipboard`, 부 버전 29) */
export interface ClipboardStatus {
  /** 이 컴퓨터의 클립보드를 읽고 쓸 수 있다. 아니어도 기록은 맞추고 본다 */
  available: boolean;
  /** 이 컴퓨터가 공유하는지. 정한 적이 없으면 null (화면이 한 번 묻는다) */
  on?: boolean | null;
  paused: boolean;
  /** 잠시 멈춤이 끝나는 때 (ms). 정하지 않고 멈췄으면 null */
  paused_until?: number | null;
  devices: ClipDevice[];
  /** 기록이 쓰는 용량과 한도 (바이트). 디스크 여유가 적으면 `limit` 이 고른 한도 `limit_set` 보다 작다 */
  used: number;
  limit: number;
  limit_set: number;
  /** 고정하지 않은 기록을 두는 날 수 */
  days: number;
  count: number;
  /** 마지막 복사를 공유하지 못한 까닭 */
  notice?: string | null;
  /** 다른 컴퓨터와 맞추지 못하는 까닭 */
  offline?: string | null;
}

/**
 * ready: thuminal 이 돌고 이 컴퓨터를 받아 준다 · outdated: 옛 버전이라 토큰 없이는 붙지 못한다 ·
 * denied: 같은 계정으로 확인하지 못했다 · silent: 켜져 있지만 답이 없다 · offline: Tailscale 에 연결돼 있지 않다
 */
export type TailnetHostState = "ready" | "outdated" | "denied" | "silent" | "offline";

/** 같은 Tailscale 계정의 다른 컴퓨터 하나 (`tailnet_hosts`, 부 버전 27) */
export interface TailnetHost {
  /** Tailscale 기기 id */
  node: string;
  name: string;
  /** `100.x.y.z:6780` */
  address: string;
  /** linux · macos · windows */
  os: string;
  state: TailnetHostState;
  /** 그 데몬의 기기 id. 아직 모르면 빈 글 */
  device: string;
  version?: string | null;
  protocol?: [number, number] | null;
  /** 랜카드 주소를 알아 깨울 수 있다 (`wake_host`, 부 버전 30) */
  wakeable?: boolean;
}

// ---- Orca 에서 가져오기 (데몬이 Orca 상태 파일을 읽기만 한다) ----

export interface OrcaScan {
  repos: { path: string; name: string; exists: boolean; registered: boolean }[];
  /** 표시 이름·메모·부모가 있는 워크트리 */
  worktrees: { path: string; name: string | null; comment: string | null; parent?: string | null }[];
  /** Orca 탭에 붙은 claude 세션 (최근에 쓴 것부터) */
  sessions: OrcaSession[];
}

export interface OrcaSession {
  session_id: string;
  title: string;
  /** Orca 워크트리 경로. 떠 있는 터미널이면 null */
  worktree: string | null;
  /** claude 를 띄운 폴더 (`--resume` 은 여기서) */
  cwd: string;
  /** 세션 기록을 마지막으로 쓴 때 (ms) */
  updated_at: number;
  floating: boolean;
  teams: boolean;
  /** 지금 이 세션으로 떠 있는 claude 가 있다. 또 띄우면 두 claude 가 한 세션을 같이 쓴다 */
  running: boolean;
}

// ---- 에이전트 설정 (데몬이 에이전트를 띄울 때 붙이는 옵션, `agent-settings.json`) ----

export interface AgentSettings {
  claude: {
    /** `--dangerously-skip-permissions` 를 붙인다 (기본 켬) */
    skip_permissions: boolean;
    /** 에이전트 팀을 켜고 팀원을 리더 칸에 딸린 터미널로 연다 (기본 켬) */
    teams: boolean;
    /** thuminal claude 플러그인에서 끈 스킬 이름들 (옛 데몬은 보내지 않는다) */
    disabled_skills?: string[];
    /** claude 새 세션을 구조화 채팅(stream-json)으로 띄운다 (기본 켬, 부 버전 24). 끄면 터미널 TUI 로 돈다 */
    structured?: boolean;
  };
  /** 별칭 명령(예: `qlaude`)으로 고르는 claude 프로파일들 (데몬 부 판 `CLAUDE_PROFILES_PROTOCOL_MINOR` 부터) */
  profiles?: ClaudeProfile[];
}

/** claude 프로파일 하나. 설정 폴더는 격리하지 않고 `~/.claude` 를 같이 쓴다 */
export interface ClaudeProfile {
  /** 프로파일 내부 이름. 실행기 파일 이름(`shell/profiles/<name>`)에 쓴다 */
  name: string;
  /** 새 탭 메뉴 · 설정에 보일 이름. 비면 name */
  label: string;
  /** 셸에 정의하는 별칭 명령 (예: `qlaude`). 비면 이 프로파일은 쓸 수 없다 */
  alias: string;
  /** `ANTHROPIC_BASE_URL` */
  base_url: string;
  /** 기본 모델. 정하면 모델 env 들을 채운다 (env 가 덮는다) */
  model: string;
  /** `ANTHROPIC_AUTH_TOKEN` 으로 넣을 값. 비면 `auth_token_file` 에서 읽는다 */
  auth_token: string;
  /** `ANTHROPIC_AUTH_TOKEN` 을 읽을 파일 */
  auth_token_file: string;
  /** 이 프로파일의 상태줄 명령. 비면 사용자 `settings.json` 의 `statusLine.command` */
  statusline: string;
  /** 모델 목록을 받을 주소. 비면 `base_url` 에서 추측한다 */
  models_url?: string;
  /** 공급자 사용량 조회 주소 (OpenCode Go 는 `.../inference/go/v1/usage`). 비면 OpenCode Go 주소를 추측한다 */
  usage_url?: string;
  /** 공급자에서 불러온 모델 목록. 있으면 기본 4종 대신 이 목록만 `/model` 에 띄운다 */
  models?: ClaudeProfileModel[];
  /** 추가 환경 변수 */
  env: Record<string, string>;
  /** claude 에 넘길 추가 인자 */
  args: string[];
}

/** 프로파일이 공급자에서 불러온 모델 하나 (`/model` 목록 줄) */
export interface ClaudeProfileModel {
  /** 공급자에 보내는 모델 id */
  id: string;
  /** 화면에 보일 이름. 비면 id */
  name?: string;
  /** 짧은 설명 */
  description?: string;
}

/** thuminal claude 플러그인의 스킬 하나 (`skills/<name>/SKILL.md`) */
export interface PluginSkill {
  name: string;
  description: string;
}

// ---- 터미널 색 (데몬 엔진의 기본색. 프로그램 질의에 이 색으로 답한다) ----

export type ColorScheme = "dark" | "light";

export interface TerminalColors {
  /** 0xRRGGBB */
  foreground: number;
  background: number;
  cursor: number | null;
  /** 16개 또는 256개 */
  palette: number[];
  scheme: ColorScheme;
}
