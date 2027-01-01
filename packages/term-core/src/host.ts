// 앱 껍데기(Tauri, Electron, 브라우저 등)가 제공하는 기능.
//
// 화면 코드는 이 인터페이스로만 데몬과 운영체제에 닿는다. 껍데기를 바꾸면 이 구현만 새로 쓴다.

import type {
  AgentChat,
  AppUpdateStatus,
  AgentSession,
  BranchCompare,
  ChatControlOp,
  ChatDraftWire,
  ClaudeCommand,
  ClaudeModel,
  ClaudeProfile,
  ClaudeProfileModel,
  Clip,
  ClipboardStatus,
  AgentImage,
  AgentSettings,
  KeyStep,
  PluginSkill,
  BranchList,
  CreateSession,
  DaemonEvent,
  DirEntry,
  FileContent,
  GitStatus,
  LayoutOp,
  LayoutResult,
  LineCount,
  OrcaScan,
  ProcessReport,
  RemoteDevice,
  TailnetHost,
  RemoteStatus,
  ScreenLock,
  VirtualScreen,
  ScreenStatus,
  RepoGroup,
  RepoIcon,
  RepoInfo,
  SearchHit,
  SessionId,
  SessionInfo,
  SnapshotFormat,
  TerminalColors,
  Transfer,
  TransferEntry,
  TransferPeer,
  FolderView,
  TicketBoard,
  TicketDetail,
  TicketOp,
  WorkspaceLayout,
  WorktreeGroup,
  WorktreeInfo,
} from "./protocol";

/** 창 안의 사각형 (CSS 픽셀, 창 왼쪽 위 기준) */
export interface Bounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 브라우저 칸 웹뷰가 보내는 일 */
export type BrowserEvent =
  | { type: "title"; id: number; title: string }
  | { type: "load"; id: number; url: string; loading: boolean }
  /** 페이지가 키보드를 잡고 있을 때 누른 앱 단축키 (⌘ 조합) */
  | { type: "key"; id: number; key: string; code: string; alt: boolean; shift: boolean; ctrl: boolean; meta?: boolean }
  /** 페이지가 키보드를 받기 시작했다 */
  | { type: "focus"; id: number }
  /** 페이지가 새 창을 열려 했다 */
  | { type: "new_window"; id: number; url: string }
  /** 페이지가 바꾼 마우스 커서 (CSS cursor). `input` 을 받는 껍데기만 보낸다 */
  | { type: "cursor"; id: number; cursor: string }
  /** 칸이 사용자 마우스를 받았다 (5초에 한 번까지). 마우스가 화면을 거치지 않는 macOS 껍데기만 보낸다 */
  | { type: "input"; id: number };

/** 메인 웹뷰 밑에 깐 브라우저 칸 하나와, 메인 웹뷰가 마우스를 그 칸으로 넘길 사각형들 */
export interface BrowserLayerItem {
  /** 칸이 든 원격 호스트 id (로컬이면 null) */
  host: string | null;
  id: number;
  rects: Bounds[];
}

/** 칸 자리가 받은 마우스 하나 (DOM 이벤트 값 그대로, 좌표는 CSS 픽셀 창 기준) */
export interface BrowserInput {
  kind: "down" | "up" | "move" | "wheel" | "leave";
  x: number;
  y: number;
  button: number;
  buttons: number;
  shift: boolean;
  ctrl: boolean;
  /** 휠 (CSS 픽셀) */
  dx: number;
  dy: number;
  /** 누른 횟수 (두 번 누르기면 2) */
  detail: number;
}

/**
 * 브라우저 칸. 칸 자리(사각형)는 화면이 잡고, 껍데기는 그 자리에 진짜 웹뷰를 띄운다. id 는 칸 번호.
 * 웹뷰는 화면(HTML) 밑에 깔린다: 화면은 칸 자리만 뚫어 두고, 마우스를 넘길 자리를 layer 로 알린다
 */
export interface BrowserHost {
  /** 창 하나의 것이다. 모든 호스트의 칸을 아래에서 위 차례로 한 번에 보낸다 */
  layer(items: BrowserLayerItem[]): Promise<void>;
  /**
   * 칸 자리가 받은 마우스를 페이지에 넘긴다. 껍데기가 마우스를 밑으로 흘려보내지 못하는 곳(Windows)에만 있다.
   * 넘길지는 껍데기가 layer 사각형으로 가른다
   */
  input?(id: number, e: BrowserInput): Promise<void>;
  open(id: number, url: string, at: Bounds): Promise<void>;
  setBounds(id: number, at: Bounds): Promise<void>;
  setVisible(id: number, visible: boolean): Promise<void>;
  navigate(id: number, url: string): Promise<void>;
  /** 뒤로(-1) · 앞으로(+1) */
  go(id: number, delta: number): Promise<void>;
  reload(id: number): Promise<void>;
  focus(id: number): Promise<void>;
  devtools(id: number): Promise<void>;
  close(id: number): Promise<void>;
  onEvent(cb: (e: BrowserEvent) => void): () => void;
}

