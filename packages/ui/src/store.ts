// 화면 상태 (zustand 하나) 와 그 상태를 바꾸는 동작.
//
// - 저장소, 워크트리, git 상태, 세션, 배치는 데몬 것을 받아 들고 있기만 한다. 배치는 데몬이 바꾸고 이벤트로 알린다.
// - 고른 워크트리, 열린 창, 플로팅 패널 자리, 테마 설정처럼 화면에만 있는 것은 여기서 정한다.
// - 터미널 컨트롤러(엔진, 붙기)는 상태가 아니라서 zustand 밖에 둔다.
// - 호스트(데몬)마다 AppModel 이 하나다. 로컬이 root 이고, 원격 컴퓨터마다 자식 모델을 root 가 만든다.
//   세션·칸·탭 번호와 워크트리 경로는 호스트마다 따로라 모델이 갈라 든다. 창 전체 상태(`WINDOW_KEYS`: 테마, 글꼴, 플로팅,
//   창, 알림 설정, 사이드바, 읽은 때, 최근 목록, 고른 호스트 …)는 root 가 들고 자식 store 에 그대로 비춘다.
//   자식이 그 키를 바꾸면 root 로 보낸다. 고른 곳은 (activeHost, 그 모델의 active) 다.

import { createContext, useContext } from "react";
import { useStore } from "zustand";
import { createStore, type StoreApi } from "zustand/vanilla";

import {
  APP_UPDATE_PROTOCOL_MINOR,
  type AppUpdateStatus,
  baseName,
  type ClaudeProfile,
  type ClipboardApi,
  type ClipboardStatus,
  type Transfer,
  type Transfers,
  TRANSFER_PROTOCOL_MINOR,
  CLIPBOARD_PROTOCOL_MINOR,
  type DaemonEvent,
  DEFAULT_GROUP,
  FLOATING_WORKSPACE,
  type GitStatus,
  isAbsolutePath,
  isWorktreeWorkspace,
  type LayoutOp,
  OTHER_WORKSPACE,
  OUTSIDE_FILES_PROTOCOL_MINOR,
  type PaneRef,
  WATCHING_PROTOCOL_MINOR,
  WORKTREE_GROUPS_PROTOCOL_MINOR,
  type RemoteHost,
  type RemoteHostState,
  type RepoGroup,
  type RepoInfo,
  SCREEN_PROTOCOL_MINOR,
  VIRTUAL_SCREEN_PROTOCOL_MINOR,
  type ScreenWatcher,
  type TailnetHost,
  type SessionId,
  type SessionInfo,
  type OrcaSession,
  type Side,
  type Spawn,
  type Tab,
  type WorkspaceId,
  type WorkspaceLayout,
  type WorktreeGroup,
  type WorktreeInfo,
} from "@thuminal/term-core";

import type { AppUpdate, RemoteApi, UpdateProgress } from "@thuminal/term-core";
import { waitsForAgents } from "./agent-status";
import { AGENTS, resumeLine } from "./agents";
import { bootFinish, bootTrack } from "./boot";
import { pageKey, pageStore, setPage } from "./browser-state";
import { DEFAULT_GROUP_NAME, moveRepo, NEW_GROUP_NAME, normalizeGroups, removeGroup, shiftGroup } from "./groups";
import { activeTab, focusedPane, paneOfSession, panesOf, sameDoc, sessionsOf } from "./layout";
import type { Services } from "./services";
import type { LinkTarget } from "./links";
import { logNotice, markNoticesRead } from "./notice-log";
import { chatCapable, chatChanged, chatDraftChanged, chatKey, chatPatched, chatReconnected, chatRemoved, chatSupported, chatViewStore, setAgentView } from "./chat/chat-state";
import { ticketsChanged } from "./tickets/board";
import { allowed, loadNotifySettings, type Notice, noticeFor, type NotifySettings, saveNotifySettings, teammatePending } from "./notifications";
import { replayEvents } from "./reload";
import { tabTitle } from "./tab-title";
import { TerminalController } from "./terminal-controller";
import { hostUpdateBody, updateConfirmBody } from "./update-copy";
import { newer } from "./version";
import type { ResolvedLink } from "./terminal-link-hover";
import {
  clampFontSize,
  loadTerminalFont,
  loadZoom,
  nextUiZoom,
  registerTerminalFonts,
  saveTerminalFont,
  saveZoom,
  terminalFontsLoaded,
  type TerminalFont,
  type Zoom,
} from "./terminal-font";
import { applyTheme, loadThemeSettings, saveThemeSettings, type ThemeSettings } from "./theme";
import { effectiveGroup, repoGroups, shiftWorktreeGroup } from "./worktree-groups";
import { IS_MAC, IS_WINDOWS } from "./platform";
import { transferNotice } from "./transfer/text";

export { FLOATING_WORKSPACE, OTHER_WORKSPACE };

/** 프로파일 이름 · 별칭으로 쓸 수 있는지 (데몬 `valid_profile_name` 과 같다) */
export function validProfileName(s: string): boolean {
  return !!s && s.length <= 32 && !s.startsWith("-") && /^[A-Za-z0-9_-]+$/.test(s);
}

/** 별칭 명령으로 쓸 수 있는지 (셸 함수 이름) */
export function validProfileAlias(s: string): boolean {
  return validProfileName(s) && /^[A-Za-z_]/.test(s) && s !== "claude" && s !== "agy";
}

/** 플로팅 터미널 세션 꼬리표 (데몬이 이 꼬리표로 플로팅 워크스페이스에 넣는다) */
export const FLOATING_LABEL = "floating";

/** 오른쪽 사이드바의 탭 (null 이면 닫혀 있다) */
export type Panel = "files" | "changes" | "search" | null;

export interface NewWorktree {
  repo: string;
  name: string;
  branch: string;
  base?: string;
  /** 처음 띄울 것 */
  start: "shell" | "claude" | "none";
  /** 이 워크트리의 하위 워크트리로 만든다 */
  parent?: string;
  /** 만들면 이 티켓에 연결한다 */
  ticketKey?: string;
  /** claude 를 실행하면서 처음 시킬 말 (`COMPARE_PROTOCOL_MINOR` 부터) */
  prompt?: string;
}

/** 처음 설정 창을 이미 보였는지 (localStorage) */
const SETUP_SEEN_KEY = "thuminal.setup-seen";
/** 처음 한 번 켰다. 그 뒤로 꺼져 있으면 사용자가 끈 것이다 */
const AUTOSTART_KEY = "thuminal.autostart-decided";
const VIRTUAL_SCREEN_KEY = "thuminal.virtual-screen-decided";

/** 설정창의 칸. remote 는 이 컴퓨터 원격 접속, hosts 는 내가 붙는 원격 컴퓨터 */
export type SettingsSection = "theme" | "font" | "keys" | "agent" | "notify" | "idle" | "remote" | "hosts" | "clipboard" | "permissions" | "about";

export type Dialog =
  | { kind: "new-worktree"; repo: string; parent?: string; ticketKey?: string; ticketTitle?: string }
  | { kind: "delete-worktree"; worktree: WorktreeInfo }
  /** 워크트리 그룹 만들기(`add` 워크트리를 넣는다) · 이름과 색 바꾸기(`group`) */
  | { kind: "worktree-group"; repo: string; group?: WorktreeGroup; add?: string }
  | { kind: "jump" }
  /** 클립보드 기록 */
  | { kind: "clipboard" }
  /** 컴퓨터 · 폰끼리 파일 보내기. peer 를 주면 그 기기를 골라 둔다 */
  | { kind: "transfers"; peer?: string }
  /** section 이 있으면 그 칸을 펴서 연다 */
  | { kind: "settings"; section?: SettingsSection }
  /** ⌘⇧O: 지금 워크트리의 Markdown 파일을 골라 연다 */
  | { kind: "open-markdown" }
  | { kind: "import-orca" }
  /** 첫 실행 때 한 번 보이는 설정: 기본으로 켠 기능과 허용할 권한 */
  | { kind: "setup" }
  /** 되돌릴 수 없는 일을 하기 전에 묻는 창 */
  /** back: 답한 뒤 돌아갈 창 (설정창에서 물었으면 설정창) */
  /** cancel: 취소 단추 글과 취소했을 때 할 일 · gentle: 잃는 것이 없는 물음 (붉은 단추를 쓰지 않는다) */
  | { kind: "confirm"; title: string; body: string; action: string; run: () => void; back?: Dialog; cancel?: { label: string; run: () => void }; gentle?: boolean }
  | null;

export interface FloatingRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface FloatingState {
  open: boolean;
  /** 창 오른쪽 아래 기준이 아니라 창 왼쪽 위 기준 자리 (CSS 픽셀). null 이면 처음 자리 */
  rect: FloatingRect | null;
  maximized: boolean;
  /** 패널이 비추는 호스트 ("" 는 이 컴퓨터). 원격 컴퓨터의 플로팅 워크스페이스도 이 패널에 띄운다 */
  host: string;
}

/** 세션 하나를 마지막으로 본 기록. 세션 번호가 다시 쓰여도 다른 세션으로 오인하지 않게 만든 때를 같이 둔다 */
export interface SeenSession {
  at: number;
  created: number;
}

export interface AppState {
  repos: RepoInfo[];
  /** 사이드바 워크스페이스(프로젝트 묶음), 데몬이 준 그대로. 그릴 때는 `normalizeGroups` 로 저장소 목록에 맞춘다 */
  groups: RepoGroup[];
  worktrees: WorktreeInfo[];
  sessions: Record<SessionId, SessionInfo>;
  status: Record<string, GitStatus>;
  layouts: Record<WorkspaceId, WorkspaceLayout>;
  /** 고른 워크스페이스 (워크트리 경로나 OTHER_WORKSPACE) */
  active: WorkspaceId;
  panel: Panel;
  /** 오른쪽 사이드바 폭 (CSS 픽셀). 다시 켜도 남는다 */
  rightWidth: number;
  /** 워크트리마다 쓰다 만 커밋 메시지 (워크트리를 바꿔도 남는다) */
  commitDrafts: Record<string, string>;
  floating: FloatingState;
  /** 키보드가 가는 곳 */
  focusArea: "main" | "floating";
  dialog: Dialog;
  theme: ThemeSettings;
  /** 터미널 글꼴 설정 (설정창) */
  terminalFont: TerminalFont;
  /** ⌘+ ⌘- 로 바꾼 터미널 글자 크기와 앱 화면 배율 */
  zoom: Zoom;
  /** 시스템 다크 모드 여부 (테마 설정이 시스템 따라가기일 때 쓴다) */
  systemDark: boolean;
  sidebarWidth: number;
  /** ⌘B 로 사이드바를 접는다 */
  sidebarOpen: boolean;
  /** 로그인 셸 PATH 에서 찾은 에이전트 명령 (새 탭 메뉴에 보인다) */
  agents: string[];
  /** 데몬 `agent-settings.json` 의 claude 프로파일들 (새 탭 메뉴에 보인다) */
  claudeProfiles: ClaudeProfile[];
  /** 세션마다 마지막으로 본 때 (ms)와 그 세션의 만든 때. 키는 `<호스트>|<세션>` (로컬은 세션 번호). 다시 켜도 남는다 */
  seenSessions: Record<string, SeenSession>;
  /** 터미널 알림(OSC 9 · 777)처럼 세션 정보에 남지 않는 알릴 일. 본 때가 아니라 보았는지로 지운다 */
  sessionPings: Record<string, SeenSession>;
  /** 옛 버전의 워크스페이스별 마지막으로 본 때. 세션 기록이 없을 때만 쓴다 */
  seen: Record<string, number>;
  /** 최근에 고른 곳의 `placeKey` (앞이 가장 최근). ⌘J 빈 검색이 이 순서로 보인다 */
  recent: string[];
  /** 만드는 중인 워크트리 */
  creating: { repo: string; branch: string }[];
  /** 알림 설정 */
  notify: NotifySettings;
  /** 에이전트 팀 패널을 펼쳤는지, 어느 팀원이 키보드를 받는지 (리더 세션마다) */
  teams: Record<SessionId, TeamView>;
  /** 붙인 그림 팝업을 펼친 세션. 팀 팝업과 한 칸에 하나만 열린다 */
  gallery: Record<SessionId, boolean>;
  /** 메인 면에 보이는 호스트 (""는 로컬, 아니면 원격 호스트 id). 창 전체 상태 */
  activeHost: string;
  /** 열린 창(dialog)이 다룰 호스트. 창 전체 상태 */
  dialogHost: string;
  /** 등록한 원격 컴퓨터와 연결 상태 (껍데기가 알려 준 그대로). 창 전체 상태 */
  remoteHosts: RemoteHost[];
  /** 이 컴퓨터 화면을 보고 있는 다른 컴퓨터들 */
  screenWatchers: ScreenWatcher[];
  /** 꺼져 있거나 답이 없지만 깨울 수 있는 컴퓨터들 (Tailscale 기기 id) */
  wakeable: string[];
  /** 컴퓨터끼리 클립보드 공유. 데몬이 옛 버전이거나 토큰으로 붙어 볼 수 없으면 null. 창 전체 상태 (root 의 데몬 것) */
  clipboard: ClipboardStatus | null;
  /** 클립보드 기록이 바뀔 때마다 는다 (열린 기록 창이 다시 읽는다) */
  clipsChanged: number;
  /** 받는 중인 클립보드 기록마다 받은 바이트 */
  clipProgress: Record<number, number>;
  /** 컴퓨터 · 폰끼리 파일 보내기. 데몬이 옛 버전이거나 토큰으로 붙어 쓸 수 없으면 null. 창 전체 상태 (root 의 데몬 것) */
  transfers: Transfers | null;
  /** 데몬에 다시 붙을 때마다 는다 (세션 번호가 같아도 다시 붙게 한다) */
  generation: number;
  /** 오른쪽 아래에 쌓아 띄우는 오류 · 알릴 것 (뒤가 가장 최근). 창 전체 상태 */
  toasts: Toast[];
  /** 새 앱 버전 (데스크톱 껍데기만 확인한다) */
  update: AppUpdate | null;
  /** 설치 중인 업데이트와 진행. asked 면 다른 컴퓨터가 부탁한 것이다. 앱이 다시 시작될 때까지 오른쪽 아래에 띄운다 */
  updating: { version: string; progress: UpdateProgress | null; asked?: boolean } | null;
  /** 이 앱의 버전 */
  appVersion: string | null;
  /** 컴퓨터마다(호스트 id, 이 컴퓨터는 "") 깔린 앱 버전과 원격 업데이트 진행. 옛 데몬의 컴퓨터는 없다 */
  appUpdates: Record<string, AppUpdateStatus>;
}

/** 에이전트 팀 팝업 (리더 세션마다). 목록 → 팀원 하나(터미널) → 뒤로 목록 */
export interface TeamView {
  open: boolean;
  /** 팝업에 띄운 팀원. null 이면 목록 */
  mate: SessionId | null;
  /** 팝업의 팀원이 키보드를 받는다 (리더를 누르면 리더로 돌아간다) */
  keys: boolean;
}

/** 팀원 세션 꼬리표 (데몬 teams.rs 와 같다) */
export const TEAM_LEADER_LABEL = "team.leader";
export const TEAM_NAME_LABEL = "team.name";
export const TEAM_COLOR_LABEL = "team.color";
export const TEAM_PANE_LABEL = "team.pane";

/** 리더 세션의 팀원들 (claude 가 만든 차례대로) */
export function teammatesOf(sessions: Record<SessionId, SessionInfo>, leader: SessionId): SessionInfo[] {
  const order = (s: SessionInfo) => Number(s.labels[TEAM_PANE_LABEL]?.slice(1)) || s.id;
  return Object.values(sessions)
    .filter((s) => s.labels[TEAM_LEADER_LABEL] === String(leader))
    .sort((a, b) => order(a) - order(b));
}

const DEFAULT_TEAM_VIEW: TeamView = { open: false, mate: null, keys: false };
/** 늘 같은 객체를 돌려준다 (zustand 선택자로 쓴다) */
export const teamView = (s: AppState, leader: SessionId): TeamView => s.teams[leader] ?? DEFAULT_TEAM_VIEW;

export const worktreeTitle = (w: WorktreeInfo) => w.name || w.branch || baseName(w.path);

const FLOATING_KEY = "thuminal.floating";
const SIDEBAR_KEY = "thuminal.sidebarWidth";
const SEEN_KEY = "thuminal.seen";
const SEEN_SESSIONS_KEY = "thuminal.seenSessions";
const SESSION_PINGS_KEY = "thuminal.sessionPings";
const SIDEBAR_OPEN_KEY = "thuminal.sidebarOpen";
const RECENT_KEY = "thuminal.recent";
const RIGHT_WIDTH_KEY = "thuminal.rightWidth";
const RIGHT_TAB_KEY = "thuminal.rightTab";

function loadJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    return raw ? { ...fallback, ...JSON.parse(raw) } : fallback;
  } catch {
    return fallback;
  }
}

const byId = (id: number): PaneRef => ({ by: "id", value: id });

/** 창 하나에 하나만 있는 상태. 자식(원격 호스트) 모델은 root 것을 비춰 들고, 바꾸면 root 로 보낸다 */
export const WINDOW_KEYS = [
  "panel",
  "rightWidth",
  "floating",
  "focusArea",
  "dialog",
  "dialogHost",
  "theme",
  "terminalFont",
  "zoom",
  "systemDark",
  "sidebarWidth",
  "sidebarOpen",
  "seenSessions",
  "sessionPings",
  "seen",
  "recent",
  "notify",
  "activeHost",
  "remoteHosts",
  "screenWatchers",
  "wakeable",
  "clipboard",
  "clipsChanged",
  "clipProgress",
  "transfers",
  "toasts",
  "update",
  "updating",
  "appVersion",
  "appUpdates",
] as const satisfies readonly (keyof AppState)[];
const WINDOW_KEY_SET = new Set<string>(WINDOW_KEYS);

