// term-core HostApi 의 Tauri 구현. src-tauri/src/lib.rs 의 명령을 부른다.
//
// 한 클래스로 로컬과 원격 호스트를 같이 맡는다. `new TauriHostApi()` 는 로컬 데몬, `hosts.forHost(id)` 는 그 원격 호스트 데몬으로
// 보낸다 (데몬에 닿는 명령마다 `host` 인자를 싣는다. 없으면 로컬). 알림·배지·글꼴·배율·파일 끌어 놓기는 창 하나의
// 기능이라 원격 HostApi 에서도 로컬 것과 같다. 브라우저 칸은 칸 번호가 호스트마다 따로라 호스트를 실어 가른다.
// Finder·기본 앱·폴더 고르기처럼 로컬 경로를 쓰는 것은 원격이면 오류다.

import { getVersion } from "@tauri-apps/api/app";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { openPath, openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import { ACCESS_PROTOCOL_MINOR, APP_UPDATE_PROTOCOL_MINOR, FileConflictError, agentSettingsState, clipboardApi, transfersApi } from "@thuminal/term-core";
import type {
  AgentChat,
  AgentSession,
  BranchCompare,
  ChatDraftWire,
  ClaudeCommand,
  ClaudeModel,
  ClaudeProfile,
  ClaudeProfileModel,
  AgentImage,
  FontFaceInfo,
  AppUpdate,
  AppUpdateApi,
  AppUpdateStatus,
  KeyStep,
  UpdateProgress,
  AgentSettings,
  AgentSettingsState,
  Attachment,
  BranchList,
  BrowserEvent,
  BrowserHost,
  BrowserInput,
  CreateSession,
  DaemonEvent,
  DaemonInfo,
  DirEntry,
  FileContent,
  FilesApi,
  GitApi,
  GitStatus,
  HostApi,
  LayoutOp,
  LayoutResult,
  LineCount,
  OrcaScan,
  Permission,
  AutostartApi,
  PermissionsApi,
  PermissionState,
  ProcessReport,
  RemoteApi,
  RemoteDevice,
  TailnetHost,
  RemoteHost,
  RemoteHostsApi,
  RemoteStatus,
  ScreenAccess,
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
  UpdatesApi,
  WorkspaceLayout,
  WorktreeGroup,
  TicketBoard,
  TicketDetail,
  TicketOp,
  WorktreeInfo,
} from "@thuminal/term-core";

/** 앱 화면 배율. 창 하나의 것이라 로컬·원격 HostApi 가 같이 본다 */
let uiZoom = 1;

const IS_WINDOWS = /Windows/.test(navigator.userAgent);

const remoteOnly = (what: string) => Promise.reject(new Error(`원격 컴퓨터에서는 아직 쓸 수 없는 기능이에요: ${what}`));

/** 원격 호스트 관리 (src-tauri hosts_* 명령). 호스트마다 HostApi 를 하나씩 만들어 둔다 */
class TauriHosts implements RemoteHostsApi {
  private apis = new Map<string, TauriHostApi>();
  private listeners = new Set<(hosts: RemoteHost[]) => void>();
  private last: RemoteHost[] | null = null;
  private subscribed: Promise<void> | null = null;

  list(): Promise<RemoteHost[]> {
    return invoke("hosts_list");
  }

  add(url: string, name?: string): Promise<RemoteHost> {
    return invoke("hosts_add", { url, name: name ?? null });
  }

  remove(id: string): Promise<void> {
    this.apis.delete(id);
    return invoke("hosts_remove", { id });
  }

  async found(refresh = false): Promise<{ hosts: TailnetHost[]; error: string | null }> {
    const r = await invoke<{ hosts: TailnetHost[]; error?: string | null }>("daemon_request", { host: null, request: { type: "tailnet_hosts", refresh } });
    return { hosts: r.hosts, error: r.error ?? null };
  }

  async wake(node: string): Promise<{ by: string[] }> {
    const { by } = await invoke<{ by: string[] }>("daemon_request", { host: null, request: { type: "wake_host", node } });
    return { by };
  }

  auto(on?: boolean): Promise<boolean> {
    return invoke("hosts_auto", { on: on ?? null });
  }

  rename(id: string, name: string): Promise<void> {
    return invoke("hosts_rename", { id, name });
  }

  reconnect(id: string): Promise<void> {
    return invoke("hosts_reconnect", { id });
  }

  openScreen(id: string): Promise<void> {
    return invoke("screen_open", { id });
  }

  onChange(cb: (hosts: RemoteHost[]) => void): () => void {
    this.listeners.add(cb);
    if (this.last) cb(this.last);
    this.subscribed ??= (async () => {
      const channel = new Channel<RemoteHost[]>();
      channel.onmessage = (hosts) => {
        this.last = hosts;
        for (const l of this.listeners) l(hosts);
      };
      await invoke("hosts_subscribe", { channel });
    })().catch((e) => {
      this.subscribed = null;
      console.warn("원격 호스트 목록을 구독하지 못했다", e);
    });
    return () => this.listeners.delete(cb);
  }

  forHost(id: string): HostApi {
    let api = this.apis.get(id);
    if (!api) {
      api = new TauriHostApi(id);
      this.apis.set(id, api);
    }
    return api;
  }
}

export class TauriHostApi implements HostApi {
  readonly isRemote: boolean;
  readonly hosts?: RemoteHostsApi;
  readonly remote?: RemoteApi;
  readonly updates?: UpdatesApi;
  readonly permissions?: PermissionsApi;
  readonly autostart?: AutostartApi;

  /** hostId 를 비우면 로컬 데몬. 원격은 `hosts.forHost(id)` 로 만든다 */
  constructor(readonly hostId?: string) {
    this.isRemote = hostId !== undefined;
    if (!this.isRemote) {
      this.hosts = new TauriHosts();
      this.updates = {
        version: getVersion,
        check: () => invoke<AppUpdate | null>("update_check"),
        install: (onProgress) => {
          const progress = new Channel<UpdateProgress>();
          if (onProgress) progress.onmessage = onProgress;
          return invoke<void>("update_install", { progress });
        },
      };
      this.autostart = {
        get: () => invoke<boolean | null>("autostart_get"),
        set: (on) => invoke<boolean>("autostart_set", { on }),
      };
      // 알림은 앱에, 나머지는 원격 제어 도우미에 붙는 권한이라 데몬이 답한다
      this.permissions = {
        list: async () => {
          const [notify, access, daemon] = await Promise.all([invoke<PermissionState | null>("notify_permission"), this.screenAccess(), this.daemon()]);
          const list: Permission[] = [];
          if (notify) list.push({ id: "notify", state: notify });
          for (const id of ["screen", "input"] as const) {
            if (access?.[id] !== undefined) list.push({ id, state: access[id] ? "granted" : "unasked" });
          }
          // 관리자 승인을 받아 여는 것은 새 데몬만 안다
          const blocked = (daemon.protocol?.[1] ?? 0) >= APP_UPDATE_PROTOCOL_MINOR ? "unasked" : "denied";
          if (access && IS_WINDOWS) list.push({ id: "inbound", state: access.inbound === undefined ? "unknown" : access.inbound ? "granted" : blocked });
          // macOS 가 묻는 창은 늘 허용할 수 없어 설정에서만 켠다
          if (access?.clipboard !== undefined) list.push({ id: "clipboard", state: access.clipboard ? "granted" : "denied" });
          return list;
        },
        ask: async (id) => {
          if (id === "notify") await invoke<void>("notify_ask");
          else if (id !== "clipboard") await this.req({ type: "screen_access", ask: id });
        },
        openSettings: (id) => invoke<void>("open_permission_settings", { id }),
      };
      // 원격 접속 설정은 이 컴퓨터 데몬 것만 (원격 연결은 데몬이 받지 않는다)
      this.remote = {
        status: () => this.req<RemoteStatus>({ type: "get_remote" }, (r) => r.remote),
        set: (c) => this.req<RemoteStatus>({ type: "set_remote", enabled: c.enabled ?? null, port: c.port ?? null, lan: c.lan ?? null }, (r) => r.remote),
        pair: (name) => this.req({ type: "pair_remote", name }, (r) => ({ device: r.device as RemoteDevice, urls: r.urls as string[] })),
        rotate: () => this.req<RemoteStatus>({ type: "rotate_remote_token" }, (r) => r.remote),
        removeDevice: (id) => this.req<RemoteStatus>({ type: "remove_remote_device", id }, (r) => r.remote),
        screen: () => this.req<ScreenStatus>({ type: "get_screen" }, (r) => r.screen),
        allowScreen: (allowed) => this.req<ScreenStatus>({ type: "set_screen", allowed }, (r) => r.screen),
        removeScreenMonitors: () => this.req<ScreenStatus>({ type: "remove_screen_monitors" }, (r) => r.screen),
        screenLock: () => this.req<ScreenLock>({ type: "get_screen_lock" }, (r) => r.lock),
        setScreenLock: (on) => this.req<ScreenLock>({ type: "set_screen_lock", on }, (r) => r.lock),
        virtualScreen: () => this.req<VirtualScreen>({ type: "get_virtual_screen" }, (r) => r.screen),
        setVirtualScreen: (on) => this.req<VirtualScreen>({ type: "set_virtual_screen", on }, (r) => r.screen),
        kickScreen: (id) => this.req<void>({ type: "kick_screen", id: id ?? null }, () => undefined),
      };
    }
  }

  /** 원격 제어에 필요한 OS 권한. 옛 데몬은 이 요청을 모르고, 화면을 내보내지 못하는 설치본에는 물을 것이 없다 */
  private async screenAccess(): Promise<ScreenAccess | null> {
    if (((await this.daemon()).protocol?.[1] ?? 0) < ACCESS_PROTOCOL_MINOR || !(await this.remote?.screen())?.available) return null;
    return this.req<ScreenAccess>({ type: "screen_access", ask: null }, (r) => r.access);
  }

  /** 이 호스트 데몬으로 가는 Tauri 명령. `host` 가 undefined 면 JSON 에서 빠져 로컬이 된다 */
  private call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
    return invoke<T>(cmd, { ...args, host: this.hostId });
  }

  /** 데몬 요청을 그대로 넘긴다 (src-tauri daemon_request). 응답은 `{ type, ... }` 모양이다 */
  private async req<T>(request: Record<string, unknown>, pick: (r: Record<string, unknown>) => unknown = () => undefined): Promise<T> {
    const r = await this.call<Record<string, unknown>>("daemon_request", { request });
    return pick(r) as T;
  }

  /** 브라우저 칸(네이티브 웹뷰)은 창 좌표로 놓으므로 DOM 좌표에 앱 화면 배율을 곱한다 */
  private readonly at = (r: { x: number; y: number; width: number; height: number }) => {
    const z = uiZoom;
    return { x: r.x * z, y: r.y * z, w: r.width * z, h: r.height * z };
  };

  private readonly rect = (r: { x: number; y: number; width: number; height: number }): [number, number, number, number] => {
    const { x, y, w, h } = this.at(r);
    return [x, y, w, h];
  };

  readonly clipboard = clipboardApi((request, pick) => this.req(request, pick));
  readonly transfers = transfersApi((request, pick) => this.req(request, pick));

  readonly appUpdate: AppUpdateApi = {
    status: () => this.req<AppUpdateStatus>({ type: "get_app_update" }, (r) => r.update),
    start: () => this.req<AppUpdateStatus>({ type: "update_app" }, (r) => r.update),
  };

  readonly git: GitApi = {
    status: (worktree) => this.req<GitStatus>({ type: "git_status", worktree }, (r) => r.status),
    diff: (worktree, file, staged, committed = false) => this.req<string>({ type: "git_diff", worktree, file, staged, committed }, (r) => r.text),
    compare: (worktree) => this.req<BranchCompare>({ type: "git_compare", worktree }, (r) => r.compare),
    stage: (worktree, files) => this.req({ type: "git_stage", worktree, files }),
    unstage: (worktree, files) => this.req({ type: "git_unstage", worktree, files }),
    discard: (worktree, files) => this.req({ type: "git_discard", worktree, files }),
    commit: (worktree, message, all) => this.req<string>({ type: "git_commit", worktree, message, all }, (r) => r.text),
    push: (worktree) => this.req<string>({ type: "git_push", worktree }, (r) => r.text),
    branches: (repo) => this.req<BranchList>({ type: "list_branches", repo }, (r) => r.branches),
    lineCounts: (worktree) => this.req<LineCount[]>({ type: "git_line_counts", worktree }, (r) => r.counts),
  };

  readonly files: FilesApi = {
    list: (worktree, dir) => this.req<DirEntry[]>({ type: "list_dir", worktree, dir }, (r) => r.entries),
    read: (worktree, file) => this.req<FileContent>({ type: "read_file", worktree, file }, (r) => r.file),
    search: (worktree, query, caseSensitive) =>
      this.req({ type: "search_text", worktree, query, case_sensitive: caseSensitive }, (r) => ({ hits: r.hits as SearchHit[], truncated: !!r.truncated })),
    all: (worktree) => this.req({ type: "list_files", worktree }, (r) => ({ files: r.files as string[], truncated: !!r.truncated })),
    write: (worktree, file, text, expectModified) =>
      this.req<FileContent>({ type: "write_file", worktree, file, text, expect_modified: expectModified ?? null }, (r) => r.file).catch((e) => {
        // 데몬 오류는 `데몬이 오류로 답했어요: Conflict …` 글로 온다 (src-tauri err)
        throw /: Conflict /.test(String(e)) ? new FileConflictError(String(e).replace(/^.*?: Conflict /, "")) : e;
      }),
    // src-tauri media.rs 가 Range 를 받아 데몬에서 조각씩 읽는다
    mediaUrl: (worktree, file) =>
      `thuminal-file://localhost/?worktree=${encodeURIComponent(worktree)}&file=${encodeURIComponent(file)}${this.hostId ? `&host=${encodeURIComponent(this.hostId)}` : ""}`,
  };

  /**
   * 브라우저 칸. 칸 번호는 호스트마다 따로라 웹뷰 이름·이벤트에 호스트를 싣는다 (src-tauri browser.rs).
   * 웹뷰 자체는 이 컴퓨터에 뜨므로 원격 칸에서 연 localhost 는 원격이 아니라 이 컴퓨터를 가리킨다
   */
  /** 원격 호스트 브라우저 칸: 대리 주소의 origin → 원래 주소의 origin (웹뷰가 알리는 주소를 원래 주소로 되돌린다) */
  private proxyOrigins = new Map<string, string>();

  browserProxyUrl(url: string): Promise<string | null> {
    // 이 컴퓨터 데몬이면 웹뷰가 같은 컴퓨터라 바꿀 필요가 없다
    if (!this.hostId) return Promise.resolve(null);
    return this.call<string | null>("browser_proxy_url", { url }).catch(() => null);
  }

  /** 원격 호스트 칸이면 `localhost` 주소를 그 데몬의 대리 주소로 바꿔 웹뷰에 연다 */
  private async viewUrl(url: string): Promise<string> {
    const p = await this.browserProxyUrl(url);
    if (!p) return url;
    this.proxyOrigins.set(new URL(p).origin, new URL(url).origin);
    return p;
  }

  /** 웹뷰가 알린 주소가 대리 주소면 원래 주소로 (칸 주소 줄 · 배치에 남길 주소) */
  private realUrl(url: string): string {
    try {
      const u = new URL(url);
      const orig = this.proxyOrigins.get(u.origin);
      if (!orig) return url;
      u.searchParams.delete("thuminal_proxy");
      return `${orig}${u.pathname}${u.search}${u.hash}`;
    } catch {
      return url;
    }
  }

  /** 넘길 마우스 줄. 한 번에 하나씩 보내고, 기다리는 동안 쌓인 움직임은 마지막 것만 남긴다 */
  private inputQueue: { id: number; e: BrowserInput; done: () => void }[] = [];
  private inputBusy = false;

  private sendInput(id: number, e: BrowserInput): Promise<void> {
    return new Promise((done) => {
      const last = this.inputQueue[this.inputQueue.length - 1];
      if (e.kind === "move" && last?.e.kind === "move" && last.id === id) {
        last.done();
        this.inputQueue[this.inputQueue.length - 1] = { id, e, done };
      } else this.inputQueue.push({ id, e, done });
      void this.drainInput();
    });
  }

  private async drainInput() {
    if (this.inputBusy) return;
    this.inputBusy = true;
    try {
      for (let next = this.inputQueue.shift(); next; next = this.inputQueue.shift()) {
        const { x, y } = this.at({ x: next.e.x, y: next.e.y, width: 0, height: 0 });
        const z = uiZoom;
        await this.call("browser_input", { id: next.id, input: { ...next.e, x, y, dx: next.e.dx * z, dy: next.e.dy * z } }).catch(() => undefined);
        next.done();
      }
    } finally {
      this.inputBusy = false;
    }
  }

  readonly browser: BrowserHost = {
    // 웹뷰는 메인 웹뷰 밑에 깔린다 (src-tauri browser.rs). layer 는 모든 호스트 칸을 한 번에 보내므로 호스트를 싣지 않는다
    layer: (items) => invoke("browser_layer", { items: items.map((i) => ({ host: i.host, id: i.id, rects: i.rects.map((r) => this.rect(r)) })) }),
    // Windows 는 메인 웹뷰가 마우스를 받아서 칸 자리 마우스를 넘긴다 (src-tauri browser/win.rs)
    input: IS_WINDOWS ? (id, e) => this.sendInput(id, e) : undefined,
    open: async (id, url, at) => this.call("browser_open", { id, url: await this.viewUrl(url), ...this.at(at) }),
    setBounds: (id, at) => this.call("browser_bounds", { id, ...this.at(at) }),
    setVisible: (id, visible) => this.call("browser_visible", { id, visible }),
    navigate: async (id, url) => this.call("browser_navigate", { id, url: await this.viewUrl(url) }),
    go: (id, delta) => this.call("browser_go", { id, delta }),
    reload: (id) => this.call("browser_reload", { id }),
    focus: (id) => this.call("browser_focus", { id }),
    devtools: (id) => this.call("browser_devtools", { id }),
    close: (id) => this.call("browser_close", { id }),
    onEvent: (cb) => {
      let stop: (() => void) | null = null;
      let cancelled = false;
      const name = this.hostId ? `thuminal://browser/${this.hostId}` : "thuminal://browser";
      // 원격 호스트 칸은 웹뷰가 대리 주소를 알리므로 원래 주소로 되돌려 넘긴다
      const fix = (e: BrowserEvent): BrowserEvent => (e.type === "load" || e.type === "new_window" ? { ...e, url: this.realUrl(e.url) } : e);
      void listen<BrowserEvent>(name, (e) => cb(fix(e.payload))).then((un) => (cancelled ? un() : (stop = un)));
      return () => {
        cancelled = true;
        stop?.();
      };
    },
  };

  openUrl(url: string): Promise<void> {
    return openUrl(url);
  }

  private listeners = new Set<(e: DaemonEvent) => void>();
  private subscribed: Promise<void> | null = null;
  private info: Promise<DaemonInfo> | null = null;

  daemon(): Promise<DaemonInfo> {
    // 실패(원격이 끊겨 있다)는 남기지 않는다
    this.info ??= this.call<DaemonInfo>("daemon_info").catch((e) => {
      this.info = null;
      throw e;
    });
    return this.info;
  }

  listSessions(): Promise<SessionInfo[]> {
    return this.call("list_sessions");
  }

  createSession(req: CreateSession): Promise<SessionInfo> {
    return this.call("create_session", { req });
  }

  async attach(id: SessionId, format: SnapshotFormat, onOutput: (bytes: Uint8Array) => void): Promise<Attachment> {
    // 채널의 첫 메시지는 저장본, 그 뒤는 출력이다 (src-tauri attach 명령 참고)
    let snapshot: Uint8Array | null = null;
    let resolveSnapshot!: () => void;
    const gotSnapshot = new Promise<void>((r) => (resolveSnapshot = r));
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (buf) => {
      const bytes = new Uint8Array(buf);
      if (snapshot === null) {
        snapshot = bytes;
        resolveSnapshot();
      } else {
        onOutput(bytes);
      }
    };
    const r = await this.call<{ session: SessionInfo; format: SnapshotFormat }>("attach", { id, format, channel });
    await gotSnapshot;
    return {
      session: r.session,
      format: r.format,
      snapshot: snapshot!,
      detach: () => this.call("detach", { id }),
    };
  }

  input(id: SessionId, bytes: Uint8Array): Promise<void> {
    return this.call("input", { id, data: Array.from(bytes) });
  }

  resize(id: SessionId, cols: number, rows: number): Promise<void> {
    return this.call("resize", { id, cols, rows });
  }

  setLabels(id: SessionId, labels: Record<string, string>): Promise<void> {
    return this.call("set_labels", { id, labels });
  }

  setWatching(sessions: SessionId[]): Promise<void> {
    return this.req({ type: "set_watching", sessions });
  }

  kill(id: SessionId): Promise<void> {
    return this.call("kill", { id });
  }

  remove(id: SessionId): Promise<void> {
    return this.call("remove", { id });
  }

  listRepos(): Promise<RepoInfo[]> {
    return this.call("list_repos");
  }

  addRepo(path: string): Promise<RepoInfo> {
    return this.call("add_repo", { path });
  }

  removeRepo(repo: string): Promise<void> {
    return this.call("remove_repo", { repo });
  }

  repoIcon(repo: string): Promise<RepoIcon | null> {
    return this.req({ type: "repo_icon", repo }, (r) => r.icon ?? null);
  }

  listGroups(): Promise<RepoGroup[]> {
    return this.req<RepoGroup[]>({ type: "list_groups" }, (r) => r.groups);
  }

  setGroups(groups: RepoGroup[]): Promise<RepoGroup[]> {
    return this.req<RepoGroup[]>({ type: "set_groups", groups }, (r) => r.groups);
  }

  listWorktrees(): Promise<WorktreeInfo[]> {
    return this.call("list_worktrees");
  }

  createWorktree(repo: string, branch: string, opts?: { base?: string; name?: string; parent?: string }): Promise<WorktreeInfo> {
    return this.req<WorktreeInfo>(
      { type: "create_worktree", repo, branch, base: opts?.base ?? null, name: opts?.name ?? null, parent: opts?.parent ?? null },
      (r) => r.worktree,
    );
  }

  addRepos(path: string): Promise<RepoInfo[]> {
    return this.req<RepoInfo[]>({ type: "add_repos", path }, (r) => r.repos);
  }

  updateWorktree(path: string, change: { name?: string; pinned?: boolean; parent?: string | null; group?: string | null }): Promise<void> {
    // 데몬은 빈 글을 "부모에서 떼기" · "그룹에서 빼기" 로 받는다. 그룹은 줄 때만 싣는다 (옛 데몬도 받게)
    const parent = change.parent === undefined ? null : (change.parent ?? "");
    const group = change.group === undefined ? {} : { group: change.group ?? "" };
    return this.req({ type: "update_worktree", path, name: change.name ?? null, pinned: change.pinned ?? null, parent, ...group });
  }

  setWorktreeGroups(repo: string, groups: WorktreeGroup[]): Promise<RepoInfo> {
    return this.req<RepoInfo>({ type: "set_worktree_groups", repo, groups }, (r) => r.repo);
  }

  ticket(op: TicketOp): Promise<TicketBoard | TicketDetail | null> {
    const body = { type: "ticket", op };
    if (op.op === "board") return this.req<TicketBoard>(body, (r) => r.board);
    if (op.op === "delete") return this.req<null>(body).then(() => null);
    return this.req<TicketDetail>(body, (r) => r.detail);
  }

  getLayout(workspace?: string): Promise<WorkspaceLayout[]> {
    return this.req<WorkspaceLayout[]>({ type: "get_layout", workspace: workspace ?? null }, (r) => r.layouts);
  }

  layout(op: LayoutOp): Promise<LayoutResult> {
    return this.req<LayoutResult>({ type: "layout", op }, (r) => ({ layouts: r.layouts, created: r.created }));
  }

  layoutBatch(ops: LayoutOp[]): Promise<LayoutResult> {
    return this.req<LayoutResult>({ type: "layout_batch", ops }, (r) => ({ layouts: r.layouts, created: r.created }));
  }

  getTerminalColors(): Promise<TerminalColors | null> {
    return this.req<TerminalColors | null>({ type: "get_terminal_colors" }, (r) => r.colors ?? null);
  }

  setTerminalColors(colors: TerminalColors): Promise<void> {
    // 원격 터미널 색은 원격 설정 그대로 둔다 (그 컴퓨터 앱의 테마와 다투지 않는다)
    if (this.isRemote) return Promise.resolve();
    return this.req({ type: "set_terminal_colors", colors });
  }

  scanOrca(): Promise<OrcaScan> {
    return this.req<OrcaScan>({ type: "scan_orca" }, (r) => r.scan);
  }

  stopClaudeSession(sessionId: string): Promise<void> {
    return this.req({ type: "stop_claude_session", session_id: sessionId });
  }

  getAgentSettings(): Promise<AgentSettingsState> {
    return this.req({ type: "get_agent_settings" }, agentSettingsState);
  }

  setAgentSettings(settings: AgentSettings): Promise<AgentSettingsState> {
    return this.req({ type: "set_agent_settings", settings }, agentSettingsState);
  }

  claudeProfileModels(profile: ClaudeProfile): Promise<ClaudeProfileModel[]> {
    return this.req({ type: "claude_profile_models", profile }, (r) => ((r.models as ClaudeProfileModel[] | undefined) ?? []));
  }

  openPath(path: string): Promise<void> {
    if (this.isRemote) return remoteOnly("기본 앱으로 열기");
    return openPath(path);
  }

  resolvePath(path: string, bases: string[]): Promise<{ path: string; isDir: boolean } | null> {
    return this.req({ type: "resolve_path", path, bases }, (r) => (r.path ? { path: String(r.path), isDir: !!r.is_dir } : null));
  }

  readScreen(session: SessionId, colors: boolean): Promise<string> {
    return this.req({ type: "read_screen", session, format: colors ? "vt" : "plain", scrollback: false }, (r) => String(r.text));
  }

  claudeModels(): Promise<ClaudeModel[]> {
    return this.req({ type: "claude_models" }, (r) => r.models);
  }

  sendText(session: SessionId, text: string): Promise<void> {
    return this.req({ type: "send_text", session, text });
  }

  sendKeys(session: SessionId, keys: KeyStep[], askedAt?: number): Promise<void> {
    return this.req({ type: "send_keys", session, keys, asked_at: askedAt });
  }

  chatSend(session: SessionId, message: { text: string; images?: string[]; uuid?: string | null; priority?: "now" | "next" | "later" | null }): Promise<void> {
    return this.req({ type: "chat_send", session, text: message.text, images: message.images ?? [], uuid: message.uuid ?? null, priority: message.priority ?? null });
  }

  chatAnswer(session: SessionId, answer: { request_id: string; behavior: "allow" | "deny"; updated_input?: unknown; message?: string | null }): Promise<void> {
    return this.req({ type: "chat_answer", session, request_id: answer.request_id, behavior: answer.behavior, updated_input: answer.updated_input ?? null, message: answer.message ?? null });
  }

  chatControl(session: SessionId, control: unknown): Promise<unknown> {
    return this.req({ type: "chat_control", session, control }, (r) => r.value ?? null);
  }

  getChatDraft(session: SessionId): Promise<ChatDraftWire> {
    return this.req({ type: "get_chat_draft", session }, (r) => r.draft);
  }

  setChatDraft(session: SessionId, draft: ChatDraftWire): Promise<ChatDraftWire> {
    return this.req({ type: "set_chat_draft", session, draft }, (r) => r.draft);
  }

  claudeCommands(session: SessionId): Promise<ClaudeCommand[]> {
    return this.req({ type: "claude_commands", session }, (r) => r.commands);
  }

  agentSessions(session: SessionId): Promise<AgentSession[]> {
    return this.req({ type: "agent_sessions", session }, (r) => r.sessions);
  }

  agentImages(session: SessionId): Promise<AgentImage[]> {
    return this.req({ type: "agent_images", session }, (r) => r.images);
  }

  agentChat(session: SessionId, known: { transcript: string; offset: number; stamp?: string } | null, tail: number, subagent?: string): Promise<AgentChat> {
    return this.req(
      { type: "agent_chat", session, transcript: known?.transcript ?? null, offset: known?.offset ?? 0, stamp: known?.stamp || null, tail, subagent: subagent ?? null },
      (r) => r.chat,
    );
  }

  agentImage(session: SessionId, id: string, thumb: boolean): Promise<{ mediaType: string; data: string }> {
    return this.req({ type: "agent_image", session, id, thumb }, (r) => ({ mediaType: String(r.media_type), data: String(r.data) }));
  }

  writeClipboard(text: string): Promise<void> {
    return writeText(text);
  }

  savePasteImage(data: string, ext: string): Promise<string> {
    return this.req({ type: "save_paste_image", data, ext }, (r) => String(r.path));
  }

  savePasteFile(data: string, name: string): Promise<string> {
    return this.req({ type: "save_paste_file", data, name }, (r) => String(r.path));
  }

  runningAgents(sessions: SessionId[], names: string[]): Promise<{ session: SessionId; name: string }[]> {
    return this.req({ type: "running_agents", sessions, names }, (r) => r.found);
  }

  listProcesses(): Promise<ProcessReport> {
    return this.req({ type: "list_processes" }, (r) => r.report);
  }

  async stopProcess(pid: number, port: number, force = false): Promise<void> {
    await this.req({ type: "stop_process", pid, port, force });
  }

  findCommands(names: string[]): Promise<string[]> {
    return this.req<string[]>({ type: "find_commands", names }, (r) => r.found);
  }

  async pickFolder(): Promise<string | null> {
    if (this.isRemote) return remoteOnly("폴더 고르기");
    const r = await openDialog({ directory: true, multiple: false, title: "프로젝트 폴더 고르기" });
    return typeof r === "string" ? r : null;
  }

  async pickPaths(folders: boolean): Promise<string[]> {
    if (this.isRemote) return remoteOnly("파일 고르기");
    return (await openDialog({ directory: folders, multiple: true, title: folders ? "보낼 폴더 고르기" : "보낼 파일 고르기" })) ?? [];
  }

  reveal(path: string): Promise<void> {
    if (this.isRemote) return remoteOnly("Finder 에서 보기");
    return revealItemInDir(path);
  }

  removeWorktree(repo: string, path: string, opts: { force: boolean; deleteBranch: boolean; forceBranch?: boolean }): Promise<string> {
    return this.call("remove_worktree", { repo, path, force: opts.force, deleteBranch: opts.deleteBranch, forceBranch: opts.forceBranch ?? false });
  }

  idleLockReset(): Promise<{ requested: boolean; path: string }> {
    return invoke("idle_lock_reset");
  }

  async setUiZoom(scale: number): Promise<void> {
    uiZoom = scale;
    await invoke("set_ui_zoom", { scale });
  }

  fontFaces(family: string): Promise<FontFaceInfo[]> {
    return invoke<FontFaceInfo[]>("font_faces", { family });
  }

  fontSource(face: FontFaceInfo): Promise<ArrayBuffer> {
    return invoke<ArrayBuffer>("font_face_data", { id: face.id });
  }

  onFileDrop(cb: (paths: string[], x: number, y: number) => void): () => void {
    let stop: (() => void) | null = null;
    let cancelled = false;
    void getCurrentWebview()
      .onDragDropEvent((e) => {
        if (e.payload.type !== "drop") return;
        // 놓은 자리는 기기 픽셀이다
        const r = window.devicePixelRatio || 1;
        cb(e.payload.paths, e.payload.position.x / r, e.payload.position.y / r);
      })
      .then((un) => (cancelled ? un() : (stop = un)));
    return () => {
      cancelled = true;
      stop?.();
    };
  }

  notify(n: { title: string; subtitle?: string; body: string; session: number; sound: boolean }): Promise<void> {
    return invoke("notify", { title: n.title, subtitle: n.subtitle ?? null, body: n.body, session: n.session, sound: n.sound });
  }

  onNotificationClick(cb: (session: number) => void): () => void {
    let stop: (() => void) | null = null;
    let cancelled = false;
    void listen<{ session: number }>("thuminal://notification-click", (e) => cb(e.payload.session)).then((un) => (cancelled ? un() : (stop = un)));
    return () => {
      cancelled = true;
      stop?.();
    };
  }

  onOpenFiles(cb: (paths: string[]) => void): () => void {
    let stop: (() => void) | null = null;
    let cancelled = false;
    // 이벤트에는 경로가 없다. 받을 때마다 쌓인 것을 가져가므로 구독 전에 쌓인 것과 겹쳐 두 번 열리지 않는다
    const take = () =>
      void invoke<string[]>("take_opened_files").then(
        (paths) => !cancelled && paths.length > 0 && cb(paths),
        () => undefined,
      );
    void listen("thuminal://open-files", take).then((un) => {
      if (cancelled) return un();
      stop = un;
      take();
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }

  setBadge(count: number): Promise<void> {
    return invoke("set_badge", { count });
  }

  onEvent(cb: (e: DaemonEvent) => void): () => void {
    this.listeners.add(cb);
    this.subscribed ??= (async () => {
      const channel = new Channel<DaemonEvent>();
      channel.onmessage = (e) => {
        // 다시 붙은 데몬은 새 판일 수 있다 (데몬을 다시 띄웠다)
        if (e.type === "daemon_reconnected") this.info = null;
        for (const l of this.listeners) l(e);
      };
      await this.call("subscribe_events", { channel });
    })().catch((e) => {
      this.subscribed = null;
      console.warn("데몬 이벤트를 구독하지 못했다", this.hostId ?? "로컬", e);
    });
    return () => this.listeners.delete(cb);
  }
}