/** 워크트리의 git 작업. 경로는 워크트리 기준 상대 경로 */
export interface GitApi {
  status(worktree: string): Promise<GitStatus>;
  /** committed 면 기준 브랜치와 갈라진 뒤 커밋한 변경 (`COMPARE_PROTOCOL_MINOR` 부터) */
  diff(worktree: string, file: string, staged: boolean, committed?: boolean): Promise<string>;
  /** 기준 브랜치보다 앞선 커밋과 파일 (`COMPARE_PROTOCOL_MINOR` 부터) */
  compare(worktree: string): Promise<BranchCompare>;
  stage(worktree: string, files: string[]): Promise<void>;
  unstage(worktree: string, files: string[]): Promise<void>;
  /** 작업 폴더 변경을 버린다 (새 파일은 지운다) */
  discard(worktree: string, files: string[]): Promise<void>;
  /** 커밋 id 를 돌려준다. all 이면 바뀐 파일을 모두 담는다 */
  commit(worktree: string, message: string, all: boolean): Promise<string>;
  push(worktree: string): Promise<string>;
  branches(repo: string): Promise<BranchList>;
  /** 바뀐 파일마다 더하고 지운 줄 수 */
  lineCounts(worktree: string): Promise<LineCount[]>;
}

/** 워크트리 안 파일 읽기 */
export interface FilesApi {
  list(worktree: string, dir: string): Promise<DirEntry[]>;
  read(worktree: string, file: string): Promise<FileContent>;
  /** 파일 내용에서 글을 찾는다 (무시하는 파일은 뺀다). 많으면 앞부분과 truncated */
  search(worktree: string, query: string, caseSensitive: boolean): Promise<{ hits: SearchHit[]; truncated: boolean }>;
  /** 워크트리 안 파일 경로 전부 (추적 + 무시하지 않는 새 파일) */
  all(worktree: string): Promise<{ files: string[]; truncated: boolean }>;
  /**
   * 글자 파일을 통째로 쓴다 (데몬 부 판 `FILES_PROTOCOL_MINOR` 부터). expectModified 를 주면 그사이 파일이 바뀌었을 때
   * 쓰지 않고 `FileConflictError` 로 거절한다. 새 크기 · 바뀐 때를 돌려준다
   */
  write(worktree: string, file: string, text: string, expectModified?: number | null): Promise<FileContent>;
  /** `<img>` · `<video>` 가 받을 파일 주소 (Range 를 받는다). 데몬 부 판 `FILES_PROTOCOL_MINOR` 부터 된다 */
  mediaUrl(worktree: string, file: string): string;
}

/** 에이전트 설정과 thuminal claude 플러그인의 스킬 목록 (옛 데몬은 스킬을 보내지 않아 빈 목록) */
export interface AgentSettingsState {
  settings: AgentSettings;
  skills: PluginSkill[];
}

/** `agent_settings` 응답에서 설정 · 스킬을 꺼낸다 (옛 데몬은 skills 가 없다) */
export function agentSettingsState(r: Record<string, unknown>): AgentSettingsState {
  return { settings: r.settings as AgentSettings, skills: (r.skills as PluginSkill[] | undefined) ?? [] };
}

/** 고쳐 쓰려는 파일이 그사이 다른 곳에서 바뀌었다 (데몬 `conflict`) */
export class FileConflictError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "FileConflictError";
  }
}

/** 컴퓨터에 로그인하면 앱을 저절로 켜기. 데스크톱 껍데기만 둔다 */
export interface AutostartApi {
  /** 설치본이 아니면 null */
  get(): Promise<boolean | null>;
  set(on: boolean): Promise<boolean>;
}

/** 원격 접속 설정. 데몬이 원격 연결에서는 받지 않으므로 데스크톱 껍데기만 둔다 */
export interface RemoteApi {
  status(): Promise<RemoteStatus>;
  /** 준 것만 바꾼다 */
  set(change: { enabled?: boolean; port?: number; lan?: boolean }): Promise<RemoteStatus>;
  /** 접속 주소들(토큰이 든)을 돌려준다. 꺼져 있으면 켠다 */
  pair(name: string): Promise<{ device: RemoteDevice; urls: string[] }>;
  /** 접속 토큰을 새로 만든다. 예전 기기 토큰도 지우고 붙어 있던 원격 연결을 모두 끊는다 */
  rotate(): Promise<RemoteStatus>;
  /** 예전에 등록한 기기 토큰 하나를 지운다 */
  removeDevice(id: string): Promise<RemoteStatus>;
  /** 이 컴퓨터 화면을 다른 컴퓨터가 보고 조작하는 것 (데몬 부 버전 `SCREEN_PROTOCOL_MINOR` 부터) */
  screen(): Promise<ScreenStatus>;
  /** 끄면 보고 있던 상대도 끊긴다 */
  allowScreen(allowed: boolean): Promise<ScreenStatus>;
  /** 다른 컴퓨터가 이 컴퓨터에 더한 가상 모니터를 모두 지운다 (데몬 부 버전 `SCREEN_MONITORS_PROTOCOL_MINOR` 부터) */
  removeScreenMonitors(): Promise<ScreenStatus>;
  /** 잠금 화면 · 관리자 승인 창까지 제어하기 (데몬 부 버전 `SCREEN_LOCK_PROTOCOL_MINOR` 부터) */
  screenLock(): Promise<ScreenLock>;
  /** 이 컴퓨터에 관리자 승인 창이 뜨고, 답할 때까지 기다린다 */
  setScreenLock(on: boolean): Promise<ScreenLock>;
  /** 모니터가 없을 때 쓸 가상 화면 (데몬 부 버전 `VIRTUAL_SCREEN_PROTOCOL_MINOR` 부터) */
  virtualScreen(): Promise<VirtualScreen>;
  setVirtualScreen(on: boolean): Promise<VirtualScreen>;
  /** 보고 있는 상대를 끊는다. id 를 비우면 모두 */
  kickScreen(id?: number): Promise<void>;
}