/** 오른쪽 아래 카드 하나 */
export interface Toast {
  id: number;
  kind: "error" | "notice";
  text: string;
  action?: { label: string; run: () => void };
}
const MAX_TOASTS = 4;
let nextToast = 1;

/** 호스트 안 워크스페이스를 창 전체에서 가르는 키. 로컬은 워크스페이스 그대로, 원격은 `<호스트 id>|<워크스페이스>` */
export function placeKey(host: string, ws: WorkspaceId): string {
  return host ? `${host}|${ws}` : ws;
}

/** 세션마다 읽은 때를 저장하는 키. 로컬은 세션 번호, 원격은 호스트를 앞에 붙인다 */
export function sessionSeenKey(host: string, session: SessionId): string {
  return host ? `${host}|${session}` : String(session);
}

/** `placeKey` 를 되돌린다. 원격 호스트 id 는 16진수라 로컬 경로(`/…`)·floating·other 와 겹치지 않는다 */
export function parsePlace(key: string): { host: string; ws: WorkspaceId } {
  const m = /^([0-9a-zA-Z]+)\|(.*)$/s.exec(key);
  return m && !isAbsolutePath(key) ? { host: m[1], ws: m[2] } : { host: "", ws: key };
}

/** 원격 호스트 연결 상태 이름 (사이드바 배지, 메인 면 띠) */
export const HOST_STATE_LABEL: Record<RemoteHostState, string> = {
  connected: "연결됨",
  connecting: "연결 중",
  disconnected: "끊김",
  unauthorized: "확인 안 됨",
  version_mismatch: "버전이 다름",
};

/** 그 컴퓨터의 데몬이 원격 제어를 아는 버전이다. 옛 데몬에는 단추를 보이지 않는다 */
export const canOpenScreen = (h: RemoteHost) => (h.protocol?.[1] ?? 0) >= SCREEN_PROTOCOL_MINOR;

/** 꺼져 있거나 답이 없고, 랜카드 주소를 알아 깨워 볼 수 있다. 막 잠든 컴퓨터는 Tailscale 이 얼마 동안 켜진 것으로 본다 */
export const canWake = (h: TailnetHost) => !!h.wakeable && (h.state === "offline" || h.state === "silent");

/** 업데이트하는 중이다 */
export const updateBusy = (u: AppUpdateStatus | undefined) => !!u && ["waiting", "checking", "downloading", "installing"].includes(u.phase);

/** 여기서 업데이트할 수 있는 컴퓨터다: 데몬이 부탁을 알아듣고, 그 앱이 이 앱이 아는 가장 새 버전보다 낮다 */
export function canUpdateHost(s: Pick<AppState, "update" | "appVersion" | "appUpdates">, h: RemoteHost): boolean {
  const u = s.appUpdates[h.id];
  return h.state === "connected" && !!u && !updateBusy(u) && newer(s.update?.version ?? s.appVersion, u.app);
}

/** 그 컴퓨터나 이 컴퓨터에서 고쳐야 풀리는 상태 (계정이 다르거나 버전이 다르다) */
export const hostStateIsError = (s: RemoteHostState) => s === "unauthorized" || s === "version_mismatch";

/** 원격 호스트 알림을 누르면 돌아올 번호를 이 수부터 센다 (로컬 세션 번호와 겹치지 않게) */
const REMOTE_NOTICE_BASE = 1_000_000_000;
const NOTICE_IDS_KEY = "thuminal.noticeIds";

export class AppModel {
  readonly store: StoreApi<AppState>;
  /** 로컬 모델 (창 전체 상태의 주인). root 면 자기 자신 */
  readonly root: AppModel;
  /** 이 모델의 호스트. 로컬은 "", 원격은 호스트 id */
  readonly hostKey: string;
  private readonly controllers = new Map<SessionId, TerminalController>();
  private timers: number[] = [];
  private unsubscribe: (() => void) | null = null;
  /** 원격 호스트 모델 (root 만 든다) */
  private readonly children = new Map<string, AppModel>();

  /** parent 를 주면 그 root 아래 원격 호스트 모델이 된다 (`services.host` 는 그 호스트 HostApi) */
  constructor(
    readonly services: Services,
    parent?: AppModel,
  ) {
    this.root = parent?.root ?? this;
    this.hostKey = parent ? (services.host.hostId ?? "") : "";
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    this.store = createStore<AppState>(() => ({
      repos: [],
      groups: [],
      worktrees: [],
      sessions: {},
      status: {},
      layouts: {},
      active: OTHER_WORKSPACE,
      panel: null,
      rightWidth: Number(localStorage.getItem(RIGHT_WIDTH_KEY)) || 300,
      commitDrafts: {},
      floating: { ...loadJson<FloatingState>(FLOATING_KEY, { open: false, rect: null, maximized: false, host: "" }), open: false, host: "" },
      focusArea: "main",
      dialog: null,
      theme: loadThemeSettings(),
      terminalFont: loadTerminalFont(),
      zoom: loadZoom(),
      systemDark: media.matches,
      sidebarWidth: Number(localStorage.getItem(SIDEBAR_KEY)) || 280,
      sidebarOpen: localStorage.getItem(SIDEBAR_OPEN_KEY) !== "0",
      agents: [],
      claudeProfiles: [],
      seenSessions: loadJson<Record<string, SeenSession>>(SEEN_SESSIONS_KEY, {}),
      sessionPings: loadJson<Record<string, SeenSession>>(SESSION_PINGS_KEY, {}),
      seen: loadJson<Record<string, number>>(SEEN_KEY, {}),
      recent: JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]") as string[],
      creating: [],
      notify: loadNotifySettings(),
      teams: {},
      gallery: {},
      activeHost: "",
      dialogHost: "",
      remoteHosts: [],
      screenWatchers: [],
      wakeable: [],
      clipboard: null,
      transfers: null,
      clipsChanged: 0,
      clipProgress: {},
      generation: 0,
      toasts: [],
      update: null,
      updating: null,
      appVersion: null,
      appUpdates: {},
      ...(parent ? pickWindow(this.root.get()) : {}),
    }));
    if (!parent) this.loadNoticeIds();
    if (parent) {
      // 창 전체 상태를 root 에서 비춰 받는다 (root 가 바뀌면 같은 차례 안에 바로 따라 바뀐다)
      this.unmirror = this.root.store.subscribe((st, prev) => {
        const patch: Partial<AppState> = {};
        let changed = false;
        for (const k of WINDOW_KEYS)
          if (st[k] !== prev[k]) {
            (patch as Record<string, unknown>)[k] = st[k];
            changed = true;
          }
        if (changed) this.store.setState(patch);
      });
      return;
    }
    media.addEventListener("change", (e) => {
      this.set({ systemDark: e.matches });
      this.applyTheme();
    });
  }

  private unmirror: (() => void) | null = null;

  get isRoot(): boolean {
    return this.root === this;
  }

  get = () => this.store.getState();

  /** 창 전체 키는 root 로, 나머지는 이 모델 store 로 */
  private set = (p: Partial<AppState> | ((s: AppState) => Partial<AppState>)) => {
    if (this.isRoot) return this.store.setState(p);
    const patch = typeof p === "function" ? p(this.get()) : p;
    const mine: Record<string, unknown> = {};
    const win: Record<string, unknown> = {};
    let m = false;
    let w = false;
    for (const [k, v] of Object.entries(patch)) {
      if (WINDOW_KEY_SET.has(k)) {
        win[k] = v;
        w = true;
      } else {
        mine[k] = v;
        m = true;
      }
    }
    if (w) this.root.store.setState(win as Partial<AppState>);
    if (m) this.store.setState(mine as Partial<AppState>);
  };

  // ---- 호스트 ----

  /** 이 모델 안 워크스페이스의 창 전체 키 (`placeKey`) */
  placeKey = (ws: WorkspaceId): string => placeKey(this.hostKey, ws);

  /** 호스트 모델. "" 는 root(로컬). 없는 원격 호스트면 undefined */
  hostModel(host: string): AppModel | undefined {
    return host ? this.root.children.get(host) : this.root;
  }

  /** 로컬과 원격 호스트 모델 모두 (로컬이 앞) */
  models(): AppModel[] {
    return [this.root, ...this.root.children.values()];
  }

  /** 메인 면에 보이는 호스트 모델 */
  activeModel(): AppModel {
    return this.hostModel(this.root.get().activeHost) ?? this.root;
  }

  /** 키보드 단축키가 다룰 모델: 플로팅 패널에 키보드가 있으면 패널이 비추는 호스트, 아니면 메인 면 호스트 */
  focusedModel(): AppModel {
    const s = this.root.get();
    return s.floating.open && s.focusArea === "floating" ? this.floatingModel() : this.activeModel();
  }

  /** 플로팅 패널이 비추는 호스트 모델 (원격 호스트가 없어졌으면 로컬) */
  floatingModel(): AppModel {
    return this.hostModel(this.root.get().floating.host) ?? this.root;
  }

  /** 이 모델의 플로팅 워크스페이스가 플로팅 패널에 떠 있는지 */
  private floatingShown(s: AppState = this.get()): boolean {
    return s.floating.open && this.floatingModel() === this;
  }

  /** 이 모델 호스트의 연결 상태 (로컬은 늘 connected 로 본다) */
  hostState(s: AppState = this.get()): RemoteHostState {
    if (this.isRoot) return "connected";
    return s.remoteHosts.find((h) => h.id === this.hostKey)?.state ?? "disconnected";
  }

  /** 원격 호스트 이름 (로컬은 "") */
  hostName(s: AppState = this.get()): string {
    if (this.isRoot) return "";
    return s.remoteHosts.find((h) => h.id === this.hostKey)?.name ?? this.hostKey;
  }

  /** 껍데기가 알려 준 원격 호스트 목록에 맞춰 호스트 모델을 만들고 없앤다 (root 만) */
  private syncHosts(list: RemoteHost[]) {
    const hosts = this.services.host.hosts;
    if (!hosts) return;
    for (const h of list) {
      let child = this.children.get(h.id);
      if (!child) {
        child = new AppModel({ ...this.services, host: hosts.forHost(h.id) }, this);
        this.children.set(h.id, child);
        void child.start(this.startOpts);
      }
    }
    for (const [id, child] of [...this.children])
      if (!list.some((h) => h.id === id)) {
        child.stop();
        this.children.delete(id);
      }
    const gone = this.get().activeHost && !list.some((h) => h.id === this.get().activeHost);
    // 플로팅 패널이 비추던 원격 호스트가 없어졌으면 이 컴퓨터 플로팅으로 돌린다
    const floatGone = this.get().floating.host && !list.some((h) => h.id === this.get().floating.host);
    this.set((s) => ({
      remoteHosts: list,
      ...(gone ? { activeHost: "", focusArea: "main" as const } : {}),
      ...(floatGone ? { floating: { ...s.floating, host: "" } } : {}),
    }));
    for (const h of list) this.children.get(h.id)?.hostStateChanged(h.state);
  }

  /** 처음 붙었는데 아직 읽지 못했으면 읽는다. 다시 붙은 것은 `daemon_reconnected` 가 알린다 */
  private hostStateChanged(state: RemoteHostState) {
    if (state === "connected" && !this.loaded && !this.loading) void this.reload();
  }

  /** 데몬 것을 한 번이라도 읽었는지, 읽는 중인지 */
  private loaded = false;
  private loading = false;
  private startOpts: { gitStatus?: boolean } = {};
  /** 창이 앞에 있는지. WebKitGTK 같은 곳에서 `document.hasFocus()` 가 실제 포커스와 어긋날 수 있어 focus · blur 이벤트로 따로 든다 */
  private windowFocused = true;
  /** 이 호스트 데몬에 마지막으로 알린 보고 있는 세션들 ("," 로 이은 키). 폰 알림에서 거르게 한다 */
  private watchingSent: string | null = null;
  /** 데몬이 `set_watching` 을 아는지. 처음 한 번 묻고 다시 붙으면 다시 본다 */
  private watchingSupported: Promise<boolean> | null = null;

  /** gitStatus 를 끄면 git 상태를 주기적으로 읽지 않는다 (폰 화면은 쓰지 않는다) */
  async start(opts: { gitStatus?: boolean } = {}): Promise<void> {
    const host = this.services.host;
    this.startOpts = opts;
    const offDaemon = host.onEvent((e) => this.onEvent(e));
    const offBrowser = host.browser?.onEvent((e) => this.onBrowserEvent(e));
    // 알림 누르기·Dock 배지·원격 호스트 목록은 창 하나의 일이라 root 만 맡는다
    const offClick = this.isRoot ? host.onNotificationClick?.((n) => this.onNoticeClick(n)) : undefined;
    const offBadge = this.store.subscribe(() => {
      this.root.updateBadge();
      this.root.syncNoticesRead();
    });
    const offWatching = this.store.subscribe(() => this.reportWatching());
    // 플로팅 패널은 메인 면에서 고르는 곳이 아니라 select 의 읽음 처리를 타지 않는다. 패널을 열 때와 닫을(다른 호스트로 바꿀) 때
    // 그 호스트의 플로팅 워크스페이스를 읽음으로 한다 (안 하면 한 번 끝난 턴이 사이드바 · Dock 에 계속 안 읽음으로 남는다)
    const offFloatSeen = this.isRoot
      ? this.store.subscribe((st, prev) => {
          if (st.floating.open === prev.floating.open && st.floating.host === prev.floating.host) return;
          // 플로팅 패널을 열고 닫을 때는 그 워크스페이스 전체를 읽음으로 한다. 활성 탭만 읽으면 다른 탭의 알림이 계속 남는다
          if (prev.floating.open) this.hostModel(prev.floating.host)?.markRead(FLOATING_WORKSPACE);
          if (st.floating.open) this.floatingModel().markRead(FLOATING_WORKSPACE);
          // 패널을 닫으면 키보드가 메인으로 돌아온다: 그 호스트의 고른 워크스페이스 활성 탭을 본 것으로 친다
          else {
            const main = this.activeModel();
            main.markActiveTabSeen(main.get().active);
          }
        })
      : undefined;
    // 창이 다시 앞에 오면 보이는 칸을 본 것으로 친다 (탭 안 읽음 · 알림 목록 · 사이드바가 같은 기준을 쓴다)
    const reportAllWatching = () => {
      for (const m of this.root.models()) m.reportWatching();
    };
    const onFocus = () => {
      this.root.windowFocused = true;
      this.markVisibleSeen();
      this.syncNoticesRead();
      reportAllWatching();
    };
    const onBlur = () => {
      this.root.windowFocused = false;
      reportAllWatching();
    };
    const onVisibility = () => {
      reportAllWatching();
      if (document.visibilityState === "hidden") return;
      this.markVisibleSeen();
      this.syncNoticesRead();
    };
    if (this.isRoot) {
      window.addEventListener("focus", onFocus);
      window.addEventListener("blur", onBlur);
      document.addEventListener("visibilitychange", onVisibility);
    }
    const offHosts = this.isRoot ? host.hosts?.onChange((list) => this.syncHosts(list)) : undefined;
    this.unsubscribe = () => {
      offFloatSeen?.();
      offDaemon();
      offBrowser?.();
      offClick?.();
      offBadge();
      offWatching();
      offHosts?.();
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
    };
    // 테마는 데몬 답을 기다리지 않고 입힌다 (엔진 기본색도 터미널이 붙기 전에 맞춘다)
    void this.applyTheme();
    if (this.isRoot) void terminalFontsLoaded().then(() => this.refreshRenderers());
    // 원격이 아직 붙지 않았으면 읽지 않는다. 붙으면 hostStateChanged 가 읽는다
    if (this.isRoot || this.hostState() === "connected") {
      this.loading = true;
      try {
        // 처음 읽는 동안은 시작 화면이 진행 막대로 덮는다 (root 만)
        await this.reloadAll(this.isRoot);
        this.loaded = true;
        this.pickInitial();
      } catch (e) {
        this.failQuiet(e);
      } finally {
        this.loading = false;
      }
    }
    if (this.isRoot) bootFinish();
    // 워크트리 목록을 읽은 뒤에 받는다 (파일로 앱이 켜졌으면 구독하자마자 그 파일이 온다)
    if (this.isRoot) {
      const offOpen = host.onOpenFiles?.((paths) => void this.openOsFiles(paths));
      const off = this.unsubscribe;
      this.unsubscribe = () => {
        off?.();
        offOpen?.();
      };
    }
    if (this.isRoot) {
      // 다 켠 뒤에 보인다. 먼저 띄우면 켜는 동안 읽은 옛 값 때문에 켜진 것이 꺼졌다고 보인다
      void this.turnOnDefaults().then(() => this.showSetup());
      void host.updates?.version().then((appVersion) => this.set({ appVersion }), () => undefined);
    }
    void this.readWakeable();
    if (this.isRoot) void this.readScreenWatchers();
    if (this.isRoot) void this.readClipboard();
    if (this.isRoot) void this.readTransfers();
    if (this.isRoot && host.updates) {
      // 새 앱 버전: 시작하고 조금 뒤 한 번, 그 뒤로 6시간마다
      this.timers.push(window.setTimeout(() => void this.checkUpdate(), 5000));
      this.timers.push(window.setInterval(() => void this.checkUpdate(), 6 * 60 * 60 * 1000));
    }
    if (this.isRoot) {
      this.markVisibleSeen();
      if (this.get().zoom.ui !== 1) void host.setUiZoom?.(this.get().zoom.ui).catch(() => undefined);
    }
    this.reportWatching();
    // 0.1.26 앞 버전은 플로팅 워크스페이스의 읽은 때를 남기지 않았다. 없으면 한 번만 지금으로 남기고 보이는 탭을 읽는다
    if (!(this.placeKey(FLOATING_WORKSPACE) in this.get().seen)) {
      this.set((s) => ({ seen: { ...s.seen, [this.placeKey(FLOATING_WORKSPACE)]: Date.now() } }));
      localStorage.setItem(SEEN_KEY, JSON.stringify(this.root.get().seen));
      this.markActiveTabSeen(FLOATING_WORKSPACE);
    }
    if (this.loaded) this.findAgents();
    if (opts.gitStatus === false) return;
    void this.refreshStatus();
    if (IS_WINDOWS) {
      // Windows: git 을 띄울 때마다 커널 자원이 새는 문제가 있어 폴링을 크게 줄인다.
      // 보이는 창에서 지금 워크트리만 5초(포커스가 없으면 20초), 모두는 60초마다, 숨긴 창은 묻지 않는다
      this.timers.push(window.setInterval(() => this.pollStatusActive(), 5000));
      this.timers.push(window.setInterval(() => this.pollStatusAll(), 60000));
    } else {
      // git 상태: 지금 워크트리는 2초, 모두는 10초마다 (워크트리가 수십 개면 한 바퀴에 몇 초 걸린다). 원격은 붙어 있을 때만
      this.timers.push(window.setInterval(() => this.shown() && void this.refreshStatus(this.get().active), 2000));
      this.timers.push(window.setInterval(() => this.hostState() === "connected" && void this.refreshStatus(), 10000));
    }
  }

  /** 이 모델이 메인 면에 보이고 붙어 있는지 */
  private shown(s: AppState = this.get()): boolean {
    return s.activeHost === this.hostKey && this.hostState(s) === "connected";
  }

  /** 처음 고를 워크스페이스: 이 호스트에서 마지막에 보던 곳, 없으면 터미널이 있는 첫 워크트리 */
  private pickInitial() {
    const { worktrees, layouts, recent } = this.get();
    const last = recent
      .map(parsePlace)
      .find((p) => p.host === this.hostKey && (p.ws === OTHER_WORKSPACE || worktrees.some((w) => w.path === p.ws)))?.ws;
    const first = worktrees.find((w) => (layouts[w.path]?.tabs.length ?? 0) > 0) ?? worktrees[0];
    if (last) this.set({ active: last });
    else if (first) this.set({ active: first.path });
  }

  /** 에이전트 명령과 claude 프로파일을 다시 읽는다 (설정을 바꾼 뒤에도) */
  refreshAgents() {
    this.findAgents();
  }

  private findAgents() {
    const host = this.services.host;
    const names = AGENTS.map((a) => a.cmd);
    const settings = typeof host.getAgentSettings === "function" ? host.getAgentSettings().catch(() => null) : Promise.resolve(null);
    void settings.then((state) => {
      const profiles = state?.settings.profiles ?? [];
      this.set({ claudeProfiles: profiles });
      void host.findCommands(names).then(
        (agents) => this.set({ agents }),
        () => undefined,
      );
    });
  }

  stop() {
    for (const t of this.timers) window.clearInterval(t);
    this.timers = [];
    this.unsubscribe?.();
    this.unsubscribe = null;
    // 보고 있던 세션을 빼 둔다 (연결이 살아 있을 때 다음 화면이 새로 알린다)
    if (this.watchingSent) {
      this.watchingSent = null;
      void this.watchingSupported?.then((ok) => (ok ? this.services.host.setWatching?.([]) : undefined))?.catch(() => undefined);
    }
    for (const child of this.children.values()) child.stop();
    if (!this.isRoot) {
      // 원격 호스트를 지웠다: 붙기를 놓고 그 호스트 브라우저 칸을 닫는다
      this.unmirror?.();
      this.unmirror = null;
      for (const c of this.controllers.values()) void c.dispose();
      this.controllers.clear();
      for (const id of this.browsers) void this.services.host.browser?.close(id).catch(() => undefined);
      this.browsers.clear();
    }
  }

  /** 팀 리더의 마지막 완료 알림을 띄운 때 (ms). 팀원 idle 알림이 만드는 중복 턴을 거른다 */
  private teamDoneAt = new Map<SessionId, number>();

  /** Dock 배지: 모든 호스트의 안 읽은 워크스페이스 수 (root 만) */
  private badge = -1;
  private updateBadge() {
    if (!this.isRoot) return;
    let n = 0;
    for (const m of this.models()) {
      const st = m.get();
      n += Object.keys(st.layouts).filter((ws) => m.unread(ws, st)).length;
    }
    if (n !== this.badge) {
      this.badge = n;
      void this.services.host.setBadge?.(n).catch(() => undefined);
    }
  }

  /** 지금 읽는 중인 `reloadAll` 마다 그동안 온 이벤트 */
  private reading = new Set<DaemonEvent[]>();

  /** 데몬 것을 모두 읽는다. track 이면 시작 화면 진행 막대가 하나씩 센다 */
  private async reloadAll(track = false) {
    const host = this.services.host;
    const t = <T,>(p: Promise<T>) => (track ? bootTrack("목록 불러오는 중", p) : p);
    const missed: DaemonEvent[] = [];
    this.reading.add(missed);
    try {
      const [sessions, repos, groups, worktrees, layouts] = await Promise.all([
        t(host.listSessions()),
        t(host.listRepos()),
        t(this.loadGroups()),
        t(host.listWorktrees()),
        t(host.getLayout()),
      ]);
      const now = replayEvents(sessions, layouts, missed);
      const { seenSessions, sessionPings } = this.reconcileSessionSeen(Object.values(now.sessions), Object.values(now.layouts));
      this.set({ ...now, repos, groups, worktrees, seenSessions, sessionPings });
    } finally {
      this.reading.delete(missed);
    }
    void this.readAppUpdate();
    localStorage.setItem(SEEN_SESSIONS_KEY, JSON.stringify(this.root.get().seenSessions));
    localStorage.setItem(SESSION_PINGS_KEY, JSON.stringify(this.root.get().sessionPings));
  }

  /**
   * 데몬 세션 목록에 맞춰 이 호스트의 세션별 읽음 기록을 옮기고 버린다.
   * 되살아난 세션(restored_from)은 이전 번호의 기록을 이어받고, 번호만 다시 쓰인 다른 세션은 만든 때(created_at)가 달라 버린다
   */
  private reconcileSessionSeen(sessions: SessionInfo[], layouts: WorkspaceLayout[]): { seenSessions: Record<string, SeenSession>; sessionPings: Record<string, SeenSession> } {
    const cur = this.root.get().seenSessions;
    const pings = this.root.get().sessionPings;
    const legacy = this.root.get().seen;
    const next: Record<string, SeenSession> = {};
    const nextPings: Record<string, SeenSession> = {};
    const mine = (k: string) => (this.hostKey ? k.startsWith(`${this.hostKey}|`) : !k.includes("|"));
    for (const [k, v] of Object.entries(cur)) if (!mine(k)) next[k] = v;
    for (const [k, v] of Object.entries(pings)) if (!mine(k)) nextPings[k] = v;
    for (const s of sessions) {
      const key = sessionSeenKey(this.hostKey, s.id);
      let at = 0;
      const same = cur[key];
      if (same && same.created === s.created_at) at = same.at;
      if (s.restored_from !== null) {
        const old = cur[sessionSeenKey(this.hostKey, s.restored_from)];
        if (old) at = Math.max(at, old.at);
      }
      if (at === 0) {
        // 옛 버전의 워크스페이스별 읽은 때를 한 번만 세션 기록으로 옮긴다
        const ws = paneOfSession(layouts, s.id)?.layout.workspace;
        if (ws) at = legacy[this.placeKey(ws)] ?? 0;
      }
      if (at > 0) next[key] = { at, created: s.created_at };
      let ping: SeenSession | undefined = pings[key];
      if (!ping || ping.created !== s.created_at) ping = undefined;
      if (s.restored_from !== null) {
        const old = pings[sessionSeenKey(this.hostKey, s.restored_from)];
        if (old && (!ping || old.at > ping.at)) ping = old;
      }
      if (ping) nextPings[key] = ping;
    }
    return { seenSessions: next, sessionPings: nextPings };
  }

  private async refreshWorkspace() {
    const [repos, groups, worktrees] = await Promise.all([this.services.host.listRepos(), this.loadGroups(), this.services.host.listWorktrees()]);
    // 보던 워크트리가 없어졌으면(밖에서 지웠으면 데몬이 탭을 워크트리 밖으로 옮긴다) 워크트리 밖 터미널로 간다
    const { active } = this.get();
    const gone = active !== OTHER_WORKSPACE && active !== FLOATING_WORKSPACE && !worktrees.some((w) => w.path === active);
    this.set({ repos, groups, worktrees, ...(gone ? { active: OTHER_WORKSPACE } : {}) });
  }

  /** 옛 데몬은 모르는 요청을 받으면 연결을 끊는다. 그런 데몬이면 다시 붙을 때까지 묻지 않는다 (안 그러면 붙자마자 끊기길 되풀이한다) */
  private groupsUnsupported = false;

  /** 워크스페이스 목록. 옛 데몬이라 모르면 빈 목록(모두 기본)으로 본다 */
  private async loadGroups(): Promise<RepoGroup[]> {
    if (this.groupsUnsupported) return [];
    try {
      const groups = await this.services.host.listGroups();
      this.syncHostName(groups);
      return groups;
    } catch (e) {
      const minor = await this.services.host.daemon().then(
        (d) => d.protocol?.[1] ?? 0,
        () => null,
      );
      // 아는 데몬이 잠깐 실패한 것이면 빈 목록으로 보지 않는다. 그 위에서 묶음을 고치면 데몬 것을 덮어쓴다
      if (minor === null || minor >= WORKTREE_GROUPS_PROTOCOL_MINOR) throw e;
      this.groupsUnsupported = true;
      return [];
    }
  }

  /**
   * 원격 호스트 모델: 그 컴퓨터 이름(기본 워크스페이스 이름)이 이 앱에 남긴 이름과 다르면 맞춘다. 끊겨 있어도 마지막 이름이 보이게 남긴다.
   * 옛 데몬은 컴퓨터 이름 대신 "기본" 을 주므로 맞추지 않는다
   */
  private syncHostName(groups: RepoGroup[]) {
    if (this.isRoot) return;
    const name = groups.find((g) => g.id === DEFAULT_GROUP)?.name;
    const known = this.root.get().remoteHosts.find((h) => h.id === this.hostKey);
    if (name && name !== DEFAULT_GROUP_NAME && known && known.name !== name) void this.root.services.host.hosts?.rename?.(this.hostKey, name).catch(() => undefined);
  }

  /** git 상태를 다시 읽는다. `only` 를 주면 그 워크트리만 */
  /** git 상태를 읽고 있는 워크트리. 앞 요청이 끝나기 전에는 다시 묻지 않는다 */
  private statusInFlight = new Set<string>();
  /** Windows 폴링에서 마지막으로 git 상태를 읽은 때 (ms) */
  private statusPolledAt = 0;

  /** Windows: 보이는 창의 지금 워크트리 상태를 본다. 포커스가 없을 때는 더 띄엄띄엄 묻는다 */
  private pollStatusActive() {
    if (!this.shown() || document.visibilityState === "hidden") return;
    const gap = document.hasFocus() ? 5000 : 20000;
    if (Date.now() - this.statusPolledAt < gap - 100) return;
    this.statusPolledAt = Date.now();
    void this.refreshStatus(this.get().active);
  }

  /** Windows: 모든 워크트리 상태를 드물게 읽는다 (숨긴 창에서는 묻지 않는다) */
  private pollStatusAll() {
    if (this.hostState() !== "connected" || document.visibilityState === "hidden") return;
    this.statusPolledAt = Date.now();
    void this.refreshStatus();
  }

  async refreshStatus(only?: string) {
    const { worktrees } = this.get();
    const targets = (only !== undefined ? worktrees.filter((w) => w.path === only) : worktrees).filter((w) => !this.statusInFlight.has(w.path));
    const next: Record<string, GitStatus> = {};
    // 워크트리가 많으면 git 이 한꺼번에 수십 개 뜨지 않게 4개씩 묻는다
    const queue = [...targets];
    const worker = async () => {
      for (let w = queue.shift(); w; w = queue.shift()) {
        if (this.statusInFlight.has(w.path)) continue;
        this.statusInFlight.add(w.path);
        try {
          const st = await this.services.host.git.status(w.path);
          if (JSON.stringify(st) !== JSON.stringify(this.get().status[w.path])) next[w.path] = st;
        } catch {
          // 지워지는 중인 워크트리 등은 넘어간다
        } finally {
          this.statusInFlight.delete(w.path);
        }
      }
    };
    await Promise.all(Array.from({ length: Math.min(4, queue.length) }, worker));
    if (Object.keys(next).length) this.set((s) => ({ status: { ...s.status, ...next } }));
  }

  /** 처음 켰으면 기본으로 켠 기능과 허용할 권한을 한 번 보인다. 이 컴퓨터의 데스크톱 앱에서만 */
  private showSetup() {
    const { remote, hosts } = this.services.host;
    if (remote && hosts && !localStorage.getItem(SETUP_SEEN_KEY) && !this.get().dialog) this.setDialog({ kind: "setup" });
  }

  /** 처음 설정 창을 닫는다. 다시 뜨지 않고, 설정에서 바꿀 수 있다 */
  closeSetup = () => {
    localStorage.setItem(SETUP_SEEN_KEY, "1");
    this.setDialog(null);
  };

  /**
   * 내 기기끼리 쓰는 기능은 정한 적이 없으면 켠다 (원격 접속 → 클립보드 공유. 원격 제어 허용과 자동 등록은 데몬 · 껍데기의 기본이 켜짐이다).
   * 정했는지는 데몬이 남기므로(`decided` · `on`) 직접 끈 것은 다시 켜지 않는다. 데몬의 기본값으로 두면 시험 · CLI 로 띄운 데몬까지 포트를 연다
   */
  private async turnOnDefaults() {
    const { remote } = this.services.host;
    if (!this.services.turnOnDefaults || !remote) return;
    await this.keepReachable(remote).catch((e) => console.warn("[thuminal] 자동 실행", e));
    try {
      let st = await remote.status();
      if (!st.enabled && st.decided === false) st = await remote.set({ enabled: true });
      await this.readClipboard();
      const { clipboard } = this.get();
      if (st.enabled && clipboard?.available && (clipboard.on ?? null) === null) await this.setClipboard((c) => c.set({ on: true }));
    } catch (e) {
      // 다음에 켤 때 다시 본다
      console.warn("[thuminal] 기본 설정", e);
    }
  }

  /** 컴퓨터를 다시 켜도 원격으로 들어올 수 있게 한다. 저마다 한 번만 켜고, 사용자가 끈 것은 다시 켜지 않는다 */
  private async keepReachable(remote: RemoteApi) {
    const { host } = this.services;
    if (host.autostart && !localStorage.getItem(AUTOSTART_KEY)) {
      const on = await host.autostart.get();
      if (on === false) await host.autostart.set(true);
      if (on !== null) localStorage.setItem(AUTOSTART_KEY, "1");
    }
    if (localStorage.getItem(VIRTUAL_SCREEN_KEY) || ((await host.daemon()).protocol?.[1] ?? 0) < VIRTUAL_SCREEN_PROTOCOL_MINOR) return;
    const screen = await remote.virtualScreen();
    // 모니터가 꽂힌 컴퓨터는 나중에 뺄 수도 있어 정한 것으로 치지 않는다
    if (screen.state === "unsupported" || !screen.headless) return;
    if (screen.state === "off") await remote.setVirtualScreen(true);
    localStorage.setItem(VIRTUAL_SCREEN_KEY, "1");
  }

  /** 깨울 수 있는 컴퓨터를 읽는다. 옛 데몬은 `wakeable` 을 주지 않아 빈 목록이 된다 */
  private async readWakeable() {
    const { hosts } = this.services.host;
    if (!this.isRoot || !hosts?.found || !hosts.wake) return;
    try {
      const { hosts: found } = await hosts.found();
      this.set({ wakeable: found.filter(canWake).map((h) => h.node) });
    } catch {
      // 데몬이 아직 준비되지 않았다. 목록이 바뀔 때 다시 읽는다
    }
  }

  /** 잠든 컴퓨터를 깨운다. 켜지면 껍데기가 저절로 다시 붙는다 */
  wake = async (node: string, name: string) => {
    try {
      const { by } = (await this.root.services.host.hosts?.wake?.(node)) ?? { by: [] };
      this.notice(
        by.length
          ? `${name} 컴퓨터에 깨우는 신호를 보냈어요. 켜지면 저절로 연결돼요.`
          : `신호를 보냈지만 ${name} 컴퓨터와 같은 네트워크에 켜진 컴퓨터가 없어 닿지 않았을 수 있어요.`,
      );
    } catch (e) {
      this.fail(e);
    }
  };

  /** 앱을 켜거나 데몬이 다시 떴을 때 이 컴퓨터 화면을 보고 있는 상대를 읽는다. 그 뒤로는 이벤트로 온다 */
  private async readScreenWatchers() {
    const { host } = this.services;
    if (!host.remote) return;
    try {
      const minor = (await host.daemon()).protocol?.[1] ?? 0;
      this.set({ screenWatchers: minor >= SCREEN_PROTOCOL_MINOR ? (await host.remote.screen()).watchers : [] });
    } catch {
      // 데몬이 아직 준비되지 않았다. 바뀌면 이벤트로 온다
    }
  }

  private clipboardReading: Promise<void> | null = null;
  private clipboardAgain = false;

  /** 클립보드 공유 상태를 읽는다. 읽는 동안 또 바뀌면 끝난 뒤 한 번 더 읽는다 */
  private readClipboard(): Promise<void> {
    const { host } = this.services;
    if (this.clipboardReading) {
      this.clipboardAgain = true;
      return this.clipboardReading;
    }
    const read = async () => {
      do {
        this.clipboardAgain = false;
        try {
          const minor = (await host.daemon()).protocol?.[1] ?? 0;
          this.set({ clipboard: host.clipboard && minor >= CLIPBOARD_PROTOCOL_MINOR ? await host.clipboard.status() : null });
        } catch {
          // 토큰으로 붙은 화면은 데몬이 거절한다
          this.set({ clipboard: null });
        }
      } while (this.clipboardAgain);
    };
    this.clipboardReading = read().finally(() => (this.clipboardReading = null));
    return this.clipboardReading;
  }

  /** 클립보드 설정을 바꾸고 돌려받은 상태를 보인다 */
  setClipboard = async (change: (api: ClipboardApi) => Promise<ClipboardStatus>) => {
    const api = this.root.services.host.clipboard;
    if (!api) return;
    try {
      this.set({ clipboard: await change(api) });
    } catch (e) {
      this.fail(e);
    }
  };

  private transfersTurn = 0;

  private async readTransfers() {
    const { host } = this.services;
    const turn = ++this.transfersTurn;
    let transfers: Transfers | null = null;
    try {
      const minor = (await host.daemon()).protocol?.[1] ?? 0;
      if (host.transfers && minor >= TRANSFER_PROTOCOL_MINOR) transfers = await host.transfers.list();
    } catch {
      // 토큰으로 붙은 화면은 데몬이 거절한다
    }
    if (turn === this.transfersTurn) this.set({ transfers });
  }

  private noteTransfer(t: Transfer) {
    const cur = this.get().transfers;
    // 아직 목록을 읽는 중이면 읽은 것에 들어 있다
    if (!cur) return;
    // 읽고 있던 목록이 이것보다 옛것일 수 있다
    if (!cur.transfers.some((x) => x.id === t.id)) void this.readTransfers();
    const prev = cur.transfers.find((x) => x.id === t.id);
    this.set({ transfers: { ...cur, transfers: prev ? cur.transfers.map((x) => (x.id === t.id ? t : x)) : [t, ...cur.transfers] } });
    const { host } = this.services;
    const n = prev && transferNotice(prev, t, host.isRemote ? { me: cur.me ?? "" } : null);
    if (!n) return;
    const open = n.reveal;
    this.toast(n.kind, n.text, open ? { label: "폴더 열기", run: () => void host.reveal(open).catch(this.fail) } : undefined);
    const { notify } = this.get();
    if (!host.isRemote && notify.enabled && !(this.windowFocused || document.hasFocus())) {
      void host.notify?.({ title: "파일 보내기", body: n.text, session: 0, sound: notify.sound }).catch(() => undefined);
    }
  }

  /** 이 컴퓨터의 파일 · 폴더를 그 기기로 보낸다 */
  sendFiles = async (paths: string[], to: string, folder: string | null = null) => {
    const { transfers } = this.root.services.host;
    const peer = this.root.get().transfers?.peers.find((p) => p.node === to);
    if (!transfers || !peer || !paths.length) return;
    try {
      await transfers.send(paths, to, folder);
      if (!peer.online) this.notice(peer.phone ? `${peer.name} 폰이 Tailscale에 연결되면 보내요` : `${peer.name} 컴퓨터가 켜지면 보내요`);
    } catch (e) {
      this.fail(e);
    }
  };

  private onEvent(e: DaemonEvent) {
    for (const missed of this.reading) missed.push(e);
    switch (e.type) {
      case "session_created":
      case "session_updated": {
        const prev = this.get().sessions[e.session.id];
        this.set((s) => ({ sessions: { ...s.sessions, [e.session.id]: e.session } }));
        // 다른 화면(폰 등)이 크기를 바꿨는지 컨트롤러가 알게 한다 (칸에 덮개를 띄우고, [세션 가져오기] 로만 되돌린다)
        this.controllers.get(e.session.id)?.noteSize(e.session.cols, e.session.rows);
        // 지금 보고 있는 탭의 세션이면 바로 읽음으로 둔다
        if (e.type === "session_updated") this.markVisibleSession(e.session.id);
        const mates = e.type === "session_updated" ? teammatesOf(this.get().sessions, e.session.id) : [];
        const n = e.type === "session_updated" ? noticeFor(prev, e.session, { teammates: mates, lastDoneAt: this.teamDoneAt.get(e.session.id), now: Date.now() }) : null;
        // 실제로 띄운 완료 알림만 기억한다 (보고 있거나 알림이 꺼져 있으면 다음 턴에 다시 알린다)
        if (n && this.notifySession(e.session.id, n) && n.kind === "done" && mates.length) this.teamDoneAt.set(e.session.id, Date.now());
        return;
      }
      case "session_exited":
        this.set((s) => {
          const cur = s.sessions[e.session];
          return cur ? { sessions: { ...s.sessions, [e.session]: { ...cur, state: { state: "exited", code: e.code } } } } : {};
        });
        return;
      case "session_removed": {
        this.removed.add(e.session);
        this.set((s) => {
          const sessions = { ...s.sessions };
          delete sessions[e.session];
          return { sessions };
        });
        void this.controllers.get(e.session)?.dispose();
        this.controllers.delete(e.session);
        this.teamDoneAt.delete(e.session);
        chatRemoved(this.hostKey, e.session);
        return;
      }
      case "tailnet_hosts_changed":
        void this.readWakeable();
        // 상대가 켜지거나 업데이트되면 클립보드를 나눌 컴퓨터도 바뀐다
        if (this.isRoot && this.get().clipboard) void this.readClipboard();
        if (this.isRoot) void this.readTransfers();
        return;
      case "app_update_changed":
        this.noteAppUpdate(e.update);
        return;
      case "clipboard_changed":
        if (!this.isRoot) return;
        this.set((s) => ({ clipsChanged: s.clipsChanged + 1 }));
        void this.readClipboard();
        return;
      case "clip_progress":
        if (this.isRoot) this.set((s) => ({ clipProgress: { ...s.clipProgress, [e.id]: e.received } }));
        return;
      case "transfer_changed":
        if (this.isRoot) this.noteTransfer(e.transfer);
        return;
      case "transfer_removed":
        if (this.isRoot) this.set((s) => ({ transfers: s.transfers && { ...s.transfers, transfers: s.transfers.transfers.filter((t) => t.id !== e.id) } }));
        return;
      case "screen_watchers_changed":
        // 원격 컴퓨터 것은 그 컴퓨터가 알린다
        if (this.isRoot) this.set({ screenWatchers: e.watchers });
        return;
      case "tickets_changed":
        ticketsChanged(this.hostKey, e.repo);
        return;
      case "chat_draft_changed":
        chatDraftChanged(this.hostKey, e.session, e.draft);
        return;
      case "agent_chat_changed":
        chatChanged(this.hostKey, e.session);
        return;
      case "agent_chat_patch":
        chatPatched(this.hostKey, e.session, e.seq, e.ops);
        return;
      case "layout_changed":
        this.markVisibleSeen();
        this.set((s) => ({ layouts: { ...s.layouts, [e.layout.workspace]: e.layout } }));
        this.markVisibleSeen();
        this.reapBrowsers();
        return;
      case "layout_removed":
        this.set((s) => {
          const layouts = { ...s.layouts };
          delete layouts[e.workspace];
          return { layouts };
        });
        this.reapBrowsers();
        return;
      case "terminal_colors_changed":
        // 다른 창이나 CLI 가 바꿨다. 화면 테마는 앱 설정이 정하므로 따로 하지 않는다
        return;
      case "session_notification": {
        // OSC 9 · 777 알림은 세션 정보(bell_at · agent)에 남지 않으므로 따로 안 읽음 표시를 남긴다.
        // 띄운 알림 기록 · 탭 종 · 사이드바가 모두 이 세션의 읽음 상태 하나를 본다
        const n = { kind: "bell" as const, subtitle: e.title || "터미널 알림", body: e.body };
        if (!this.watching(e.session)) this.pingSession(e.session);
        this.notifySession(e.session, n);
        return;
      }
      case "workspace_changed":
        void this.refreshWorkspace().then(
          () => void this.refreshStatus(),
          (err) => this.fail(err),
        );
        return;
      case "git_changed":
        void this.refreshStatus(e.worktree);
        return;
      case "daemon_reconnected":
        chatReconnected(this.hostKey);
        this.watchingSupported = null;
        this.watchingSent = null;
        this.reportWatching();
        if (this.isRoot) void this.readScreenWatchers();
        if (this.isRoot) {
          this.set((s) => ({ clipsChanged: s.clipsChanged + 1, clipProgress: {} }));
          void this.readClipboard();
          void this.readTransfers();
        }
        void this.reload();
        return;
    }
  }

  /** 데몬이 다시 떴다(원격은 다시 붙었다): 붙어 있던 터미널을 모두 놓고 처음부터 다시 읽는다. 터미널은 저장본으로 다시 그린다 */
  private async reload() {
    for (const c of this.controllers.values()) void c.dispose();
    this.controllers.clear();
    this.teamDoneAt.clear();
    // 데몬이 다시 뜨면 세션 번호를 처음부터 다시 쓴다
    this.removed.clear();
    this.set((s) => ({ generation: s.generation + 1, sessions: {} }));
    const first = !this.loaded;
    this.loading = true;
    try {
      await this.reloadAll();
      this.loaded = true;
      if (first) {
        this.pickInitial();
        this.findAgents();
        void this.refreshStatus();
      }
      void this.applyTheme();
    } catch (e) {
      this.failQuiet(e);
    } finally {
      this.loading = false;
    }
  }

  fail = (e: unknown) => {
    console.error("[thuminal]", this.hostKey || "로컬", e);
    const name = this.hostName();
    // Error 를 그대로 글로 바꾸면 앞에 "Error: " 가 붙는다
    // 데몬이 거절한 까닭은 그대로 읽을 수 있는 글이다. 껍데기가 앞에 붙이는 오류 이름은 뗀다
    const text = (e instanceof Error ? e.message : String(e)).replace(/^데몬이 오류로 답했어요: [A-Z]\w* (?=.)/, "");
    this.toast("error", name ? `${name}: ${text}` : text);
  };

  /** 카드를 쌓는다. 같은 글이 이미 떠 있으면 그것을 맨 뒤로 옮긴다 */
  private toast(kind: Toast["kind"], text: string, action?: Toast["action"]) {
    this.set((s) => ({ toasts: [...s.toasts.filter((t) => t.kind !== kind || t.text !== text), { id: nextToast++, kind, text, action }].slice(-MAX_TOASTS) }));
  }

  dismissToast = (id: number) => this.set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));

  /** 원격이 끊겨 있어 실패한 것은 띠에 띄우지 않는다 (사이드바 연결 배지가 알린다) */
  private failQuiet(e: unknown) {
    if (!this.isRoot && this.hostState() !== "connected") console.warn("[thuminal]", this.hostKey, e);
    else this.fail(e);
  }

  clearError = () => this.set({ toasts: [] });

  /** 오류는 아니지만 알릴 것 (오른쪽 아래 카드로 잠깐 보인다) */
  notice = (text: string) => this.toast("notice", text);

  // ---- 앱 업데이트 ----

  /** 새 앱 버전이 있는지 보고 돌려준다. quiet 가 아니면(설정에서 누른 것) 실패를 던진다 */
  checkUpdate = async (quiet = true): Promise<AppUpdate | null> => {
    const updates = this.services.host.updates;
    if (!updates) return null;
    try {
      const found = await updates.check();
      this.set({ update: found });
      return found;
    } catch (e) {
      if (!quiet) throw e;
      console.warn("[thuminal] 업데이트 확인", e);
      return null;
    }
  };

  /** 새 버전으로 업데이트할지 묻고 설치한다. 앱이 다시 시작된다 */
  confirmUpdate = () => {
    const update = this.get().update;
    const updates = this.services.host.updates;
    if (!update || !updates) return;
    this.setDialog({
      kind: "confirm",
      title: `thuminal ${update.version}으로 업데이트할까요?`,
      body: updateConfirmBody(update),
      action: "업데이트",
      run: () => {
        const root = this.root;
        const version = update.version;
        root.set({ updating: { version, progress: null } });
        void updates
          .install((progress) => root.set({ updating: { version, progress } }))
          .catch((e) => {
            root.set({ updating: null });
            this.fail(e);
          });
      },
    });
  };

  /** 이 화면이 이 컴퓨터의 업데이트를 부탁했을 때의 앱 버전. 끝나면 결과를 알린다 */
  private askedUpdate: string | null = null;

  /** 그 컴퓨터의 앱 버전과 업데이트 진행을 읽는다. 앱이 업데이트하고 다시 켜져 연결이 새로 되면 다시 읽는다 */
  private async readAppUpdate() {
    const { host } = this.services;
    if (!host.appUpdate) return;
    try {
      if (((await host.daemon()).protocol?.[1] ?? 0) >= APP_UPDATE_PROTOCOL_MINOR) this.noteAppUpdate(await host.appUpdate.status());
    } catch {
      // 데몬이 아직 준비되지 않았다. 다시 붙으면 읽는다
    }
  }

  private noteAppUpdate(update: AppUpdateStatus) {
    this.set((s) => ({ appUpdates: { ...s.appUpdates, [this.hostKey]: update } }));
    if (this.isRoot) {
      // 다른 컴퓨터가 부탁한 이 앱의 업데이트. 직접 누른 것과 같은 자리에 진행을 보인다
      const { version, phase } = update;
      if (version && phase === "downloading") this.set({ updating: { version, asked: true, progress: { phase: "download", downloaded: update.percent ?? 0, total: 100 } } });
      else if (version && phase === "installing") this.set({ updating: { version, asked: true, progress: { phase: "install" } } });
      else if (this.get().updating?.asked) this.set({ updating: null });
      return;
    }
    // 데몬까지 다시 시작했으면 새 앱이 알려 올 때까지 버전이 비어 있다
    const before = this.askedUpdate;
    if (before === null || updateBusy(update) || (!update.app && update.phase !== "failed")) return;
    this.askedUpdate = null;
    if (update.phase === "failed") this.fail(update.error || "업데이트하지 못했어요");
    else this.notice(update.app === before ? `${this.hostName()}: 이미 최신 버전이에요 (${update.app}).` : `${this.hostName()}: ${update.app} 버전으로 업데이트했어요.`);
  }

  /** 다른 컴퓨터들의 앱을 업데이트할지 묻고 부탁한다 */
  confirmHostUpdates = (ids: string[], back?: Dialog) => {
    const hosts = ids.map((id) => this.hostModel(id)).filter((m) => m !== undefined);
    if (!hosts.length) return;
    this.setDialog({
      kind: "confirm",
      title: hosts.length > 1 ? `컴퓨터 ${hosts.length}대를 업데이트할까요?` : `${hosts[0].hostName()} 컴퓨터를 업데이트할까요?`,
      body: hostUpdateBody(hosts.map((m) => m.hostName())),
      action: "업데이트",
      run: () => hosts.forEach((m) => void m.askAppUpdate()),
      back,
    });
  };

  private async askAppUpdate() {
    this.askedUpdate = this.root.get().appUpdates[this.hostKey]?.app ?? "";
    try {
      const update = await this.services.host.appUpdate?.start();
      if (update) this.noteAppUpdate(update);
    } catch (e) {
      this.askedUpdate = null;
      this.fail(e);
    }
  }

  // ---- 터미널 ----

  /** 칸을 처음 볼 때 한 번 붙는다. 그 뒤로는 세션이 없어질 때까지 붙어 있다 */
  controller(id: SessionId): TerminalController {
    let c = this.controllers.get(id);
    if (!c) {
      c = new TerminalController(this.services, id);
      c.setColors(this.engineColors);
      c.links = {
        resolve: (path) => this.services.host.resolvePath(path, this.linkBases(id)),
        open: (link, mode) => this.openLink(id, link, mode),
      };
      c.isAgent = () => !!this.get().sessions[id]?.agent;
      this.controllers.set(id, c);
      c.open().catch((e) => {
        // 막 닫은 세션을 화면이 한 번 더 그리며 부른 것이다. 알릴 일이 아니다
        if (this.removed.has(id)) return void this.controllers.delete(id);
        this.fail(`세션 ${id}에 연결하지 못했어요: ${e instanceof Error ? e.message : e}`);
      });
    }
    return c;
  }

  /** 이 연결 동안 없어진 세션 */
  private removed = new Set<SessionId>();

  private engineColors: Parameters<TerminalController["setColors"]>[0] = null;

  private setEngineColors(colors: Parameters<TerminalController["setColors"]>[0]) {
    this.engineColors = colors;
    for (const c of this.controllers.values()) c.setColors(colors);
  }

  // ---- 터미널 링크 ----

  /** 터미널 글자 속 상대 경로를 풀 기준 폴더: 셸 폴더, claude 폴더, 그 칸의 워크트리 */
  private linkBases(id: SessionId): string[] {
    const s = this.get().sessions[id];
    const ws = this.workspaceOf(id);
    const all = [s?.cwd, s?.agent?.cwd, ws && ws !== OTHER_WORKSPACE && ws !== FLOATING_WORKSPACE ? ws : null];
    return [...new Set(all.filter((p): p is string => !!p && isAbsolutePath(p)))];
  }

  /**
   * 글에서 찾은 링크(주소 · 경로)를 연다. 경로는 터미널 링크와 같은 기준 폴더로 풀어 있는 것만 연다.
   * 대화 보기의 ⌘+클릭이 쓴다 (터미널과 같은 규칙: ⌘ 는 thuminal 안, ⌘⇧ 는 기본 앱)
   */
  openTextLink = (id: SessionId, target: LinkTarget, mode: "system" | "app") => {
    if (target.kind === "url") return this.openLink(id, target, mode);
    void this.services.host.resolvePath(target.path, this.linkBases(id)).then(
      (hit) => (hit ? this.openLink(id, { kind: "path", ...hit, line: target.line, col: target.col }, mode) : this.notice(`파일을 찾지 못했어요: ${target.path}`)),
      (e) => this.fail(e),
    );
  };

  /** 링크를 연다. app: thuminal 안(⌘+클릭), system: 기본 앱(⌘⇧+클릭) */
  openLink = (id: SessionId, link: ResolvedLink, mode: "system" | "app") => {
    const host = this.services.host;
    const fail = (e: unknown) => this.fail(e);
    if (link.kind === "url") {
      if (mode === "app" && host.browser) void this.newBrowserTab(this.workspaceOf(id) ?? undefined, link.url);
      else if (host.openUrl) void host.openUrl(link.url).catch(fail);
      else window.open(link.url, "_blank", "noopener");
      return;
    }
    // 원격 경로는 이 컴퓨터 앱·Finder·file:// 로 열 수 없다. 파일은 그 컴퓨터 데몬이 읽어 파일 칸으로 연다
    const remote = !!host.isRemote;
    if (mode === "system" && host.openPath && !remote) return void host.openPath(link.path).catch(fail);
    // thuminal 안: 폴더는 Finder, HTML 은 브라우저 칸, 워크트리 안 파일은 파일 칸 (줄까지)
    if (link.isDir) return this.phone ? this.notice("폴더는 폰에서 열 수 없어요") : remote ? this.notice("원격 컴퓨터 폴더는 아직 열 수 없어요") : void host.reveal(link.path).catch(fail);
    if (/\.html?$/i.test(link.path) && host.browser && !remote) return void this.newBrowserTab(this.workspaceOf(id) ?? undefined, `file://${encodeURI(link.path)}`);
    const line: Record<string, string> = link.line ? { line: String(link.line) } : {};
    const wt = this.worktreeOf(link.path);
    // 워크트리 밖 파일(예: ~/.claude/plans/x.md)은 절대 경로 그대로 지금 워크스페이스의 파일 칸에 연다. 옛 데몬은 읽지 못해 기본 앱으로
    if (!wt) {
      const doc = { kind: "file", file: link.path, ...line };
      void host.daemon().then(
        (d) => {
          if ((d.protocol?.[1] ?? 0) >= OUTSIDE_FILES_PROTOCOL_MINOR) return this.openDoc(doc, this.workspaceOf(id) ?? undefined);
          if (host.openPath && !remote) {
            this.notice("데몬이 이전 버전이라 워크트리 밖 파일은 기본 앱으로 열었어요");
            return void host.openPath(link.path).catch(fail);
          }
          this.notice("워크트리 밖 파일을 열려면 그 컴퓨터의 thuminal 을 업데이트해 주세요");
        },
        fail,
      );
      return;
    }
    if (!this.phone && this.get().active !== wt.path) this.select(wt.path);
    this.openDoc({ kind: "file", file: link.path.slice(wt.path.length + 1), ...line }, wt.path);
  };

  /** 절대 경로가 든 워크트리 (가장 깊은 것). Windows 경로(`\\`)도 본다 */
  private worktreeOf(path: string): WorktreeInfo | undefined {
    return this.get()
      .worktrees.filter((w) => path.startsWith(`${w.path}/`) || path.startsWith(`${w.path}\\`))
      .sort((a, b) => b.path.length - a.path.length)[0];
  }

  /**
   * Finder · 파일 탐색기에서 thuminal 로 연 파일 (root 만). 워크트리 안이면 그 워크트리 탭의 파일 칸,
   * 밖이면 "워크트리 밖" 탭의 파일 칸에 절대 경로로 연다. 여러 개면 마지막 파일이 있는 곳이 보인다
   */
  openOsFiles = async (paths: string[]) => {
    const host = this.services.host;
    const d = await host.daemon().catch(() => null);
    const outside = (d?.protocol?.[1] ?? 0) >= OUTSIDE_FILES_PROTOCOL_MINOR;
    for (const path of paths) {
      const wt = this.worktreeOf(path);
      if (!wt && !outside) {
        this.notice("데몬이 이전 버전이라 워크트리 밖 파일은 열 수 없어요. 데몬을 다시 시작해 주세요");
        continue;
      }
      // 플로팅 패널이 열려 있으면 닫는다 (파일 칸은 메인 면에 열린다)
      if (this.get().floating.open) this.set((s) => ({ floating: { ...s.floating, open: false } }));
      this.select(wt?.path ?? OTHER_WORKSPACE);
      this.openDoc({ kind: "file", file: wt ? path.slice(wt.path.length + 1) : path });
    }
  };

  // ---- 워크스페이스 ----

  workspaceOf(session: SessionId): WorkspaceId | null {
    return paneOfSession(Object.values(this.get().layouts), session)?.layout.workspace ?? null;
  }

  /**
   * 마지막으로 본 뒤 알릴 일이 생겼는지 (사이드바에서 굵게, 종이 보인다).
   * Orca 와 같이 에이전트가 턴을 끝냈거나, 사용자를 부르거나, 벨이 울렸을 때만 친다. 출력만 나온 것은 치지 않는다
   */
  unread(ws: WorkspaceId, s: AppState = this.get()): boolean {
    return this.unreadAt(ws, s) > 0;
  }

  /**
   * 지금 실제로 보고 있는 탭들의 세션. 메인 면은 메인에 뜬 호스트의 고른 워크스페이스, 플로팅은 플로팅 패널이 비추는 호스트다.
   * 창이 뒤에 있거나 숨었으면 아무것도 보고 있지 않다 (그때 보낸 운영체제 알림이 탭 · 알림 목록 · 사이드바에서 모두 안 읽음으로 남는다)
   */
  private watchedSessionIds(s: AppState = this.get()): Set<SessionId> {
    const ids = new Set<SessionId>();
    // 폰은 활성 탭이 아니라 지금 연 화면 하나를 본다 (`phoneSees`)
    if (this.phone) return ids;
    if (!(this.root.windowFocused || document.hasFocus()) || document.visibilityState === "hidden") return ids;
    const add = (tab: Tab | null) => {
      if (!tab) return;
      for (const p of panesOf(tab.root)) if (p.type === "terminal") ids.add(p.session);
    };
    if (s.activeHost === this.hostKey && s.focusArea === "main") add(activeTab(s.layouts[s.active]));
    if (s.floating.open && this.floatingModel() === this && s.focusArea === "floating") add(activeTab(s.layouts[FLOATING_WORKSPACE]));
    return ids;
  }

  /**
   * 지금 보고 있는 세션들을 데몬에 알린다. 데몬은 이 세션들에는 폰 알림을 보내지 않는다
   * (데스크톱 화면이 띄운 알림과 겹치지 않게 `watchedSessionIds` 하나를 기준으로 삼는다)
   */
  private reportWatching() {
    const host = this.services.host;
    if (typeof host.setWatching !== "function") return;
    const current = () => [...this.watchedSessionIds(this.get())].sort((a, b) => a - b);
    const keyOf = (sessions: SessionId[]) => sessions.join(",");
    const key = keyOf(current());
    if (this.watchingSent === key) return;
    this.watchingSupported ??= host.daemon().then(
      (d) => (d.protocol?.[0] ?? 0) >= 1 && (d.protocol?.[1] ?? 0) >= WATCHING_PROTOCOL_MINOR,
      () => {
        this.watchingSupported = null;
        return false;
      },
    );
    void this.watchingSupported.then((ok) => {
      if (!ok) return;
      const sessions = current();
      const next = keyOf(sessions);
      if (this.watchingSent === next) return;
      this.watchingSent = next;
      void host.setWatching?.(sessions).catch(() => {
        if (this.watchingSent === next) this.watchingSent = null;
      });
    });
  }

  /**
   * 폰이 이 세션들을 봤다. 데몬에는 봤다고만 알리고 바로 뺀다: 보고 있다고 남겨 두면
   * 화면을 끈 폰이 알림을 놓칠 수 있다 (데몬은 보고 있는 세션을 폰 알림에서 거른다)
   */
  phoneSees = async (ids: SessionId[]) => {
    this.markSessionsSeen(ids);
    const host = this.services.host;
    const d = await host.daemon().catch(() => null);
    if (!host.setWatching || (d?.protocol?.[0] ?? 0) < 1 || (d?.protocol?.[1] ?? 0) < WATCHING_PROTOCOL_MINOR) return;
    await host.setWatching(ids).catch(() => undefined);
    await host.setWatching([]).catch(() => undefined);
  };

  /** 세션 하나의 알릴 일이 생긴 때. 팀 리더가 팀원을 기다리는 동안의 중간 턴은 빼고 본다 */
  private sessionActivityAt(x: SessionInfo, s: AppState): number {
    const a = x.agent;
    const mates = teammatesOf(s.sessions, x.id);
    const teamBusy = mates.length > 0 && mates.some((m) => teammatePending(m));
    // 서브에이전트를 기다리며 끝낸 턴도 중간 답이다
    const ended = !a || a.interrupted || teamBusy || waitsForAgents(a) ? 0 : (a.turn_ended_at ?? 0);
    let at = 0;
    for (const t of [x.bell_at ?? 0, ended, a?.state === "needs_attention" ? a.updated_at : 0]) if (t > at) at = t;
    return at;
  }

  /** 세션 하나의 안 읽은 일 가운데 가장 늦은 때. 마지막으로 본 때보다 늦은 것과 아직 보지 않은 터미널 알림(ping)을 센다 */
  private sessionUnreadAt(id: SessionId, s: AppState): number {
    const x = s.sessions[id];
    if (!x) return 0;
    const key = sessionSeenKey(this.hostKey, id);
    const rec = s.seenSessions[key];
    // 세션 번호만 다시 쓰인 다른 세션이면 만든 때가 달라 기록을 쓰지 않는다
    // 다른 화면(폰 · 다른 데스크톱)에서 읽었으면 데몬이 알려 준다
    const seen = Math.max(rec && rec.created === x.created_at ? rec.at : 0, x.seen_at ?? 0);
    const at = this.sessionActivityAt(x, s);
    let unread = at > seen ? at : 0;
    const ping = s.sessionPings[key];
    if (ping && ping.created === x.created_at && ping.at > unread) unread = ping.at;
    return unread;
  }

  /** 세션 하나가 안 읽음인지 (지금 보고 있는 칸이면 읽음) */
  sessionUnread(id: SessionId, s: AppState = this.get()): boolean {
    if (this.watchedSessionIds(s).has(id)) return false;
    return this.sessionUnreadAt(id, s) > 0;
  }

  /** 안 읽은 일 가운데 가장 늦은 때 (ms). 지금 보고 있는 탭의 세션은 빼고 본다 */
  unreadAt(ws: WorkspaceId, s: AppState = this.get()): number {
    const watched = this.watchedSessionIds(s);
    let at = 0;
    for (const id of sessionsOf(s.layouts[ws])) {
      if (watched.has(id)) continue;
      const t = this.sessionUnreadAt(id, s);
      if (t > at) at = t;
    }
    return at;
  }

  /** 탭 하나에 안 읽은 일이 있는지. 지금 보고 있는 탭의 세션은 세지 않는다 */
  unreadTab(_ws: WorkspaceId, tab: Tab, s: AppState = this.get()): boolean {
    const watched = this.watchedSessionIds(s);
    for (const p of panesOf(tab.root)) {
      if (p.type !== "terminal" || watched.has(p.session)) continue;
      if (this.sessionUnreadAt(p.session, s) > 0) return true;
    }
    return false;
  }

  /** 안 읽은 탭 목록 (한 탭에 여러 세션이 안 읽음이면 가장 늦은 것 하나). 사이드바 "안 읽음" 묶음이 워크트리 통째가 아니라 탭마다 보인다 */
  unreadTabs(s: AppState = this.get()): { ws: WorkspaceId; tab: Tab; session: SessionId; at: number }[] {
    const watched = this.watchedSessionIds(s);
    const list: { ws: WorkspaceId; tab: Tab; session: SessionId; at: number }[] = [];
    for (const [ws, layout] of Object.entries(s.layouts)) {
      for (const tab of layout.tabs) {
        let hit: { session: SessionId; at: number } | null = null;
        for (const p of panesOf(tab.root)) {
          if (p.type !== "terminal" || watched.has(p.session)) continue;
          const at = this.sessionUnreadAt(p.session, s);
          if (at > 0 && (!hit || at > hit.at)) hit = { session: p.session, at };
        }
        if (hit) list.push({ ws, tab, session: hit.session, at: hit.at });
      }
    }
    return list;
  }

  /** 그 워크스페이스에서 안 읽은 탭의 세션들 (안 읽음 묶음의 워크트리 카드가 그 세션만 그린다) */
  unreadTabSessions(ws: WorkspaceId, s: AppState = this.get()): SessionId[] {
    return this.unreadTabs(s)
      .filter((x) => x.ws === ws)
      .map((x) => x.session);
  }

  /** 워크스페이스 안 안 읽은 탭 수 */
  unreadTabCount(ws: WorkspaceId, s: AppState = this.get()): number {
    const watched = this.watchedSessionIds(s);
    const layout = s.layouts[ws];
    if (!layout) return 0;
    let n = 0;
    for (const tab of layout.tabs) {
      const unread = panesOf(tab.root).some((p) => p.type === "terminal" && !watched.has(p.session) && this.sessionUnreadAt(p.session, s) > 0);
      if (unread) n++;
    }
    return n;
  }

  /** 터미널 알림(OSC 9 · 777)처럼 세션 정보에 남지 않는 알릴 일을 안 읽음으로 남긴다 */
  private pingSession(id: SessionId) {
    const s = this.get();
    const x = s.sessions[id];
    if (!x) return;
    const key = sessionSeenKey(this.hostKey, id);
    const next = { ...this.root.get().sessionPings, [key]: { at: Date.now(), created: x.created_at } };
    this.set({ sessionPings: next });
    localStorage.setItem(SESSION_PINGS_KEY, JSON.stringify(this.root.get().sessionPings));
  }

  /** 세션들을 지금 본 것으로 친다. 화면 시계(원격이면 그 컴퓨터 시계와 다를 수 있다) 대신 데몬이 준 알림 시각까지만 올린다 */
  private markSessionsSeen(ids: SessionId[], s: AppState = this.get()) {
    if (!ids.length) return;
    let at = 0;
    for (const id of ids) {
      const x = s.sessions[id];
      if (x) at = Math.max(at, x.bell_at ?? 0, x.agent?.turn_ended_at ?? 0, x.agent?.updated_at ?? 0);
    }
    const rootState = this.root.get();
    const nextSeen = { ...rootState.seenSessions };
    const nextPings = { ...rootState.sessionPings };
    let changed = false;
    let pingChanged = false;
    for (const id of ids) {
      const x = s.sessions[id];
      if (!x) continue;
      const key = sessionSeenKey(this.hostKey, id);
      const ping = nextPings[key];
      if (ping && ping.created === x.created_at) {
        delete nextPings[key];
        pingChanged = true;
      }
      if (at > 0) {
        const prev = nextSeen[key];
        const same = prev && prev.created === x.created_at ? prev.at : 0;
        const val = Math.max(same, at);
        if (!prev || prev.created !== x.created_at || prev.at !== val) {
          nextSeen[key] = { at: val, created: x.created_at };
          changed = true;
        }
      }
    }
    if (changed || pingChanged) {
      this.set({
        ...(changed ? { seenSessions: nextSeen } : {}),
        ...(pingChanged ? { sessionPings: nextPings } : {}),
      });
      if (changed) localStorage.setItem(SEEN_SESSIONS_KEY, JSON.stringify(this.root.get().seenSessions));
      if (pingChanged) localStorage.setItem(SESSION_PINGS_KEY, JSON.stringify(this.root.get().sessionPings));
    }
    // 알림 목록의 읽음도 같은 세션 기준으로 맞춘다 (LNB 위 알림 단추와 탭 종이 어긋나지 않게)
    markNoticesRead((e) => e.kind !== "test" && e.host === this.hostKey && ids.includes(e.session));
  }

  /** 지금 보고 있는 면의 활성 탭 세션들을 읽음으로 처리한다 (탭이나 워크스페이스를 옮기기 전후에 부른다) */
  private markVisibleSeen(s: AppState = this.get()) {
    const ids = [...this.watchedSessionIds(s)];
    if (ids.length) this.markSessionsSeen(ids, s);
  }

  /** 워크스페이스의 활성 탭 세션들을 읽음으로 처리한다 (플로팅 패널을 열고 닫을 때 등) */
  private markActiveTabSeen(ws: WorkspaceId, s: AppState = this.get()) {
    const tab = activeTab(s.layouts[ws]);
    if (!tab) return;
    const ids = panesOf(tab.root).flatMap((p) => (p.type === "terminal" ? [p.session] : []));
    this.markSessionsSeen(ids, s);
  }

  /** 지금 보고 있는 탭에 새 이벤트가 왔으면 바로 읽음으로 둔다 (나중에 다른 탭으로 옮겨도 이 탭이 안 읽음으로 남지 않게) */
  private markVisibleSession(id: SessionId) {
    if (this.watchedSessionIds(this.get()).has(id)) this.markSessionsSeen([id]);
  }

  /** 상태 칸을 눌러 워크스페이스 전체를 읽음으로 돌린다 */
  markRead = (ws: WorkspaceId) => this.markSessionsSeen(sessionsOf(this.get().layouts[ws]));

  /** 한 세션(탭)만 읽음으로 돌린다 */
  markSessionRead = (session: SessionId) => this.markSessionsSeen([session]);

  /** 모든 호스트의 안 읽은 탭과 알림 목록을 한 번에 읽음으로 돌린다 */
  markAllRead = () => {
    for (const m of this.root.models()) {
      const s = m.get();
      const ids = Object.values(s.layouts).flatMap((l) => sessionsOf(l));
      if (ids.length) m.markSessionsSeen(ids, s);
    }
    markNoticesRead();
  };

  /** 워크트리 방문 기록의 `placeKey` (⌘⌥← → 로 오간다. root 가 든다). 기록 안에서 옮겨 다닐 때는 쌓지 않는다 */
  private history: string[] = [];
  private historyAt = -1;

  /** 지금 메인 면에 보이는 곳의 `placeKey` */
  currentPlace(): string {
    const m = this.activeModel();
    return m.placeKey(m.get().active);
  }

  /** 이 호스트의 워크스페이스를 메인 면에 고른다 (호스트도 바뀐다) */
  select = (ws: WorkspaceId, fromHistory = false) => {
    // 플로팅 워크스페이스는 메인 면 자리가 아니다. 고르면 플로팅 패널을 연다 (안 읽음 카드 · 옛 방문 기록에서 온다)
    if (ws === FLOATING_WORKSPACE) {
      void this.openFloating();
      return;
    }
    const root = this.root;
    const key = this.placeKey(ws);
    const before = this.activeModel();
    if (!fromHistory && key !== root.currentPlace()) {
      root.history = [...root.history.slice(0, root.historyAt + 1), key].slice(-50);
      root.historyAt = root.history.length - 1;
    }
    // 떠나는 곳의 보이는 탭을 읽음으로 (다른 호스트에서 올 수도 있다)
    before.markVisibleSeen();
    const recent = [key, ...this.get().recent.filter((x) => x !== key)].slice(0, 30);
    localStorage.setItem(RECENT_KEY, JSON.stringify(recent));
    this.set({ active: ws, activeHost: this.hostKey, focusArea: "main", recent });
    // 새로 고른 워크스페이스의 활성 탭만 읽음으로 둔다. 다른 탭의 안 읽음은 남는다
    this.markActiveTabSeen(ws);
    void this.refreshStatus(ws);
  };

  /** `placeKey` 로 고른다. 그 호스트가 없으면(지운 원격) false */
  selectPlace = (key: string, fromHistory = false): boolean => {
    const p = parsePlace(key);
    const m = this.hostModel(p.host);
    if (!m) return false;
    m.select(p.ws, fromHistory);
    return true;
  };

  goHistory = (delta: number) => {
    const root = this.root;
    if (root.historyAt < 0) root.history = [root.currentPlace()];
    const at = Math.max(0, Math.min(root.history.length - 1, (root.historyAt < 0 ? 0 : root.historyAt) + delta));
    root.historyAt = at;
    const key = root.history[at];
    if (key && key !== root.currentPlace()) root.selectPlace(key, true);
  };

  /** 사이드바에 보이는 순서의 `placeKey` (DOM 에서 읽는다. 접힌 그룹은 빠진다. 호스트는 가장 가까운 `data-host`) */
  private sidebarOrder(): string[] {
    const order = [...document.querySelectorAll<HTMLElement>("[data-drop-workspace]")].map((e) =>
      placeKey(e.closest<HTMLElement>("[data-host]")?.dataset.host ?? "", e.dataset.dropWorkspace!),
    );
    return order.filter((ws, i) => order.indexOf(ws) === i);
  }

  /** ⌘1~9 */
  selectWorktreeIndex = (i: number) => {
    const key = this.root.sidebarOrder()[i];
    if (key) this.root.selectPlace(key);
  };

  /** ⌘⇧↑ ↓: 사이드바 순서로 이전·다음 워크트리 */
  selectNearWorktree = (delta: number) => {
    const list = this.root.sidebarOrder();
    if (!list.length) return;
    const i = list.indexOf(this.root.currentPlace());
    this.root.selectPlace(list[(i + delta + list.length) % list.length]);
  };

  /** 그 탭을 연다. 이미 그 탭이 열려 있으면 오른쪽 사이드바를 닫는다 */
  setPanel = (p: Panel) => {
    if (p) localStorage.setItem(RIGHT_TAB_KEY, p);
    this.set((s) => ({ panel: s.panel === p ? null : p }));
  };

  /** 오른쪽 사이드바를 열고 닫는다 (⌘L). 열면 마지막에 본 탭 */
  toggleRight = () =>
    this.set((s) => ({ panel: s.panel ? null : ((localStorage.getItem(RIGHT_TAB_KEY) as Panel) ?? "changes") }));

  setRightWidth = (w: number) => {
    const width = Math.round(Math.min(720, Math.max(220, w)));
    localStorage.setItem(RIGHT_WIDTH_KEY, String(width));
    this.set({ rightWidth: width });
  };

  setCommitDraft = (ws: string, text: string) => this.set((s) => ({ commitDrafts: { ...s.commitDrafts, [ws]: text } }));
  /** 창을 연다. 창 안 동작은 이 모델(호스트)이 맡는다 */
  setDialog = (d: Dialog) => this.set({ dialog: d, dialogHost: this.hostKey });
  setFocusArea = (a: AppState["focusArea"]) => {
    const s = this.get();
    if (s.focusArea === a) return;
    const before = s.focusArea === "floating" ? this.root.floatingModel() : this.root.activeModel();
    before.markVisibleSeen();
    this.set({ focusArea: a });
    const next = a === "floating" ? this.root.floatingModel() : this.root.activeModel();
    next.markActiveTabSeen(a === "floating" ? FLOATING_WORKSPACE : next.get().active);
  };

  // ---- 알림 ----

  setNotify = (patch: Partial<NotifySettings>) => {
    const notify = { ...this.get().notify, ...patch };
    saveNotifySettings(notify);
    this.set({ notify });
  };

  /** 세션이 든 워크스페이스 이름 (알림 제목). 원격이면 컴퓨터 이름을 앞에 붙인다 */
  private workspaceTitle(ws: WorkspaceId): string {
    const name = this.hostName();
    const prefix = name ? `${name} · ` : "";
    if (ws === FLOATING_WORKSPACE) return `${prefix}플로팅 터미널`;
    if (ws === OTHER_WORKSPACE) return `${prefix}워크트리 밖 터미널`;
    const state = this.get();
    const w = state.worktrees.find((x) => x.path === ws);
    if (!w) return prefix + baseName(ws);
    const repo = state.repos.find((r) => r.id === w.repo)?.name;
    return `${prefix}${repo ? `${repo} · ` : ""}${worktreeTitle(w)}`;
  }

  /** 지금 그 칸을 보고 있는지: 탭 안 읽음 · 알림 목록 · 사이드바가 모두 이 함수 하나의 기준을 쓴다 */
  private watching(session: SessionId): boolean {
    return this.watchedSessionIds(this.get()).has(session);
  }

  private notifySession(session: SessionId, n: Notice): boolean {
    const s = this.get();
    // 알림은 창 하나의 일이라 로컬 껍데기로 띄운다
    const notify = this.root.services.host.notify;
    if (!notify || !allowed(s.notify, n.kind) || this.watching(session)) return false;
    const at = paneOfSession(Object.values(s.layouts), session);
    if (!at) return false;
    const id = this.root.noticeId(this.hostKey, session);
    const title = this.workspaceTitle(at.layout.workspace);
    const tab = tabTitle(at.tab, s.sessions, pageStore.getState(), this.hostKey);
    const shownTitle = tab && tab !== title ? `${title} · ${tab}` : title;
    void notify({ title: shownTitle, subtitle: n.subtitle, body: n.body, session: id, sound: s.notify.sound }).then(
      () => {
        // 알림을 띄우는 사이에 그 탭을 봤으면 이미 읽은 알림으로 남긴다
        const read = this.sessionUnreadAt(session, this.get()) === 0;
        logNotice({ at: Date.now(), host: this.hostKey, session, kind: n.kind, title, tab, subtitle: n.subtitle, body: n.body, read });
      },
      () => undefined,
    );
    return true;
  }

  /** 시험 알림을 띄운다 (알림 목록 [시험 알림]). 운영체제 알림 권한 · 소리를 확인한다 */
  testNotify = async () => {
    const notify = this.root.services.host.notify;
    if (!notify) return this.notice("이 화면에서는 알림을 보낼 수 없어요");
    const n = { title: "thuminal", subtitle: "시험 알림", body: "알림이 이렇게 와요" };
    try {
      await notify({ ...n, session: 0, sound: this.root.get().notify.sound });
      logNotice({ at: Date.now(), host: "", session: 0, kind: "test", read: true, ...n });
    } catch (e) {
      this.fail(e);
    }
  };

  /** 지금 보고 있는 칸의 알림을 읽은 것으로 한다 (root). 칸이 이미 없어진 알림도 더는 확인할 수 없으니 읽은 것으로 한다 */
  private syncNoticesRead() {
    markNoticesRead((e) => {
      const m = this.hostModel(e.host);
      // 아직 읽지 못한 호스트는 칸이 있는지 알 수 없다
      if (!m?.loaded || m.loading || e.kind === "test") return false;
      // 보고 있는 칸이거나, 이미 안 읽은 알림이 아니면(다음 턴이 시작됐거나 읽음 처리됨) 목록에서도 읽음으로 맞춘다
      return m.watching(e.session) || !m.sessionUnread(e.session, m.get());
    });
  }

  /** 알림 목록에서 고른 알림의 칸으로 간다. 그 칸이 이미 없으면 false */
  revealNotice = (host: string, session: SessionId): boolean => {
    const m = this.root.hostModel(host);
    if (!m || !paneOfSession(Object.values(m.get().layouts), session)) return false;
    m.revealSession(session);
    return true;
  };

  /** 원격 호스트 알림 번호 → (호스트, 세션). 로컬 세션은 세션 번호를 그대로 쓴다 (root 만 든다) */
  private readonly notices = new Map<number, { host: string; session: SessionId }>();
  private nextNotice = REMOTE_NOTICE_BASE;

  /** 저장해 둔 원격 알림 번호 표를 불러온다 (앱을 다시 켠 뒤 알림 센터의 옛 알림을 눌러도 그 호스트로 간다) */
  private loadNoticeIds() {
    try {
      const raw = JSON.parse(localStorage.getItem(NOTICE_IDS_KEY) ?? "{}") as unknown;
      if (!raw || typeof raw !== "object") return;
      for (const [key, value] of Object.entries(raw as Record<string, unknown>)) {
        const id = Number(key);
        const v = value as { host?: unknown; session?: unknown } | null;
        if (!Number.isFinite(id) || id < REMOTE_NOTICE_BASE || !v || typeof v.host !== "string" || typeof v.session !== "number") continue;
        this.notices.set(id, { host: v.host, session: v.session });
        if (id >= this.nextNotice) this.nextNotice = id + 1;
      }
    } catch {
      // 깨진 저장값은 무시한다
    }
  }

  private saveNoticeIds() {
    try {
      const out: Record<string, { host: string; session: SessionId }> = {};
      for (const [id, v] of this.notices) out[String(id)] = v;
      localStorage.setItem(NOTICE_IDS_KEY, JSON.stringify(out));
    } catch {
      // 저장소가 막혀 있으면 이번 실행 동안만 기억한다
    }
  }

  /** 알림에 실을 번호. 누르면 이 번호가 돌아온다 */
  private noticeId(host: string, session: SessionId): number {
    if (!host) return session;
    for (const [id, v] of this.notices) if (v.host === host && v.session === session) return id;
    const id = this.nextNotice++;
    this.notices.set(id, { host, session });
    // 오래된 것부터 버린다
    if (this.notices.size > 500) this.notices.delete(this.notices.keys().next().value!);
    this.saveNoticeIds();
    return id;
  }

  /** 알림을 눌렀다 (root) */
  private onNoticeClick(id: number) {
    const hit = this.notices.get(id);
    // 원격 호스트 알림 번호는 로컬 세션 번호와 섞지 않는다 (옛 표가 없으면 그 칸을 찾을 수 없다)
    if (!hit) return id >= REMOTE_NOTICE_BASE ? undefined : this.revealSession(id);
    this.hostModel(hit.host)?.revealSession(hit.session);
  }

  /** 알림을 눌렀다: 그 세션이 든 호스트·워크스페이스·탭·칸으로 간다 */
  revealSession = (session: SessionId) => {
    const s = this.get();
    const at = paneOfSession(Object.values(s.layouts), session);
    if (!at) return;
    const show = () => {
      if (activeTab(at.layout)?.id !== at.tab.id) this.selectTab(at.tab.id);
      // 알림 · 안 읽음 목록에서 골라 그 탭을 여는 것은 본 것으로 친다
      this.markSessionsSeen([session]);
      this.focusPane(at.pane.id);
    };
    const ws = at.layout.workspace;
    if (ws === FLOATING_WORKSPACE) {
      // 플로팅 패널을 이 호스트로 열고(이미 열려 있으면 키보드만 옮기고) 그 안의 탭 · 칸을 고른다
      void this.openFloating().then(show);
      return;
    }
    if (ws !== s.active || s.activeHost !== this.hostKey) this.select(ws);
    show();
  };

  // ---- 에이전트 팀 (팀원은 칸이 아니라 리더 칸에 딸린 패널에 그린다) ----

  private setTeam = (leader: SessionId, f: (v: TeamView) => TeamView) =>
    this.set((s) => {
      const v = teamView(s, leader);
      const next = f(v);
      if (next.open === v.open && next.mate === v.mate && next.keys === v.keys) return {};
      // 팀 팝업을 열면 그림 팝업은 닫는다
      return { teams: { ...s.teams, [leader]: next }, ...(next.open && s.gallery[leader] ? { gallery: { ...s.gallery, [leader]: false } } : {}) };
    });

  /** 붙인 그림 팝업을 열고 닫는다. 열면 팀 팝업은 닫는다 */
  toggleGallery = (session: SessionId, open?: boolean) =>
    this.set((s) => {
      const o = open ?? !s.gallery[session];
      if (o === !!s.gallery[session]) return {};
      return { gallery: { ...s.gallery, [session]: o }, ...(o && s.teams[session]?.open ? { teams: { ...s.teams, [session]: DEFAULT_TEAM_VIEW } } : {}) };
    });

  /** 팀원 팝업을 열고 닫는다. 열면 목록부터 */
  toggleTeam = (leader: SessionId, open?: boolean) =>
    this.setTeam(leader, (v) => {
      const o = open ?? !v.open;
      return o ? { open: true, mate: null, keys: false } : DEFAULT_TEAM_VIEW;
    });

  /** 팝업에 팀원 하나(터미널)를 띄우고 키보드를 준다. null 이면 목록으로 돌아간다 */
  showTeammate = (leader: SessionId, mate: SessionId | null) => this.setTeam(leader, () => ({ open: true, mate, keys: mate !== null }));

  /** 키보드를 팝업의 팀원(true) 또는 리더(false)에게 준다 */
  teamKeys = (leader: SessionId, toMate: boolean) => this.setTeam(leader, (v) => ({ ...v, keys: toMate && v.mate !== null }));

  toggleSidebar = () => {
    const open = !this.get().sidebarOpen;
    localStorage.setItem(SIDEBAR_OPEN_KEY, open ? "1" : "0");
    this.set({ sidebarOpen: open });
  };

  setSidebarWidth = (w: number) => {
    const width = Math.round(Math.min(500, Math.max(200, w)));
    localStorage.setItem(SIDEBAR_KEY, String(width));
    this.set({ sidebarWidth: width });
  };

  // ---- 배치 (데몬에 부탁하고, 돌아온 배치를 바로 끼운다. 같은 것이 이벤트로도 온다) ----

  async op(op: LayoutOp): Promise<number[]> {
    try {
      // 탭을 바꾸기 전에 보이던 탭을 읽음으로 둔다
      this.markVisibleSeen();
      const r = await this.services.host.layout(op);
      this.set((s) => ({ layouts: { ...s.layouts, ...Object.fromEntries(r.layouts.map((l) => [l.workspace, l])) } }));
      this.markVisibleSeen();
      this.reapBrowsers();
      return r.created;
    } catch (e) {
      this.fail(e);
      return [];
    }
  }

  /** 키보드 단축키가 다룰 워크스페이스 (플로팅 패널이 이 호스트를 비추고 키보드가 거기 있으면 플로팅) */
  currentWorkspace(): WorkspaceId {
    const s = this.get();
    return this.floatingShown(s) && s.focusArea === "floating" ? FLOATING_WORKSPACE : s.active;
  }

  /** 지금 워크스페이스에서 포커스된 칸 */
  /** 포커스 칸(팀원 팝업이 키보드를 가졌으면 그 팀원)의 보기를 대화 ↔ 원본으로 바꾼다 (Orca ⌘⇧J). 할 수 없으면 false */
  toggleAgentView = (): boolean => {
    const s = this.get();
    const tab = activeTab(s.layouts[this.currentWorkspace()]);
    const pane = tab && panesOf(tab.root).find((p) => p.id === tab.focused);
    if (pane?.type !== "terminal") return false;
    const view = chatViewStore.getState();
    // 팀원 팝업이 키보드를 가져갔으면 그 팀원을 바꾼다 (팀원의 기본 보기는 원본이다).
    // 팝업이 원본 팀원을 띄우는 동안 리더 칸은 원본으로 고정되므로(보기 단추도 숨긴다) 리더를 바꾸는 것은 뜻이 없다
    const team = teamView(s, pane.session);
    const mate = team.open && team.mate !== null ? s.sessions[team.mate] : undefined;
    const mateChat = !!mate && chatCapable(mate) && chatSupported(this.hostKey, mate, view) && (view.overrides[chatKey(this.hostKey, mate.id)] ?? "terminal") === "chat";
    if (mate && !team.keys && !mateChat) return false;
    const session = mate && team.keys ? mate.id : pane.session;
    const info = s.sessions[session];
    if (!chatCapable(info) || !chatSupported(this.hostKey, info, view)) return false;
    const now = view.overrides[chatKey(this.hostKey, session)] ?? (mate && team.keys ? "terminal" : view.base);
    setAgentView(this.hostKey, session, now === "chat" ? "terminal" : "chat");
    return true;
  };

  currentPane(ws: WorkspaceId = this.currentWorkspace()): PaneRef | null {
    const p = focusedPane(activeTab(this.get().layouts[ws]));
    return p ? byId(p.id) : null;
  }

  /** 새 탭. 워크트리면 그 폴더에서, 아니면 홈에서 */
  newTab = async (ws: WorkspaceId = this.currentWorkspace(), input?: string, prompt?: string) => {
    const spawn: Spawn = { input: input ?? null, ...(prompt && { prompt }), cwd: isWorktreeWorkspace(ws) ? ws : null };
    await this.op({ op: "new_tab", workspace: ws, spawn });
  };

  /**
   * 끝난 구조화 claude 칸을 같은 자리에서 이어 간다. 이 세션에는 돌아갈 셸이 없어 새 세션으로 바꿔 끼운다.
   * 새 세션 번호를 돌려준다
   */
  resumeEnded = async (session: SessionId): Promise<SessionId | null> => {
    const s = this.get();
    const info = s.sessions[session];
    const place = paneOfSession(Object.values(s.layouts), session);
    const input = info && resumeLine(info);
    if (!place || !input) return null;
    const ids = () => new Set(Object.values(this.get().layouts).flatMap((l) => l.tabs.flatMap((t) => panesOf(t.root).flatMap((p) => (p.type === "terminal" ? [p.session] : [])))));
    const before = ids();
    await this.op({ op: "split", target: byId(place.pane.id), side: "right", spawn: { input, cwd: info.agent?.cwd || info.cwd } });
    const made = [...ids()].find((id) => !before.has(id)) ?? null;
    await this.op({ op: "close_pane", target: byId(place.pane.id) });
    return made;
  };

  split = async (side: Side, target: PaneRef | null = this.currentPane()) => {
    if (!target) return this.newTab();
    await this.op({ op: "split", target, side });
  };

  /**
   * 에이전트가 든 칸은 닫기 전에 묻는다 (닫으면 그 세션이 끝난다). 다른 터미널은 바로 닫는다.
   * 훅이 알려 온 에이전트가 없어도 셸 밑에 claude 같은 프로세스가 돌면 묻는다 (플러그인 없이 띄운 claude 등)
   */
  private guardClose(panes: number[], what: string, run: () => void) {
    const s = this.get();
    const terms = Object.values(s.layouts)
      .flatMap((l) => l.tabs)
      .flatMap((t) => panesOf(t.root))
      .flatMap((p) => (panes.includes(p.id) && p.type === "terminal" && s.sessions[p.session] ? [s.sessions[p.session]] : []))
      .filter((info) => info.state.state !== "exited");
    const ask = (busy: string[]) =>
      this.setDialog({
        kind: "confirm",
        title: `${what} 닫을까요?`,
        body: `${[...new Set(busy)].join(", ")}가 실행 중이에요. 닫으면 그 세션이 끝나요.`,
        action: "닫기",
        run,
      });
    const reported = terms.flatMap((t) => (t.agent ? [t.agent.kind] : []));
    if (reported.length) return ask(reported);
    if (!terms.length) return run();
    const timeout = new Promise<never>((_, reject) => setTimeout(() => reject(new Error("timeout")), 1500));
    Promise.race([this.services.host.runningAgents(terms.map((t) => t.id), AGENTS.map((a) => a.cmd)), timeout])
      .then((found) => (found.length ? ask(found.map((f) => f.name)) : run()))
      .catch(() => run());
  }

  closePane = (id: number) => this.guardClose([id], "칸을", () => void this.op({ op: "close_pane", target: byId(id) }));

  /** ⌘W: 칸 닫기 (탭의 마지막 칸이면 탭이 닫힌다) */
  closeCurrent = async () => {
    const t = this.currentPane();
    if (t?.by === "id") this.closePane(t.value);
  };

  focusPane = (id: number) => void this.op({ op: "focus", target: byId(id) });
  focusDir = (side: Side) => {
    const t = this.currentPane();
    if (t) void this.op({ op: "focus_dir", from: t, side });
  };
  focusCycle = (delta: number) => {
    const t = this.currentPane();
    if (t) void this.op({ op: "focus_cycle", from: t, delta });
  };
  zoom = () => {
    const t = this.currentPane();
    if (t) void this.op({ op: "zoom", target: t });
  };
  resizeBy = (delta: number, axis: "row" | "column") => {
    const t = this.currentPane();
    if (t) void this.op({ op: "resize_by", target: t, delta, axis });
  };
  equalize = () => {
    const ws = this.currentWorkspace();
    void this.op({ op: "equalize", tab: { by: "active", value: ws } });
  };
  selectTab = (id: number) => {
    // 누른 탭은 창 포커스 상태와 상관없이 본 것으로 친다 (포커스 판정이 늦거나 어긋나도 알림이 남지 않게)
    const tab = Object.values(this.get().layouts).flatMap((l) => l.tabs).find((t) => t.id === id);
    if (tab) this.markSessionsSeen(panesOf(tab.root).flatMap((p) => (p.type === "terminal" ? [p.session] : [])));
    void this.op({ op: "select_tab", tab: { by: "id", value: id } });
  };
  closeTab = (id: number) => {
    const tab = Object.values(this.get().layouts).flatMap((l) => l.tabs).find((t) => t.id === id);
    this.guardClose(tab ? panesOf(tab.root).map((p) => p.id) : [], "탭을", () => void this.op({ op: "close_tab", tab: { by: "id", value: id } }));
  };
  /** 이 탭만 남기고 같은 워크스페이스의 다른 탭을 닫는다 */
  closeOtherTabs = (id: number) => {
    const layout = Object.values(this.get().layouts).find((l) => l.tabs.some((t) => t.id === id));
    const others = layout?.tabs.filter((t) => t.id !== id) ?? [];
    this.guardClose(
      others.flatMap((t) => panesOf(t.root).map((p) => p.id)),
      `다른 탭 ${others.length}개를`,
      () => void this.services.host.layoutBatch(others.map((t) => ({ op: "close_tab" as const, tab: { by: "id" as const, value: t.id } }))).catch(this.fail),
    );
  };
  /** ⌘⇧[ ]: 이전·다음 탭 */
  selectNearTab = (delta: number) => {
    const layout = this.get().layouts[this.currentWorkspace()];
    if (!layout?.tabs.length) return;
    const i = layout.tabs.findIndex((t) => t.id === activeTab(layout)?.id);
    this.selectTab(layout.tabs[(i + delta + layout.tabs.length) % layout.tabs.length].id);
  };
  renameTab = (id: number, title: string) => void this.op({ op: "rename_tab", tab: { by: "id", value: id }, title: title || null });

  /** ⌘1~9: 지금 워크스페이스의 n 번째 탭 */
  selectTabIndex = (i: number) => {
    const tab = this.get().layouts[this.currentWorkspace()]?.tabs[i];
    if (tab) this.selectTab(tab.id);
  };

  /** 폰 화면이 넣는다. 폰에서 연 문서는 데스크톱에 칸을 만들지 않고 폰 화면으로 보이고, 만든 워크트리도 폰에서 바로 연다 */
  phone: { openDoc: (ws: WorkspaceId, doc: Record<string, string>) => void; worktreeReady: (ws: WorkspaceId) => void } | null = null;

  /** 문서(diff, 파일)를 새 탭으로 연다. 이미 열려 있으면 그 칸으로 간다. from: 누른 화면의 워크스페이스 (폰은 고른 워크트리가 없다) */
  openDoc = (doc: Record<string, string>, from?: WorkspaceId) => {
    if (this.phone) return this.phone.openDoc(from ?? this.get().active, doc);
    const ws = this.get().active;
    for (const tab of this.get().layouts[ws]?.tabs ?? [])
      for (const p of panesOf(tab.root))
        if (p.type === "doc" && sameDoc(p.doc, doc)) {
          // 같은 파일이 열려 있으면 그 칸으로. 줄이 다르면 그 줄로 옮긴다 (Markdown 이 미리보기였어도 줄을 보이게 원문으로)
          if ((p.doc.line ?? "") !== (doc.line ?? "")) {
            const next = { ...p.doc, ...doc };
            if (doc.line) delete next.view;
            void this.op({ op: "update_doc", pane: byId(p.id), doc: next });
          }
          void this.op({ op: "focus", target: byId(p.id) });
          return;
        }
    void this.op({ op: "open_doc", workspace: ws, doc });
  };

  // ---- 플로팅 워크스페이스 ----

  private saveFloating() {
    const { rect, maximized } = this.get().floating;
    localStorage.setItem(FLOATING_KEY, JSON.stringify({ rect, maximized }));
  }

  /**
   * ⌘⌥A, Ctrl+`, 플로팅 단추: 플로팅 패널을 열고 닫는다. 열 때는 앞서 원격 컴퓨터를 비췄어도 늘 이 컴퓨터 것을 연다
   * (원격 플로팅은 사이드바 그 컴퓨터 칸의 [열기] 나 패널 머리의 컴퓨터 고르기로 연다). 탭이 없으면 홈 폴더에서 셸을 띄운다
   */
  toggleFloating = async (maximized?: boolean): Promise<void> => {
    if (!this.isRoot) return this.root.toggleFloating(maximized);
    const s = this.get();
    if (s.floating.open) {
      this.set({ floating: { ...s.floating, open: false }, focusArea: "main" });
      return;
    }
    this.set({ floating: { ...s.floating, open: true, host: "", maximized: maximized || s.floating.maximized }, focusArea: "floating" });
    if (!this.get().layouts[FLOATING_WORKSPACE]?.tabs.length) await this.newTab(FLOATING_WORKSPACE);
  };

  /**
   * 이 모델 호스트의 플로팅 워크스페이스를 플로팅 패널에 띄운다 (사이드바 원격 컴퓨터 칸의 [플로팅], 패널 머리의 컴퓨터 고르기).
   * 이미 이 호스트를 비추며 열려 있으면 `toggle` 일 때 닫는다. 탭이 없으면 이 컴퓨터는 홈 폴더에서 셸을 띄우고,
   * 원격 컴퓨터는 띄우지 않고 빈 화면([새 터미널] · [claude 실행])을 보인다 (보려고 열었을 뿐인데 그 컴퓨터에 셸이 생겼다)
   */
  openFloating = async (toggle = false): Promise<void> => {
    const root = this.root;
    const s = root.get();
    if (s.floating.open && s.floating.host === this.hostKey) {
      if (toggle) root.set({ floating: { ...s.floating, open: false }, focusArea: "main" });
      else if (s.focusArea !== "floating") root.set({ focusArea: "floating" });
      return;
    }
    root.set({ floating: { ...s.floating, open: true, host: this.hostKey }, focusArea: "floating" });
    if (this.isRoot && !this.get().layouts[FLOATING_WORKSPACE]?.tabs.length) await this.newTab(FLOATING_WORKSPACE);
  };

  setFloatingRect = (rect: FloatingRect | null, maximized?: boolean) => {
    this.set((s) => ({ floating: { ...s.floating, rect, maximized: maximized ?? s.floating.maximized } }));
    this.saveFloating();
  };

  // ---- 테마 ----

  setTheme = (patch: Partial<ThemeSettings>) => {
    const theme = { ...this.get().theme, ...patch };
    saveThemeSettings(theme);
    this.set({ theme });
    void this.applyTheme();
  };

  // ---- 글꼴과 확대 ----

  /** 터미널 글꼴을 바꾼다. 새 글꼴을 등록한 뒤에 바꿔야 칸 크기를 그 글꼴로 잰다 */
  setTerminalFont = async (patch: Partial<TerminalFont>) => {
    const font = { ...this.get().terminalFont, ...patch };
    if (patch.size !== undefined) font.size = clampFontSize(patch.size);
    saveTerminalFont(font);
    if (patch.family !== undefined) {
      await registerTerminalFonts(this.services.host, font.family);
      void terminalFontsLoaded().then(() => this.refreshRenderers());
    }
    this.set({ terminalFont: font });
  };

  /** 글꼴 면(굵게 · 기울임)이 뒤늦게 들어왔다: 그림판을 새로 만들어 글자를 다시 그린다 */
  private refreshRenderers() {
    this.set((s) => ({ terminalFont: { ...s.terminalFont } }));
  }

  /** 지금 터미널 글자 크기 (설정 + ⌘+ ⌘-) */
  terminalFontSize = (s: AppState = this.get()) => clampFontSize(s.terminalFont.size + s.zoom.terminal);

  private setZoom(zoom: Zoom) {
    saveZoom(zoom);
    this.set({ zoom });
  }

  /** ⌘+ ⌘- ⌘0 을 터미널에서: 모든 터미널 글자 크기를 1px 씩, 0 이면 설정 크기로 */
  zoomTerminal = (dir: 1 | -1 | 0) => {
    const s = this.get();
    const terminal = dir === 0 ? 0 : clampFontSize(this.terminalFontSize() + dir) - s.terminalFont.size;
    this.setZoom({ ...s.zoom, terminal });
  };

  /** ⌘+ ⌘- ⌘0 을 대화 보기에서: 대화 글자 크기를 10% 씩 (60% ~ 200%), 0 이면 처음 크기로 */
  zoomChat = (dir: 1 | -1 | 0) => {
    const s = this.get();
    const chat = dir === 0 ? 0 : Math.max(-4, Math.min(10, (s.zoom.chat ?? 0) + dir));
    this.setZoom({ ...s.zoom, chat });
  };

  /** ⌘+ ⌘- ⌘0 을 터미널 밖에서: 앱 화면 배율. 껍데기가 확대를 못 하면(웹) false 를 돌려 브라우저에 맡긴다 */
  zoomUi = (dir: 1 | -1 | 0): boolean => {
    const host = this.services.host;
    if (!host.setUiZoom) return false;
    const s = this.get();
    const ui = dir === 0 ? 1 : nextUiZoom(s.zoom.ui, dir);
    this.setZoom({ ...s.zoom, ui });
    void host.setUiZoom(ui).catch((e) => this.fail(e));
    return true;
  };

  /**
   * 화면 토큰, 앱 엔진 색, 데몬 엔진 색을 지금 테마로 맞춘다. 원격 호스트 모델은 앱 엔진 색만 root 것을 따른다
   * (원격 데몬 터미널 색은 그 컴퓨터 설정 그대로 둔다)
   */
  private async applyTheme() {
    if (!this.isRoot) return this.setEngineColors(this.root.engineColors);
    const { theme, systemDark } = this.get();
    const r = applyTheme(theme, systemDark);
    this.setEngineColors(r.engine);
    for (const child of this.children.values()) child.setEngineColors(r.engine);
    this.services.engines.setDefaultColors?.(r.engine);
    try {
      await this.services.host.setTerminalColors(r.daemon);
    } catch (e) {
      console.warn("[thuminal] 데몬 터미널 색을 바꾸지 못했다", e);
    }
  }

  // ---- 브라우저 칸 ----

  private readonly browsers = new Set<number>();
  private readonly browserCommands = new Map<number, (cmd: "address") => void>();

  browserOpened = (id: number) => void this.browsers.add(id);

  /** 칸이 배치에서 없어진 웹뷰를 닫는다 */
  private reapBrowsers() {
    const live = new Set(Object.values(this.get().layouts).flatMap((l) => l.tabs.flatMap((t) => panesOf(t.root).map((p) => p.id))));
    for (const id of this.browsers)
      if (!live.has(id)) {
        this.browsers.delete(id);
        void this.services.host.browser?.close(id).catch(() => undefined);
      }
  }

  onBrowserCommand(id: number, cb: (cmd: "address") => void) {
    this.browserCommands.set(id, cb);
    return () => {
      if (this.browserCommands.get(id) === cb) this.browserCommands.delete(id);
    };
  }

  private onBrowserEvent(e: import("@thuminal/term-core").BrowserEvent) {
    switch (e.type) {
      case "title":
        setPage(pageKey(this.hostKey, e.id), { title: e.title });
        return;
      case "load": {
        setPage(pageKey(this.hostKey, e.id), { url: e.url, loading: e.loading });
        // 옮겨 간 주소를 배치에 남겨 다시 켜도 그 페이지로 연다
        const hit = Object.values(this.get().layouts).flatMap((l) => l.tabs.flatMap((t) => panesOf(t.root))).find((p) => p.id === e.id);
        if (!e.loading && hit?.type === "doc" && hit.doc.url !== e.url && !e.url.startsWith("about:"))
          void this.op({ op: "update_doc", pane: byId(e.id), doc: { ...hit.doc, url: e.url } });
        return;
      }
      case "focus":
        this.focusPaneQuiet(e.id);
        return;
      case "cursor":
        setPage(pageKey(this.hostKey, e.id), { cursor: e.cursor });
        return;
      case "key":
        // 페이지가 키보드를 잡고 있을 때 누른 앱 단축키를 메인 화면 단축키로 다시 보낸다
        this.focusPaneQuiet(e.id);
        // 페이지 쪽은 macOS 는 ⌘ 이 눌린 키와 ⌃1~9 · ⌃` 를 넘긴다. 그 밖은 Ctrl 을 누른 키와 Alt+숫자 · Alt+←→ 다
        // (meta 가 없으면 옛 껍데기라 ⌘ 키만 넘어왔다)
        window.dispatchEvent(
          new KeyboardEvent("keydown", { key: e.key, code: e.code, metaKey: IS_MAC && (e.meta ?? true), altKey: e.alt, shiftKey: e.shift, ctrlKey: e.ctrl, bubbles: true, cancelable: true }),
        );
        return;
      case "new_window": {
        const ws = Object.values(this.get().layouts).find((l) => l.tabs.some((t) => panesOf(t.root).some((p) => p.id === e.id)))?.workspace;
        if (ws) void this.newBrowserTab(ws, e.url);
        return;
      }
    }
  }

  /** 이 칸이 든 면에 키보드를 두고 그 칸을 포커스 칸으로 (이미 그렇다면 아무것도 하지 않는다) */
  private focusPaneQuiet(id: number) {
    const s = this.get();
    const hit = Object.values(s.layouts).find((l) => l.tabs.some((t) => panesOf(t.root).some((p) => p.id === id)));
    if (!hit) return;
    const area = hit.workspace === FLOATING_WORKSPACE && this.floatingShown(s) ? "floating" : "main";
    if (s.focusArea !== area) this.setFocusArea(area);
    if (focusedPane(activeTab(hit))?.id !== id) this.focusPane(id);
  }

  /** ⌘⇧B, "+" 메뉴: 새 브라우저 탭 */
  newBrowserTab = async (ws: WorkspaceId = this.currentWorkspace(), url = "about:blank") => {
    await this.op({ op: "new_tab", workspace: ws, doc: { kind: "browser", url } });
  };

  /** 칸 옆을 나눠 브라우저 칸을 연다 */
  splitBrowser = async (side: Side, target: PaneRef | null = this.currentPane(), url = "about:blank") => {
    if (!target) return this.newBrowserTab(undefined, url);
    await this.op({ op: "split", target, side, doc: { kind: "browser", url } });
  };

  /** 지금 포커스 칸이 브라우저면 그 칸 번호 */
  currentBrowser(): number | null {
    const p = focusedPane(activeTab(this.get().layouts[this.currentWorkspace()]));
    return p?.type === "doc" && p.doc.kind === "browser" ? p.id : null;
  }

  browserCommand(cmd: "back" | "forward" | "reload" | "address"): boolean {
    const id = this.currentBrowser();
    const b = this.services.host.browser;
    if (id === null || !b) return false;
    if (cmd === "back") void b.go(id, -1);
    else if (cmd === "forward") void b.go(id, 1);
    else if (cmd === "reload") void b.reload(id);
    else this.browserCommands.get(id)?.("address");
    return true;
  }

  // ---- 프로젝트, 워크트리 ----

  /** 폴더를 골라 프로젝트로 등록한다 (안에 저장소가 여럿이면 모두) */
  addProject = async (path?: string) => {
    try {
      const p = path ?? (await this.services.host.pickFolder());
      if (!p) return;
      const repos = await this.services.host.addRepos(p);
      await this.refreshWorkspace();
      const main = this.get().worktrees.find((w) => w.repo === repos[0]?.id && w.is_main);
      if (main) this.select(main.path);
    } catch (e) {
      this.fail(`프로젝트를 등록하지 못했어요: ${e}`);
    }
  };

  /**
   * Orca 에서 고른 것을 가져온다: 저장소 등록, (이름 없는) 워크트리에 Orca 표시 이름, claude 세션은 새 탭에서 `claude --resume`.
   * 하나가 실패해도 나머지는 한다. 끝나면 무엇을 했는지 알린다
   */
  /**
   * 떠 있는 claude 세션(`running`)은 `running` 방식으로 가져온다:
   * - fork: `--fork-session` 으로 기록을 복사한 새 세션을 연다. Orca 쪽 claude 는 그대로 돈다
   * - move: Orca 쪽 claude 를 끝낸 뒤 같은 세션을 이어 붙인다
   */
  importOrca = async (pick: {
    repos: string[];
    names: { path: string; name: string }[];
    parents: { path: string; parent: string }[];
    sessions: OrcaSession[];
    running: "fork" | "move";
  }) => {
    const host = this.services.host;
    const failed: string[] = [];
    let repos = 0;
    // 등록마다 앱이 워크트리 목록을 다시 읽으므로 하나씩 기다리지 않고 한꺼번에 보낸다
    await Promise.all(
      pick.repos.map((path) =>
        host.addRepo(path).then(
          () => repos++,
          (e) => failed.push(`${baseName(path)}: ${e}`),
        ),
      ),
    );
    await this.refreshWorkspace();
    let names = 0;
    const unnamed = pick.names.filter(({ path }) => this.get().worktrees.some((w) => w.path === path && !w.name));
    await Promise.all(unnamed.map(({ path, name }) => host.updateWorktree(path, { name }).then(() => names++, () => undefined)));
    // 하위 워크트리: thuminal 에 부모가 없는 워크트리만, 부모도 등록돼 있을 때
    let parents = 0;
    const wts = this.get().worktrees;
    const orphan = pick.parents.filter(({ path, parent }) => wts.some((w) => w.path === path && !w.parent) && wts.some((w) => w.path === parent));
    // 부모가 돌고 도는 경우는 데몬이 거절한다. 차례로 보낸다
    for (const { path, parent } of orphan) await host.updateWorktree(path, { parent }).then(() => parents++, () => undefined);
    let sessions = 0;
    for (const s of pick.sessions) {
      const wts = this.get().worktrees;
      const inside = (p: string) => s.cwd === p || s.cwd.startsWith(`${p}/`);
      const ws = s.floating
        ? FLOATING_WORKSPACE
        : (wts.find((w) => w.path === s.worktree)?.path ?? wts.filter((w) => inside(w.path)).sort((a, b) => b.path.length - a.path.length)[0]?.path ?? OTHER_WORKSPACE);
      let input = `claude --resume ${s.session_id}`;
      if (s.running && pick.running === "fork") input += " --fork-session";
      if (s.running && pick.running === "move") {
        const stopped = await host.stopClaudeSession(s.session_id).then(
          () => true,
          (e) => (failed.push(`${s.title || s.session_id}: Orca 쪽 claude를 끄지 못했어요 (${e})`), false),
        );
        if (!stopped) continue;
      }
      // 셸에서 치게 해서 thuminal claude 실행기(훅·권한·팀)로 뜨게 한다
      await host.layout({ op: "new_tab", workspace: ws, spawn: { command: [], input, cwd: s.cwd, env: {} }, focus: false }).then(
        () => sessions++,
        (e) => failed.push(`${s.title || s.session_id}: ${e}`),
      );
    }
    if (names || parents) await this.refreshWorkspace();
    const done = `Orca에서 가져왔어요: 프로젝트 ${repos}개, 워크트리 이름 ${names}개, 하위 워크트리 ${parents}개, claude 세션 ${sessions}개`;
    if (failed.length) this.fail(`${done}. 못 가져온 것: ${failed.join(" / ")}`);
    else this.notice(done);
  };

  removeProject = async (repo: string) => {
    await this.services.host.removeRepo(repo).catch(this.fail);
  };

  /** 그릴 워크스페이스 목록 (저장소 목록에 맞춘 것) */
  groupsOf = (s: AppState = this.get()): RepoGroup[] => normalizeGroups(s.groups, s.repos);

  /** 워크스페이스 목록을 통째로 데몬에 보낸다. 화면은 바로 바꾸고, 데몬이 거절하면 되돌린다. 데몬이 맞춘 목록을 돌려준다 */
  private saveGroups = async (next: RepoGroup[] | null): Promise<RepoGroup[] | null> => {
    if (!next) return null;
    const prev = this.get().groups;
    this.set({ groups: next });
    try {
      const groups = await this.services.host.setGroups(next);
      this.set({ groups });
      this.syncHostName(groups);
      return groups;
    } catch (e) {
      this.set({ groups: prev });
      this.fail(`워크스페이스를 바꾸지 못했어요: ${e}`);
      return null;
    }
  };

  /** 새 워크스페이스를 끝에 만들고(프로젝트 `repos` 를 옮겨 넣고) 새 id 를 돌려준다 */
  createGroup = async (name = NEW_GROUP_NAME, repos: string[] = []): Promise<string | null> => {
    const cur = this.groupsOf().map((g) => ({ ...g, repos: g.repos.filter((r) => !repos.includes(r)) }));
    const got = await this.saveGroups([...cur, { id: "", name, repos }]);
    return got?.find((g) => !cur.some((c) => c.id === g.id))?.id ?? null;
  };

  renameGroup = (id: string, name: string) => {
    const n = name.trim();
    if (!n) return;
    void this.saveGroups(this.groupsOf().map((g) => (g.id === id ? { ...g, name: n } : g)));
  };

  /** 워크스페이스를 지운다. 든 프로젝트는 기본으로 간다 */
  deleteGroup = (id: string) => void this.saveGroups(removeGroup(this.groupsOf(), id));

  /** 워크스페이스 차례를 `delta` 칸 옮긴다 */
  shiftGroup = (id: string, delta: number) => void this.saveGroups(shiftGroup(this.groupsOf(), id, delta));

  /** 프로젝트를 워크스페이스 `group` 의 `index` 자리(없으면 끝)로 옮긴다 */
  moveProject = (repo: string, group: string, index?: number) => void this.saveGroups(moveRepo(this.groupsOf(), repo, group, index));

  /** 워크트리를 만든다. 창은 바로 닫히고, 만드는 동안 사이드바에 진행 줄이 보인다 */
  /** 만들었는지 돌려준다. 못 만든 까닭은 오류로 알린다 */
  newWorktree = async (req: NewWorktree): Promise<boolean> => {
    const item = { repo: req.repo, branch: req.branch };
    this.set((s) => ({ creating: [...s.creating, item] }));
    try {
      const w = await this.services.host.createWorktree(req.repo, req.branch, { base: req.base, name: req.name || undefined, parent: req.parent });
      if (req.ticketKey) {
        try {
          await this.services.host.ticket({ op: "link_worktree", key: req.ticketKey, path: w.path, repo: w.repo });
        } catch (e) {
          this.fail(`티켓에 연결하지 못했어요: ${e}`);
        }
      }
      await this.refreshWorkspace();
      this.select(w.path);
      if (req.start === "shell") await this.newTab(w.path);
      else if (req.start === "claude") await this.newTab(w.path, "claude", req.prompt);
      this.phone?.worktreeReady(w.path);
      return true;
    } catch (e) {
      this.fail(`워크트리를 만들지 못했어요: ${e}`);
      return false;
    } finally {
      this.set((s) => ({ creating: s.creating.filter((c) => c !== item) }));
    }
  };

  removeWorktree = async (w: WorktreeInfo, opts: { force: boolean; deleteBranch: boolean; forceBranch: boolean }) => {
    try {
      if (!opts.force) {
        // 탭을 닫은 뒤에 git 이 거절하면 워크트리는 남고 돌던 터미널만 사라진다. 창이 본 상태는 옛것일 수 있어 새로 읽는다
        // (폴더가 이미 없으면 읽지 못한다. 그때는 데몬에 맡긴다)
        const st = await this.services.host.git.status(w.path).catch(() => null);
        if (st?.files.length) {
          this.fail(`커밋하지 않은 변경이 ${st.files.length}개 있어 워크트리를 지우지 않았어요. 그래도 지우려면 "바뀐 파일이 있어도 지우기"를 켜 주세요.`);
          return;
        }
      }
      for (const id of sessionsOf(this.get().layouts[w.path])) await this.services.host.remove(id);
      const note = await this.services.host.removeWorktree(w.repo, w.path, opts);
      if (note) this.notice(note);
      if (this.get().active === w.path) this.set({ active: OTHER_WORKSPACE });
      await this.refreshWorkspace();
    } catch (e) {
      this.fail(`워크트리를 지우지 못했어요: ${e}`);
    }
  };

  renameWorktree = async (w: WorktreeInfo, name: string) => {
    await this.services.host.updateWorktree(w.path, { name }).catch(this.fail);
  };

  togglePin = async (w: WorktreeInfo) => {
    await this.services.host.updateWorktree(w.path, { pinned: !w.pinned }).catch(this.fail);
  };

  /** 부모 워크트리를 바꾼다 (null 이면 부모에서 뗀다) */
  setWorktreeParent = async (w: WorktreeInfo, parent: string | null) => {
    await this.services.host.updateWorktree(w.path, { parent }).catch(this.fail);
  };

  /** 프로젝트의 워크트리 그룹 목록을 통째로 바꾼다. 데몬이 맞춘 목록을 돌려준다 (실패하면 null) */
  private saveWorktreeGroups = async (repo: string, groups: WorktreeGroup[]): Promise<WorktreeGroup[] | null> => {
    try {
      const r = await this.services.host.setWorktreeGroups(repo, groups);
      this.set((s) => ({ repos: s.repos.map((x) => (x.id === r.id ? r : x)) }));
      return r.groups ?? [];
    } catch (e) {
      this.fail(`워크트리 그룹을 바꾸지 못했어요: ${e}`);
      return null;
    }
  };

  /** 새 워크트리 그룹을 끝에 만들고, `add` 워크트리를 넣는다 */
  createWorktreeGroup = async (repo: string, name: string, color: string, add?: string) => {
    const cur = repoGroups(this.get().repos, repo);
    const got = await this.saveWorktreeGroups(repo, [...cur, { id: "", name: name.trim(), color }]);
    const id = got?.find((g) => !cur.some((c) => c.id === g.id))?.id;
    if (id && add) await this.services.host.updateWorktree(add, { group: id }).catch(this.fail);
    await this.refreshWorkspace();
  };

  editWorktreeGroup = (repo: string, id: string, change: { name: string; color: string }) =>
    void this.saveWorktreeGroups(
      repo,
      repoGroups(this.get().repos, repo).map((g) => (g.id === id ? { ...g, name: change.name.trim() || g.name, color: change.color } : g)),
    );

  /** 그룹 차례를 `delta` 칸 옮긴다 */
  shiftWorktreeGroup = (repo: string, id: string, delta: number) => void this.saveWorktreeGroups(repo, shiftWorktreeGroup(repoGroups(this.get().repos, repo), id, delta));

  /** 그룹을 푼다. 든 워크트리는 그룹 밖으로 나온다 */
  ungroupWorktreeGroup = async (repo: string, id: string) => {
    await this.saveWorktreeGroups(
      repo,
      repoGroups(this.get().repos, repo).filter((g) => g.id !== id),
    );
    await this.refreshWorkspace();
  };

  /**
   * 워크트리를 그룹에 넣는다 (null 이면 뺀다). 빼서 그 그룹에 든 워크트리가 하나도 남지 않으면 그룹도 지운다 (크롬 탭 그룹처럼).
   * 하위 워크트리는 부모를 따라가므로 맨 위 워크트리만 넣고 뺀다
   */
  setWorktreeGroup = async (w: WorktreeInfo, group: string | null) => {
    const before = this.get().worktrees.filter((x) => x.repo === w.repo);
    const groups = repoGroups(this.get().repos, w.repo);
    const left = effectiveGroup(w, before, groups);
    try {
      await this.services.host.updateWorktree(w.path, { group });
    } catch (e) {
      this.fail(e);
      return;
    }
    const empty = left && left !== group && !before.some((x) => x.path !== w.path && effectiveGroup(x, before, groups) === left);
    if (empty) await this.saveWorktreeGroups(w.repo, groups.filter((g) => g.id !== left));
    await this.refreshWorkspace();
  };
}

/** 창 전체 키만 고른다 */
function pickWindow(s: AppState): Partial<AppState> {
  const out: Record<string, unknown> = {};
  for (const k of WINDOW_KEYS) out[k] = s[k];
  return out as Partial<AppState>;
}

/** 화면 조각이 다룰 모델. 사이드바 원격 칸은 그 호스트 모델, 메인 면은 고른 호스트 모델로 감싼다 */
export const ModelContext = createContext<AppModel | null>(null);

export function useModel(): AppModel {
  const m = useContext(ModelContext);
  if (!m) throw new Error("ModelContext 밖에서 썼다");
  return m;
}

/** 상태 한 조각을 읽는다. 여러 값을 묶어 읽으면 useShallow 로 감싼다 */
export function useApp<T>(selector: (s: AppState) => T): T {
  return useStore(useModel().store, selector);
}