/** notify: 알림 · screen: macOS 화면 기록 · input: macOS 손쉬운 사용 · inbound: Windows 방화벽 · clipboard: macOS 다른 앱에서 붙여넣기 */
export type PermissionId = "notify" | "screen" | "input" | "inbound" | "clipboard";

/** granted: 허용됨 · denied: 꺼져 있어 시스템 설정에서 켜야 한다 · unasked: 물어볼 수 있다 · unknown: 확인하지 못했다 */
export type PermissionState = "granted" | "denied" | "unasked" | "unknown";

export interface Permission {
  id: PermissionId;
  state: PermissionState;
}

/** 이 컴퓨터의 OS 권한 (데스크톱 껍데기만) */
export interface PermissionsApi {
  /** 이 OS 에서 사용자가 허용해야 하는 것만. 창을 띄우지 않는다 */
  list(): Promise<Permission[]>;
  /** 묻는 OS 창을 띄운다. macOS 는 화면 기록을 앱마다 한 번만 묻고, 그 뒤에는 설정에서 켜야 한다 */
  ask(id: PermissionId): Promise<void>;
  /** 그 권한을 켜는 시스템 설정을 연다 */
  openSettings(id: PermissionId): Promise<void>;
}

/**
 * 컴퓨터끼리 클립보드 공유 (데몬 부 버전 `CLIPBOARD_PROTOCOL_MINOR` 부터). 같은 Tailscale 계정으로 확인된 연결만 된다
 * (토큰으로 붙은 화면은 데몬이 거절한다). 기록이 바뀌면 `clipboard_changed` 가 온다
 */
export interface ClipboardApi {
  status(): Promise<ClipboardStatus>;
  /** 준 것만 바꾼다. 멈출 때 pauseMinutes 를 비우면 다시 켤 때까지. limit 은 바이트 */
  set(change: { on?: boolean; paused?: boolean; pauseMinutes?: number; limit?: number }): Promise<ClipboardStatus>;
  /** 다른 컴퓨터의 공유를 끄고 켠다 (`ClipDevice.id`) */
  setDevice(device: string, on: boolean): Promise<ClipboardStatus>;
  /** 최근 것부터. query 는 글 · 파일 이름에서 찾고, pinned 면 고정한 것만 */
  list(query: string, pinned: boolean, skip: number, limit: number): Promise<{ clips: Clip[]; more: boolean }>;
  /** 다시 복사한다. 공유하는 컴퓨터 모두의 클립보드에 들어간다 (잠시 멈췄으면 그 컴퓨터에만) */
  copy(id: number): Promise<void>;
  /** 모든 컴퓨터의 기록에서 지운다 */
  remove(ids: number[]): Promise<void>;
  /** 고정하지 않은 것을 모두 지운다 */
  clear(): Promise<void>;
  pin(id: number, pinned: boolean): Promise<void>;
  /** 저절로 받지 않은 큰 파일을 받는다. stop 이면 받기를 멈춘다 */
  fetch(id: number, stop?: boolean): Promise<void>;
  /** 그림. thumb 이면 긴 변을 줄인 작은 그림. data 는 base64 */
  image(id: number, thumb: boolean): Promise<{ mediaType: string; data: string }>;
  /** 글 전체 */
  text(id: number): Promise<string>;
}

/** 데몬 요청을 보내는 함수로 `ClipboardApi` 를 만든다 (껍데기마다 요청을 보내는 길만 다르다) */
export function clipboardApi(req: <T>(request: Record<string, unknown>, pick?: (r: Record<string, unknown>) => unknown) => Promise<T>): ClipboardApi {
  const status = (request: Record<string, unknown>) => req<ClipboardStatus>(request, (r) => r.clipboard);
  return {
    status: () => status({ type: "get_clipboard" }),
    set: (c) => status({ type: "set_clipboard", on: c.on ?? null, paused: c.paused ?? null, pause_minutes: c.pauseMinutes ?? null, limit: c.limit ?? null }),
    setDevice: (device, on) => status({ type: "set_clipboard_device", device, on }),
    list: (query, pinned, skip, limit) => req({ type: "list_clips", query, pinned, skip, limit }, (r) => ({ clips: r.clips, more: r.more })),
    copy: (id) => req({ type: "copy_clip", id }),
    remove: (ids) => req({ type: "remove_clips", ids, all: false }),
    clear: () => req({ type: "remove_clips", ids: [], all: true }),
    pin: (id, pinned) => req({ type: "pin_clip", id, pinned }),
    fetch: (id, stop = false) => req({ type: "fetch_clip", id, stop }),
    image: (id, thumb) => req({ type: "clip_image", id, thumb }, (r) => ({ mediaType: String(r.media_type), data: String(r.data) })),
    text: (id) => req({ type: "clip_text", id }, (r) => String(r.text)),
  };
}

/** 파일 보내기의 지금 모습. me 는 이 화면이 떠 있는 기기의 Tailscale 기기 id (데몬과 같은 컴퓨터면 null) */
export interface Transfers {
  transfers: Transfer[];
  peers: TransferPeer[];
  me?: string | null;
}

/**
 * 컴퓨터 · 폰끼리 파일 보내기 (데몬 부 버전 `TRANSFER_PROTOCOL_MINOR` 부터). 같은 Tailscale 계정으로 확인된 연결만 된다.
 * 바뀌면 `transfer_changed` · `transfer_removed` 가 온다
 */
export interface TransfersApi {
  list(): Promise<Transfers>;
  /** 이 데몬 컴퓨터의 파일 · 폴더(절대 경로)를 보낸다. to 가 null 이면 이 화면이 떠 있는 기기가 받는다 (가져오기). folder 는 받는 컴퓨터의 폴더 */
  send(paths: string[], to: string | null, folder?: string | null): Promise<Transfer>;
  cancel(id: string): Promise<void>;
  /** 실패했거나 취소한 것을 다시 보낸다. 받은 데까지는 이어 간다 */
  retry(id: string): Promise<void>;
  /** 끝난 것을 목록에서 지운다. 받은 파일은 그대로다 */
  remove(id: string): Promise<void>;
  /** 이 데몬 컴퓨터의 폴더. path 가 null 이면 홈 */
  browse(path: string | null, hidden: boolean): Promise<FolderView>;
}

/** 데몬이 없는 기기(폰 · 브라우저)가 데몬 컴퓨터와 내용을 직접 주고받는다 (웹 껍데기만) */
export interface TransferWire {
  /** 고른 파일을 올린다. 끊기면 이어 올린다. 다 올라가면 끝난다 */
  upload(files: { file: File; path: string[] }[], folder: string | null): Promise<void>;
  /** 나에게 온 것의 파일들 */
  entries(id: string): Promise<TransferEntry[]>;
  /** 파일 하나를 내려받는 주소 (index 는 entries 의 자리) */
  url(id: string, index: number): string;
}

export function transfersApi(req: <T>(request: Record<string, unknown>, pick?: (r: Record<string, unknown>) => unknown) => Promise<T>): TransfersApi {
  const control = (action: string) => (id: string) => req<void>({ type: "control_transfer", id, action });
  return {
    list: () => req({ type: "list_transfers" }, (r) => ({ transfers: r.transfers, peers: r.peers, me: r.me })),
    send: (paths, to, folder = null) => req({ type: "send_files", paths, to, folder }, (r) => r.transfer),
    cancel: control("cancel"),
    retry: control("retry"),
    remove: control("remove"),
    browse: (path, hidden) => req({ type: "browse_folder", path, hidden }, (r) => r.folder),
  };
}

/** 원격 호스트 연결 상태 */
export type RemoteHostState = "connecting" | "connected" | "disconnected" | "unauthorized" | "version_mismatch";

/** 등록한 원격 호스트(다른 컴퓨터의 thuminal 데몬) 하나. 토큰은 껍데기만 들고 화면에는 오지 않는다 */
export interface RemoteHost {
  /** 껍데기가 정한 호스트 id (8자리 16진수). 세션·칸 번호와 워크트리 경로는 호스트마다 따로라 이것으로 가른다 */
  id: string;
  name: string;
  /** `100.x.y.z:6780` */
  address: string;
  state: RemoteHostState;
  /** 마지막 실패 까닭 */
  error: string | null;
  /** 붙은 데몬의 판 (붙은 적이 있으면 마지막 것) */
  daemonVersion: string | null;
  /** 프로토콜 [주 판, 부 판] */
  protocol: [number, number] | null;
  /** 부 판이 달라 알릴 글 (주 판이 다르면 state 가 version_mismatch) */
  warning: string | null;
  /** 끊겼을 때 다시 붙기까지 남은 시간 */
  retryInMs: number | null;
  /** Tailscale 기기 id (`TailnetHost.node`). 아직 찾은 적이 없으면 빈 글 */
  node?: string;
  /** 같은 Tailscale 계정이라 저절로 등록했다 */
  auto?: boolean;
}

/**
 * 원격 호스트 관리 (데스크톱 껍데기만). 같은 Tailscale 계정에서 thuminal 원격 접속을 켠 컴퓨터는 껍데기가 저절로 등록한다.
 * 껍데기가 호스트마다 연결을 들고 끊기면 스스로 다시 붙는다
 */
export interface RemoteHostsApi {
  list(): Promise<RemoteHost[]>;
  /** 주소(`100.x.y.z:6780`)로 등록한다. Tailscale 주소만 받고, 붙어 보고 되면 남긴다. 옛 짝짓기 주소(`…/#token=…`)도 받고, 같은 주소면 이름·토큰을 바꾼다 */
  add(url: string, name?: string): Promise<RemoteHost>;
  /** 목록에서 지운다. 저절로 다시 등록하지 않는다 */
  remove(id: string): Promise<void>;
  /** 같은 Tailscale 계정에서 찾은 다른 컴퓨터들 (등록했든 안 했든). refresh 면 지금 다시 찾는다. error 는 Tailscale 을 읽지 못한 까닭 */
  found?(refresh?: boolean): Promise<{ hosts: TailnetHost[]; error: string | null }>;
  /** 찾은 컴퓨터를 저절로 등록하는지. 값을 주면 바꾼다 */
  auto?(on?: boolean): Promise<boolean>;
  /** 이 앱에 남긴 이름을 바꾼다. 그 컴퓨터 이름(기본 워크스페이스 이름)이 바뀐 것을 보면 화면이 맞춘다 */
  rename?(id: string, name: string): Promise<void>;
  /** 기다리는 중이면 바로 다시 붙어 본다 */
  reconnect(id: string): Promise<void>;
  /** 그 컴퓨터의 화면을 보고 조작하는 창을 연다. 이미 떠 있으면 앞으로 부른다 (그 데몬 부 버전 `SCREEN_PROTOCOL_MINOR` 부터) */
  openScreen?(id: string): Promise<void>;
  /**
   * 잠든 컴퓨터를 깨운다. `node` 는 Tailscale 기기 id (`TailnetHost.wakeable` 인 것만). 이 컴퓨터와 켜져 있는 다른 컴퓨터가 신호를 보낸다.
   * `by` 는 그 컴퓨터와 같은 네트워크로 보이는 켜진 컴퓨터 이름들. 비었으면 신호가 닿지 않았을 수 있다
   */
  wake?(node: string): Promise<{ by: string[] }>;
  /** 목록이나 연결 상태가 바뀔 때마다 목록 전체. 구독하자마자 지금 목록을 한 번 준다 */
  onChange(cb: (hosts: RemoteHost[]) => void): () => void;
  /**
   * 그 호스트 데몬으로 보내는 HostApi (`isRemote` true, `hostId` 가 id). 같은 id 면 같은 것을 돌려준다.
   * 이벤트(`onEvent`)는 그 호스트 것만 오고, 다시 붙으면 `daemon_reconnected` 가 온다
   */
  forHost(id: string): HostApi;
}

export interface Attachment {
  session: SessionInfo;
  format: SnapshotFormat;
  snapshot: Uint8Array;
  /** 출력 받기를 멈추고 세션에서 떨어진다 */
  detach(): Promise<void>;
}

export interface DaemonInfo {
  engine: string;
  version: string;
  /** 프로토콜 [주 판, 부 판]. 새 요청을 보내도 되는지 본다 (옛 데몬은 모른다: 앱 껍데기가 hello 에서 채운다) */
  protocol?: [number, number];
}

/** 설치된 글꼴 면 하나 */
export interface FontFaceInfo {
  /** 껍데기가 면을 찾는 번호 · 열쇠 */
  id: number | string;
  weight: number;
  italic: boolean;
}

export interface HostApi {
  daemon(): Promise<DaemonInfo>;
  listSessions(): Promise<SessionInfo[]>;
  createSession(req: CreateSession): Promise<SessionInfo>;
  /** 붙는다. 저장본을 돌려주고, 그 뒤 출력은 onOutput 으로 온다 */
  attach(id: SessionId, format: SnapshotFormat, onOutput: (bytes: Uint8Array) => void): Promise<Attachment>;
  input(id: SessionId, bytes: Uint8Array): Promise<void>;
  resize(id: SessionId, cols: number, rows: number): Promise<void>;
  setLabels(id: SessionId, labels: Record<string, string>): Promise<void>;
  kill(id: SessionId): Promise<void>;
  remove(id: SessionId): Promise<void>;
  listRepos(): Promise<RepoInfo[]>;
  addRepo(path: string): Promise<RepoInfo>;
  /** 폴더가 저장소가 아니면 바로 아래 저장소들을 모두 등록한다 */
  addRepos(path: string): Promise<RepoInfo[]>;
  removeRepo(repo: string): Promise<void>;
  /** 저장소(id) 안의 흔한 자리(favicon, logo, Tauri 아이콘 …)에서 찾은 아이콘. 없으면 null */
  repoIcon(repo: string): Promise<RepoIcon | null>;
  /** 사이드바 워크스페이스. 기본이 늘 들어 있고, 프로젝트는 저마다 꼭 한 워크스페이스에 든다 */
  listGroups(): Promise<RepoGroup[]>;
  /** 워크스페이스 목록을 통째로 바꾸고 데몬이 맞춘 목록을 돌려받는다 (빈 id 는 새로 붙는다. 빠진 워크스페이스의 프로젝트는 기본으로) */
  setGroups(groups: RepoGroup[]): Promise<RepoGroup[]>;
  listWorktrees(): Promise<WorktreeInfo[]>;
  createWorktree(repo: string, branch: string, opts?: { base?: string; name?: string; parent?: string }): Promise<WorktreeInfo>;
  /** 이름·고정·부모를 바꾼다. 준 것만 바꾼다. parent 를 null 로 주면 부모에서 뗀다 */
  updateWorktree(path: string, change: { name?: string; pinned?: boolean; parent?: string | null; group?: string | null }): Promise<void>;
  /**
   * 프로젝트 하나의 워크트리 그룹 목록을 통째로 바꾸고 데몬이 맞춘 저장소를 돌려받는다 (빈 id 는 새로 붙는다. 빠진 그룹의 워크트리는 그룹 밖으로).
   * 데몬 부 판 `WORKTREE_GROUPS_PROTOCOL_MINOR` 부터 된다
   */
  setWorktreeGroups(repo: string, groups: WorktreeGroup[]): Promise<RepoInfo>;
  /**
   * 저장소 티켓 보드 요청. board 는 TicketBoard, ticket/create/update/move/comment/link 는 TicketDetail,
   * delete 는 null 을 돌려준다. 데몬 부 판 `TICKETS_PROTOCOL_MINOR` 부터 된다
   */
  ticket(op: TicketOp): Promise<TicketBoard | TicketDetail | null>;
  readonly git: GitApi;
  readonly files: FilesApi;
  /** 운영체제 폴더 고르기 창. 고르지 않으면 null */
  pickFolder(): Promise<string | null>;
  /** 보낼 파일(folders 면 폴더)을 고르는 운영체제 창. 고르지 않으면 빈 배열 (데스크톱의 로컬 HostApi 만) */
  pickPaths?(folders: boolean): Promise<string[]>;
  /** Finder 에서 보기 */
  reveal(path: string): Promise<void>;
  /** 시스템 브라우저로 열기 */
  openUrl?(url: string): Promise<void>;
  /**
   * 브라우저 칸 주소를 이 화면에서 열 주소로 바꾼다. 데몬 컴퓨터의 `localhost` 개발 서버면 데몬 대리 주소(토큰 포함)를,
   * 바꿀 필요가 없으면(같은 컴퓨터, 공개 주소) null 을 준다. 데몬 부 판 `BROWSER_PROXY_PROTOCOL_MINOR` 부터 된다
   */
  browserProxyUrl?(url: string): Promise<string | null>;
  /** 파일·폴더를 그 종류의 기본 앱으로 열기 (데스크톱만) */
  openPath?(path: string): Promise<void>;
  /**
   * 경로가 있는지 본다. `~` 를 풀고, 상대 경로는 bases(절대 경로) 앞에서부터 붙여 본다.
   * 처음 있는 절대 경로를 돌려주고, 없으면 null (터미널 링크)
   */
  resolvePath(path: string, bases: string[]): Promise<{ path: string; isDir: boolean } | null>;
  /** 세션의 지금 화면 글 (스크롤백 빼고). colors 면 줄마다 색 코드(SGR)가 붙어 온다 */
  readScreen(session: SessionId, colors: boolean): Promise<string>;
  /** claude 가 고를 수 있는 모델 목록 (claude 의 `/model` 창과 같다). 데몬이 claude 에게 물어 온다. 못 얻으면 빈 목록, 옛 데몬은 오류 */
  claudeModels(): Promise<ClaudeModel[]>;
  /** 세션 에이전트 대화 기록에서 사용자가 붙여 보낸 그림 목록 (보낸 차례대로) */
  agentImages(session: SessionId): Promise<AgentImage[]>;
  /** 그림 하나. thumb 이면 긴 변을 줄인 작은 그림. data 는 base64 */
  agentImage(session: SessionId, id: string, thumb: boolean): Promise<{ mediaType: string; data: string }>;
  /**
   * 세션 에이전트의 대화 기록을 대화 보기용 조각으로 읽는다. known 은 지난 응답의 transcript · offset 이고, 이어 읽을 수 있으면
   * 늘어난 부분만 온다. 아니면 처음부터 읽은 끝의 tail 개가 온다 (0 이면 모두). 옛 데몬은 오류를 낸다.
   * subagent(서브에이전트를 부른 도구 호출 id)를 주면 그 서브에이전트의 대화를 읽는다
   */
  agentChat(session: SessionId, known: { transcript: string; offset: number; stamp?: string } | null, tail: number, subagent?: string): Promise<AgentChat>;
  /**
   * 지금 앞에 있는 창에서 보고 있는 세션들 (보이는 탭의 터미널). 없으면 빈 배열.
   * 데몬은 이 세션들에는 폰 알림(`push.rs`)을 보내지 않는다. 데몬 부 판 `WATCHING_PROTOCOL_MINOR` 부터
   */
  setWatching?(sessions: SessionId[]): Promise<void>;
  /**
   * 세션에 글 · 키를 넣는다 (`send_text` 요청). `input` 과 달리 이 연결에서 터미널로 붙지 않은 세션에도 들어간다.
   * 대화 보기가 쓴다 (터미널에 붙지 않고 그리므로 `input` 으로는 앱을 다시 켠 뒤의 칸에 닿지 않는다)
   */
  sendText(session: SessionId, text: string): Promise<void>;
  /**
   * 글 · 키를 차례로 넣는다. 사이 틈은 데몬이 두어, 보내고 바로 화면을 닫아도 끝까지 들어간다 (데몬 부 버전 `KEYS_PROTOCOL_MINOR` 부터).
   * askedAt 을 주면 에이전트가 그때(`agent.updated_at`)부터 묻던 것을 아직 묻고 있을 때만 넣는다
   */
  sendKeys?(session: SessionId, keys: KeyStep[], askedAt?: number): Promise<void>;
  /**
   * 구조화 claude 세션에 사용자 글 · 슬래시 명령을 보낸다 (데몬 부 판 `STRUCTURED_CHAT_PROTOCOL_MINOR` 부터).
   * images 는 `savePasteImage` 가 준 파일 경로, uuid 는 화면이 대기 · 취소와 짝지을 값이다
   */
  chatSend(session: SessionId, message: { text: string; images?: string[]; uuid?: string | null; priority?: "now" | "next" | "later" | null }): Promise<void>;
  /** 구조화 세션이 답을 기다리는 제어 요청(권한 · 질문 · 다이얼로그)에 답한다 */
  chatAnswer(session: SessionId, answer: { request_id: string; behavior: "allow" | "deny"; updated_input?: unknown; message?: string | null }): Promise<void>;
  /** 구조화 세션에 claude 제어 요청(모델 · 권한 모드 · 중단 · 되감기 …)을 보낸다. claude 의 응답 값(없으면 null)을 돌려준다 */
  chatControl(session: SessionId, control: ChatControlOp): Promise<unknown>;
  /** 대화 보기 입력창에 쓰다 만 글 (데몬이 든다). 옛 데몬은 오류를 낸다 */
  getChatDraft(session: SessionId): Promise<ChatDraftWire>;
  /** 쓰다 만 글을 바꾼다. 데몬이 든 것이 더 새것이면 그것을 돌려준다 */
  setChatDraft(session: SessionId, draft: ChatDraftWire): Promise<ChatDraftWire>;
  /** 세션 에이전트의 폴더에서 claude 가 `/` 목록에 올리는 스킬 · 사용자 명령 (내장 명령은 뺀다). 처음에는 몇 초 걸린다. 옛 데몬은 오류를 낸다 */
  claudeCommands(session: SessionId): Promise<ClaudeCommand[]>;
  /** 세션 에이전트와 같은 프로젝트에서 이어 갈 수 있는 지난 대화, 최근 것부터 (지금 대화는 뺀다). 옛 데몬은 오류를 낸다 */
  agentSessions(session: SessionId): Promise<AgentSession[]>;
  /** 붙여넣은 그림을 데몬 쪽 임시 파일로 쓰고 그 경로를 돌려준다. data 는 base64 */
  savePasteImage(data: string, ext: string): Promise<string>;
  /** 붙인 파일(그림 말고)을 데몬 쪽 임시 파일로 쓰고 그 경로를 돌려준다. data 는 base64. 옛 데몬은 오류를 낸다 */
  savePasteFile(data: string, name: string): Promise<string>;
  /**
   * 이 컴퓨터 클립보드에 글을 쓴다 (터미널 프로그램이 OSC 52 로 보낸 복사). 누름 없이 와도 써야 해서 껍데기가 직접 쓴다.
   * 없으면 화면이 `navigator.clipboard` 로 쓴다
   */
  writeClipboard?(text: string): Promise<void>;
  /** 세션 셸 밑에서 이름이 names 에 든 프로세스(에이전트)가 도는 세션들 */
  runningAgents(sessions: SessionId[], names: string[]): Promise<{ session: SessionId; name: string }[]>;
  /** 세션마다 셸 밑 프로세스 · CPU · 메모리와 LISTEN 포트 (데몬 부 판 `PROCESSES_PROTOCOL_MINOR` 부터) */
  listProcesses(): Promise<ProcessReport>;
  /**
   * 포트를 연 프로세스 하나에 SIGTERM 을 보낸다. 데몬이 다시 읽어 아직 그 포트에서 LISTEN 이고 세션 · 워크트리 것일 때만 보낸다
   * (데몬 부 판 `PROCESSES_PROTOCOL_MINOR` 부터). `force` 면 SIGKILL (`FORCE_STOP_PROTOCOL_MINOR` 부터, 옛 데몬은 SIGTERM)
   */
  stopProcess(pid: number, port: number, force?: boolean): Promise<void>;
  /** 브라우저 칸을 지원하는 껍데기만 둔다 */
  readonly browser?: BrowserHost;
  /**
   * 워크트리를 지운다. force 는 바뀐 파일이 있어도 지우기, forceBranch 는 합치지 않은 브랜치도 지우기.
   * 알릴 것(예: 합치지 않은 브랜치를 남겼다)이 있으면 그 글, 없으면 빈 글을 돌려준다
   */
  removeWorktree(repo: string, path: string, opts: { force: boolean; deleteBranch: boolean; forceBranch?: boolean }): Promise<string>;
  /**
   * 설치된 글꼴의 면(굵기, 기울임) 목록. 화면이 이것을 웹 글꼴로 등록한다.
   * WebKit 처럼 사용자 설치 글꼴을 웹에 숨기는 껍데기에서 필요하다. 없으면 빈 목록.
   */
  fontFaces?(family: string): Promise<FontFaceInfo[]>;
  /** 글꼴 면 하나의 `FontFace` 소스 (파일 내용, 또는 브라우저가 받아 캐시하는 `url(…)`) */
  fontSource?(face: FontFaceInfo): Promise<ArrayBuffer | string>;
  /**
   * 앱 화면 전체 배율 (1 이 원래 크기). 껍데기가 웹뷰 확대를 지원할 때만 있다.
   * 없으면(웹) 브라우저가 ⌘+ ⌘- 로 스스로 확대한다
   */
  setUiZoom?(scale: number): Promise<void>;
  /**
   * 화면 보호기 잠금 암호를 잊었을 때 푸는 길. 데이터 폴더의 `idle-lock-reset` 파일이 있으면 지우고 requested 를 돌려준다.
   * path 는 그 파일 자리 (잠금 화면 안내에 쓴다). 파일을 볼 수 없는 껍데기(웹)에는 없다
   */
  idleLockReset?(): Promise<{ requested: boolean; path: string }>;
  /** 배치. workspace 를 비우면 모두 */
  getLayout(workspace?: string): Promise<WorkspaceLayout[]>;
  /** 배치를 바꾼다. 바뀐 배치와 새로 만든 칸을 돌려준다 */
  layout(op: LayoutOp): Promise<LayoutResult>;
  layoutBatch(ops: LayoutOp[]): Promise<LayoutResult>;
  /** 데몬 엔진의 기본 터미널 색 (아직 정한 적 없으면 null) */
  getTerminalColors(): Promise<TerminalColors | null>;
  setTerminalColors(colors: TerminalColors): Promise<void>;
  /** Orca 에 등록한 저장소·워크트리 이름·claude 세션 (읽기만) */
  scanOrca(): Promise<OrcaScan>;
  /** 이 claude 세션으로 떠 있는 claude 를 끝낸다 (Orca 에서 옮겨 올 때) */
  stopClaudeSession(sessionId: string): Promise<void>;
  /** 에이전트를 띄울 때 붙일 옵션 (데몬이 들고 있다) */
  getAgentSettings(): Promise<AgentSettingsState>;
  setAgentSettings(settings: AgentSettings): Promise<AgentSettingsState>;
  /** 프로파일 공급자의 모델 목록 API(`/v1/models` 등)를 불러 정규화한다. 데몬 부 판 `CLAUDE_PROFILE_MODELS_PROTOCOL_MINOR` 부터 */
  claudeProfileModels?(profile: ClaudeProfile): Promise<ClaudeProfileModel[]>;
  /** 사용자 로그인 셸 PATH 에 있는 명령만 돌려준다 (설치된 에이전트 찾기) */
  findCommands(names: string[]): Promise<string[]>;
  /**
   * 운영체제에서 파일을 창으로 끌어 놓았다. 놓은 자리는 창 왼쪽 위 기준 CSS 픽셀.
   * 지원하지 않는 껍데기는 두지 않는다. 돌려준 함수로 끊는다
   */
  onFileDrop?(cb: (paths: string[], x: number, y: number) => void): () => void;
  /** 운영체제 알림을 띄운다. 누르면 onNotificationClick 으로 그 세션을 알린다. 지원하지 않는 껍데기는 두지 않는다 */
  notify?(n: { title: string; subtitle?: string; body: string; session: number; sound: boolean }): Promise<void>;
  onNotificationClick?(cb: (session: number) => void): () => void;
  /**
   * Finder · 파일 탐색기에서 "다음으로 열기 → thuminal" 로 연 파일 (이 컴퓨터 절대 경로).
   * 구독하기 전에 받은 것(파일로 앱이 켜졌을 때)도 구독하자마자 넘긴다. 데스크톱 껍데기의 로컬 HostApi 만
   */
  onOpenFiles?(cb: (paths: string[]) => void): () => void;
  /** 원격 접속 설정 (데스크톱 껍데기만) */
  readonly remote?: RemoteApi;
  /** 이 컴퓨터의 OS 권한 (데스크톱 껍데기의 로컬 데몬만) */
  readonly permissions?: PermissionsApi;
  readonly autostart?: AutostartApi;
  /** 컴퓨터끼리 클립보드 공유 */
  readonly clipboard?: ClipboardApi;
  /** 컴퓨터 · 폰끼리 파일 보내기 */
  readonly transfers?: TransfersApi;
  readonly transferWire?: TransferWire;
  /** 원격 호스트 관리 (데스크톱 껍데기의 로컬 HostApi 만) */
  readonly hosts?: RemoteHostsApi;
  /** 원격으로 붙은 껍데기(웹)나 원격 호스트 HostApi 인지. 화면이 운영체제 기능(폴더 고르기 등)을 대신할 때 본다 */
  readonly isRemote?: boolean;
  /** 원격 호스트 HostApi 면 그 호스트 id (`RemoteHost.id`). 로컬과 웹은 없다 */
  readonly hostId?: string;
  /** Dock 배지 숫자 (0 이면 지운다) */
  setBadge?(count: number): Promise<void>;
  /** 이 HostApi 가 가리키는 컴퓨터의 앱을 원격으로 업데이트하기 (데몬 부 버전 `APP_UPDATE_PROTOCOL_MINOR` 부터) */
  readonly appUpdate?: AppUpdateApi;
  /** 앱 업데이트 (데스크톱 껍데기의 로컬 HostApi 만) */
  readonly updates?: UpdatesApi;
  /** 데몬 이벤트 구독. 돌려준 함수로 끊는다 */
  onEvent(cb: (e: DaemonEvent) => void): () => void;
}

/** 새 앱 버전 */
export interface AppUpdate {
  version: string;
  /** 지금 버전 */
  current: string;
  notes: string | null;
  /** 업데이트할 때 떠 있는 데몬을 다시 시작하는지. 새 버전의 데몬 빌드 정보를 읽지 못했으면 null */
  daemon_restart: boolean | null;
}

/** 업데이트 설치 진행. 내려받는 동안 download 가 여러 번, 다 받으면 install 이 한 번 온다 */
export type UpdateProgress = { phase: "download"; downloaded: number; total: number | null } | { phase: "install" };

/** 그 컴퓨터의 앱이 스스로 새 버전을 받아 설치하고 다시 켜지게 한다. 진행은 `app_update_changed` 로 온다 */
export interface AppUpdateApi {
  status(): Promise<AppUpdateStatus>;
  /** 하는 중이면 지금 상태를 준다. 앱이 꺼져 있으면 데몬이 켠다 */
  start(): Promise<AppUpdateStatus>;
}

/** 앱 업데이트: GitHub Release 의 latest.json 을 보고, 서명을 확인해 설치한다 */
export interface UpdatesApi {
  /** 지금 앱 버전 */
  version(): Promise<string>;
  /** 새 버전이 있으면 그것, 없으면 null */
  check(): Promise<AppUpdate | null>;
  /** 확인한 새 버전을 내려받아 설치하고 앱을 다시 시작한다. 데몬은 새 앱이 뜬 뒤 빌드가 다를 때만 다시 시작한다. onProgress 로 진행을 받는다 */
  install(onProgress?: (p: UpdateProgress) => void): Promise<void>;
}
