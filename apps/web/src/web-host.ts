// term-core HostApi 의 웹 구현. 데몬 원격 접속(`/ws`) 웹소켓으로 데몬 프로토콜을 그대로 말한다.
//
// 웹소켓 메시지 하나 = 프레임 하나에서 길이 머리를 뗀 것: [종류 u8][내용]. 데몬 안에서 유닉스 소켓 연결과 똑같이 처리된다.
// - 0 JSON: 요청 `{kind:"request", id, request}` / 응답 `{kind:"response", id, ok|err}` / 이벤트 `{kind:"event", event}`
// - 1 출력 [세션 u64][바이트], 2 입력 [세션 u64][바이트], 3 저장본 [세션 u64][형식 u8][바이트]
// 연결이 끊기면 다시 붙고 `daemon_reconnected` 이벤트를 흘린다 (화면이 다시 붙는다).
//
// 폰이 백그라운드에 가면 웹소켓이 끊긴 줄 모른 채 "열림"으로 남는다 (망이 조용히 끊긴 반쯤 열린 연결). 그대로 두면 돌아와서
// 보낸 입력은 사라지고, 끊긴 것을 알아채는 데 몇십 초가 걸린다. 또 claude 처럼 출력이 많은 세션은 백그라운드 동안 쌓인 출력을
// 돌아와서 다 받아 그려야 한다. 그래서:
// - 오래(`HIDDEN_CLOSE_MS`) 가려져 있으면 연결을 먼저 닫고, 돌아오면 새로 붙는다 (쌓인 출력 대신 저장본 하나만 받는다).
// - 잠깐 가려졌다 돌아오면 `status` 요청으로 살아 있는지 보고(`PROBE_MS` 안에 답이 없으면) 바로 새로 붙는다.
// - 붙기(`CONNECT_MS`)와 기기 확인(`CHECK_MS`)에도 시간 한도를 둔다. 망이 끊긴 곳에서는 둘 다 한참 걸려 멈춘 것처럼 보였다.

import { FileConflictError, agentSettingsState, clipboardApi, transfersApi } from "@thuminal/term-core";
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
  AgentSettings,
  AgentSettingsState,
  Attachment,
  BranchList,
  CreateSession,
  DaemonEvent,
  DaemonInfo,
  DirEntry,
  FileContent,
  FilesApi,
  GitApi,
  GitStatus,
  HostApi,
  KeyStep,
  LayoutOp,
  LayoutResult,
  LineCount,
  OrcaScan,
  ProcessReport,
  RepoGroup,
  RepoIcon,
  RepoInfo,
  SearchHit,
  SessionId,
  SessionInfo,
  SnapshotFormat,
  TerminalColors,
  WorkspaceLayout,
  WorktreeGroup,
  TicketBoard,
  TicketDetail,
  TicketOp,
  WorktreeInfo,
} from "@thuminal/term-core";

import { WebTransferWire } from "./transfer-wire";

const PROTOCOL_MAJOR = 1;
const PROTOCOL_MINOR = 6;

/** 이만큼 가려져 있으면 연결을 닫는다 */
const HIDDEN_CLOSE_MS = 30_000;
/** 이만큼 넘게 가려졌다 돌아오면 연결이 살아 있는지 본다 */
const PROBE_AFTER_MS = 3_000;
/** 살아 있는지 물어본 답을 이만큼 기다린다 */
const PROBE_MS = 2_000;
/** 웹소켓이 열리기를 이만큼 기다린다 */
const CONNECT_MS = 6_000;
/** 우리 화면이 보낸 요청이라는 표시 (데몬 `CLIENT_HEADER`). 다른 웹 페이지는 이 머리를 붙이지 못한다 */
const CLIENT = { "x-thuminal-client": "web" };
/** 받아 주는지 물어보는 요청을 이만큼 기다린다 */
const CHECK_MS = 3_000;

const enc = new TextEncoder();
const dec = new TextDecoder();

type Json = Record<string, unknown>;

/** 연결 상태. 화면 위 띠가 본다 */
export type ConnState = "connecting" | "open" | "closed" | "unauthorized";

export class WebHostApi implements HostApi {
  readonly isRemote = true;
  private ws: WebSocket | null = null;
  private ready: Promise<void> | null = null;
  private nextId = 1;
  private waits = new Map<number, { resolve: (r: Json) => void; reject: (e: Error) => void }>();
  private outputs = new Map<number, (bytes: Uint8Array) => void>();
  private snapshots = new Map<number, Uint8Array>();
  private listeners = new Set<(e: DaemonEvent) => void>();
  private stateListeners = new Set<(s: ConnState) => void>();
  private info: DaemonInfo | null = null;
  private everOpened = false;
  private retry = 0;
  private retryTimer = 0;
  private hiddenAt = 0;
  private hiddenTimer = 0;
  /** 가려져서 연결을 닫았다. 다시 보일 때까지 요청이 새로 붙지 않는다 (git 상태 같은 주기 요청이 곧바로 다시 붙였다) */
  private parked = false;
  /** 붙는 중인 connect() 를 실패로 끝낸다 (붙기 전에 연결을 버릴 때) */
  private abortConnect: (() => void) | null = null;
  state: ConnState = "connecting";

  constructor(
    /** `http://100.x.y.z:6780` (끝 / 없이) */
    private readonly base: string,
    /** 데몬이 준 표(같은 Tailscale 계정, `authorize`)나 예전 접속 토큰 */
    private token: string,
  ) {
    document.addEventListener("visibilitychange", () => (document.visibilityState === "visible" ? this.resume() : this.suspend()));
    // 안드로이드 앱이 화면으로 돌아올 때 부른다 (웹뷰가 visibilitychange 를 내지 않는 경우가 있다)
    (window as unknown as { thuminalResume?: () => void }).thuminalResume = () => this.resume(true);
  }

  /** 가려졌다. 오래 가려져 있으면 연결을 닫는다 */
  private suspend() {
    this.hiddenAt = Date.now();
    clearTimeout(this.hiddenTimer);
    this.hiddenTimer = window.setTimeout(() => {
      if (document.visibilityState !== "hidden") return;
      clearTimeout(this.retryTimer);
      this.parked = true;
      if (this.ws) this.drop();
    }, HIDDEN_CLOSE_MS);
  }

  /** 다시 보인다. 닫혀 있으면 바로 붙고, 열려 있으면 살아 있는지 본다 (force: 가려졌던 시간과 상관없이) */
  private resume(force = false) {
    clearTimeout(this.hiddenTimer);
    const away = this.hiddenAt ? Date.now() - this.hiddenAt : 0;
    this.hiddenAt = 0;
    this.parked = false;
    if (!this.ws) {
      // 확인받지 못해 멈췄어도 다시 해 본다 (그사이 Tailscale 에 로그인했을 수 있다)
      this.reconnectNow();
      return;
    }
    if ((!force && away < PROBE_AFTER_MS) || this.state !== "open") return;
    const ws = this.ws;
    const timeout = new Promise<never>((_, reject) => setTimeout(() => reject(new Error("timeout")), PROBE_MS));
    Promise.race([this.send({ type: "status" }), timeout]).catch(() => {
      // 답이 없다: 반쯤 열린 연결이다. 끊긴 것으로 치고 바로 새로 붙는다
      if (this.ws !== ws) return;
      this.drop();
      this.reconnectNow();
    });
  }

  /** 지금 연결을 버린다. 끊겼을 때처럼 기다리던 요청을 실패시키고 화면이 다시 붙게 한다 (다시 붙기는 부르는 쪽이 한다) */
  private drop() {
    const ws = this.ws;
    if (!ws) return;
    ws.onopen = ws.onmessage = ws.onclose = null;
    try {
      ws.close();
    } catch {
      // 이미 닫혔다
    }
    this.closed(ws);
    this.setState("closed");
  }

  /** 연결이 끊긴 뒤 정리한다 */
  private closed(ws: WebSocket) {
    if (this.ws !== ws) return;
    this.ws = null;
    this.ready = null;
    this.abortConnect?.();
    for (const w of this.waits.values()) w.reject(new Error("데몬과 연결이 끊겼어요"));
    this.waits.clear();
    this.outputs.clear();
  }

  onState(cb: (s: ConnState) => void): () => void {
    this.stateListeners.add(cb);
    cb(this.state);
    return () => this.stateListeners.delete(cb);
  }

  private setState(s: ConnState) {
    this.state = s;
    for (const l of this.stateListeners) l(s);
  }

  private connect(): Promise<void> {
    if (this.parked) return Promise.reject(new Error("데몬과 연결이 끊겼어요"));
    this.ready ??= new Promise<void>((resolve, reject) => {
      this.setState("connecting");
      const ws = new WebSocket(`${this.base.replace(/^http/, "ws")}/ws?token=${encodeURIComponent(this.token)}`);
      ws.binaryType = "arraybuffer";
      this.ws = ws;
      let opened = false;
      const fail = (e: Error) => {
        clearTimeout(slow);
        this.abortConnect = null;
        reject(e);
      };
      this.abortConnect = () => fail(new Error("데몬에 연결하지 못했어요"));
      // 망이 끊긴 곳에서는 열리지도 닫히지도 않고 한참 걸린다. 시간이 넘으면 끊긴 것으로 친다
      const slow = window.setTimeout(() => {
        if (opened || this.ws !== ws) return;
        ws.onopen = ws.onmessage = ws.onclose = null;
        ws.close();
        this.closed(ws);
        void this.afterClose();
      }, CONNECT_MS);
      ws.onopen = async () => {
        opened = true;
        clearTimeout(slow);
        this.abortConnect = null;
        try {
          const r = await this.send({ type: "hello", protocol_major: PROTOCOL_MAJOR, protocol_minor: PROTOCOL_MINOR, client: "web" });
          this.info = { engine: String(r.engine), version: String(r.daemon_version), protocol: [Number(r.protocol_major), Number(r.protocol_minor)] };
          this.retry = 0;
          this.setState("open");
          const again = this.everOpened;
          this.everOpened = true;
          resolve();
          if (again) for (const l of this.listeners) l({ type: "daemon_reconnected" });
        } catch (e) {
          reject(e as Error);
        }
      };
      ws.onmessage = (e) => this.receive(new Uint8Array(e.data as ArrayBuffer));
      ws.onclose = () => {
        if (this.ws !== ws) return;
        this.closed(ws);
        void this.afterClose();
      };
    });
    return this.ready;
  }

  /**
   * 데몬이 이 기기를 받아 주는지 묻는다. 같은 Tailscale 계정이면 표를 받아 토큰 자리에 쓴다: 웹소켓과 fetch 는 표 없이도 되지만,
   * 머리를 붙이지 못하는 `<img>` · 글꼴 주소는 표가 있어야 한다. 데몬이 다시 뜨면 표가 바뀌므로 다시 붙을 때마다 묻는다
   */
  async authorize(): Promise<"ok" | "denied" | "unreachable"> {
    try {
      const r = await fetch(`${this.base}/api/check?token=${encodeURIComponent(this.token)}`, { headers: CLIENT, cache: "no-store", signal: AbortSignal.timeout(CHECK_MS) });
      if (r.status === 401) return "denied";
      if (r.status === 200) {
        const { ticket } = (await r.json()) as { ticket?: unknown };
        if (typeof ticket === "string") this.token = ticket;
      }
      return r.ok ? "ok" : "unreachable";
    } catch {
      return "unreachable";
    }
  }

  /** 받아 주지 않아 끊겼으면 멈추고, 아니면 조금 기다렸다 다시 붙는다 */
  private async afterClose() {
    if ((await this.authorize()) === "denied") {
      this.setState("unauthorized");
      return;
    }
    this.setState("closed");
    // 가려져 있는 동안은 다시 붙지 않는다 (돌아오면 resume 이 붙는다)
    if (document.visibilityState === "hidden") return;
    const delay = Math.min(10_000, 500 * 2 ** this.retry++);
    clearTimeout(this.retryTimer);
    this.retryTimer = window.setTimeout(() => void this.connect().catch(() => {}), delay);
  }

  reconnectNow() {
    clearTimeout(this.retryTimer);
    this.retry = 0;
    void this.connect().catch(() => {});
  }

  private receive(b: Uint8Array) {
    const kind = b[0];
    if (kind === 0) {
      const m = JSON.parse(dec.decode(b.subarray(1))) as Json;
      if (m.kind === "response") {
        const w = this.waits.get(m.id as number);
        if (!w) return;
        this.waits.delete(m.id as number);
        if (m.ok) w.resolve(m.ok as Json);
        else {
          const err = m.err as Json | undefined;
          const message = String(err?.message ?? "데몬 오류");
          w.reject(err?.code === "conflict" ? new FileConflictError(message) : new Error(message));
        }
      } else if (m.kind === "event") {
        for (const l of this.listeners) l(m.event as DaemonEvent);
      }
      return;
    }
    const view = new DataView(b.buffer, b.byteOffset, b.byteLength);
    const session = Number(view.getBigUint64(1));
    if (kind === 1) this.outputs.get(session)?.(b.slice(9));
    else if (kind === 3) this.snapshots.set(session, b.slice(10));
  }

  /** 요청을 보내고 응답 `ok` 를 돌려준다 (붙기 전에는 쓰지 않는다: hello 가 쓴다) */
  private send(request: Json): Promise<Json> {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) return Promise.reject(new Error("데몬과 연결이 끊겼어요"));
    const id = this.nextId++;
    const body = enc.encode(JSON.stringify({ kind: "request", id, request }));
    const frame = new Uint8Array(1 + body.length);
    frame.set(body, 1);
    return new Promise((resolve, reject) => {
      this.waits.set(id, { resolve, reject });
      ws.send(frame);
    });
  }

  private async req<T>(request: Json, pick: (r: Json) => unknown = () => undefined): Promise<T> {
    await this.connect();
    return pick(await this.send(request)) as T;
  }

  readonly clipboard = clipboardApi((request, pick) => this.req(request, pick));
  readonly transfers = transfersApi((request, pick) => this.req(request, pick));
  readonly transferWire = new WebTransferWire(
    (path, init) => fetch(`${this.base}${path}`, { ...init, headers: { ...CLIENT, ...init?.headers }, cache: "no-store" }),
    // 링크에는 머리를 붙이지 못해 데몬이 준 표를 쓴다
    (path) => `${this.base}${path}?token=${encodeURIComponent(this.token)}`,
  );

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
      this.req<FileContent>({ type: "write_file", worktree, file, text, expect_modified: expectModified ?? null }, (r) => r.file),
    // 데몬 웹 서버가 Range 로 낸다 (daemon remote.rs `/api/file`)
    mediaUrl: (worktree, file) =>
      `${this.base}/api/file?token=${encodeURIComponent(this.token)}&worktree=${encodeURIComponent(worktree)}&file=${encodeURIComponent(file)}`,
  };

  async browserProxyUrl(url: string): Promise<string | null> {
    const { port, ticket } = await this.req<{ port: number | null; ticket: string | null }>({ type: "browser_proxy", url }, (r) => ({ port: r.port ?? null, ticket: r.ticket ?? null }));
    if (port == null) return null;
    // 데몬 대리 포트는 이 웹 화면이 붙은 데몬 호스트에서 연다. 처음 열 때 그 포트의 표를 실어 쿠키로 바꾼다
    const view = new URL(this.base);
    const orig = new URL(url);
    view.port = String(port);
    view.pathname = orig.pathname;
    view.search = orig.search;
    view.hash = orig.hash;
    view.searchParams.append("thuminal_proxy", ticket ?? this.token);
    return view.toString();
  }

  async daemon(): Promise<DaemonInfo> {
    await this.connect();
    return this.info!;
  }

  listSessions(): Promise<SessionInfo[]> {
    return this.req({ type: "list_sessions" }, (r) => r.sessions);
  }

  createSession(req: CreateSession): Promise<SessionInfo> {
    return this.req({ type: "create_session", ...req }, (r) => r.session);
  }

  async attach(id: SessionId, format: SnapshotFormat, onOutput: (bytes: Uint8Array) => void): Promise<Attachment> {
    await this.connect();
    // 출력 받을 곳을 먼저 건다. 데몬은 저장본 → 응답 → 출력 순서로 보낸다
    this.outputs.set(id, onOutput);
    let r: Json;
    try {
      r = await this.send({ type: "attach", session: id, snapshot: format });
    } catch (e) {
      this.outputs.delete(id);
      throw e;
    }
    const snapshot = this.snapshots.get(id) ?? new Uint8Array();
    this.snapshots.delete(id);
    return {
      session: r.session as SessionInfo,
      format,
      snapshot,
      detach: async () => {
        this.outputs.delete(id);
        await this.req({ type: "detach", session: id }).catch(() => {});
      },
    };
  }

  async input(id: SessionId, bytes: Uint8Array): Promise<void> {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    // 이 연결에서 붙지 않은 세션에는 넣지 않는다. 데몬이 다시 뜨면 세션 번호를 다시 쓰므로, 화면이 새로 붙기 전의
    // 입력(옛 프로그램이 켠 마우스 모드로 만든 보고 등)이 새로 뜬 셸에 글자로 들어갔다
    if (!this.outputs.has(id)) return;
    const frame = new Uint8Array(9 + bytes.length);
    frame[0] = 2;
    new DataView(frame.buffer).setBigUint64(1, BigInt(id));
    frame.set(bytes, 9);
    ws.send(frame);
  }

  resize(id: SessionId, cols: number, rows: number): Promise<void> {
    return this.req({ type: "resize", session: id, cols, rows });
  }

  setLabels(id: SessionId, labels: Record<string, string>): Promise<void> {
    return this.req({ type: "set_labels", session: id, labels });
  }

  setWatching(sessions: SessionId[]): Promise<void> {
    return this.req({ type: "set_watching", sessions });
  }

  kill(id: SessionId): Promise<void> {
    return this.req({ type: "kill", session: id });
  }

  remove(id: SessionId): Promise<void> {
    return this.req({ type: "remove", session: id });
  }

  listRepos(): Promise<RepoInfo[]> {
    return this.req({ type: "list_repos" }, (r) => r.repos);
  }

  addRepo(path: string): Promise<RepoInfo> {
    return this.req({ type: "add_repo", path }, (r) => r.repo);
  }

  addRepos(path: string): Promise<RepoInfo[]> {
    return this.req({ type: "add_repos", path }, (r) => r.repos);
  }

  removeRepo(repo: string): Promise<void> {
    return this.req({ type: "remove_repo", repo });
  }

  repoIcon(repo: string): Promise<RepoIcon | null> {
    return this.req({ type: "repo_icon", repo }, (r) => r.icon ?? null);
  }

  listGroups(): Promise<RepoGroup[]> {
    return this.req({ type: "list_groups" }, (r) => r.groups);
  }

  setGroups(groups: RepoGroup[]): Promise<RepoGroup[]> {
    return this.req({ type: "set_groups", groups }, (r) => r.groups);
  }

  listWorktrees(): Promise<WorktreeInfo[]> {
    return this.req({ type: "list_worktrees", repo: null }, (r) => r.worktrees);
  }

  createWorktree(repo: string, branch: string, opts?: { base?: string; name?: string; parent?: string }): Promise<WorktreeInfo> {
    return this.req(
      { type: "create_worktree", repo, branch, base: opts?.base ?? null, name: opts?.name ?? null, parent: opts?.parent ?? null },
      (r) => r.worktree,
    );
  }

  updateWorktree(path: string, change: { name?: string; pinned?: boolean; parent?: string | null; group?: string | null }): Promise<void> {
    const parent = change.parent === undefined ? null : (change.parent ?? "");
    const group = change.group === undefined ? {} : { group: change.group ?? "" };
    return this.req({ type: "update_worktree", path, name: change.name ?? null, pinned: change.pinned ?? null, parent, ...group });
  }

  setWorktreeGroups(repo: string, groups: WorktreeGroup[]): Promise<RepoInfo> {
    return this.req({ type: "set_worktree_groups", repo, groups }, (r) => r.repo);
  }

  removeWorktree(repo: string, path: string, opts: { force: boolean; deleteBranch: boolean; forceBranch?: boolean }): Promise<string> {
    return this.req(
      { type: "remove_worktree", repo, path, force: opts.force, delete_branch: opts.deleteBranch, force_branch: opts.forceBranch ?? false },
      (r) => r.text,
    );
  }

  ticket(op: TicketOp): Promise<TicketBoard | TicketDetail | null> {
    const body = { type: "ticket", op };
    if (op.op === "board") return this.req<TicketBoard>(body, (r) => r.board);
    if (op.op === "delete") return this.req<null>(body).then(() => null);
    return this.req<TicketDetail>(body, (r) => r.detail);
  }

  getLayout(workspace?: string): Promise<WorkspaceLayout[]> {
    return this.req({ type: "get_layout", workspace: workspace ?? null }, (r) => r.layouts);
  }

  layout(op: LayoutOp): Promise<LayoutResult> {
    return this.req({ type: "layout", op }, (r) => ({ layouts: r.layouts, created: r.created }));
  }

  layoutBatch(ops: LayoutOp[]): Promise<LayoutResult> {
    return this.req({ type: "layout_batch", ops }, (r) => ({ layouts: r.layouts, created: r.created }));
  }

  getTerminalColors(): Promise<TerminalColors | null> {
    return this.req({ type: "get_terminal_colors" }, (r) => r.colors ?? null);
  }

  setTerminalColors(colors: TerminalColors): Promise<void> {
    return this.req({ type: "set_terminal_colors", colors });
  }

  scanOrca(): Promise<OrcaScan> {
    return this.req({ type: "scan_orca" }, (r) => r.scan);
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
    return this.req({ type: "find_commands", names }, (r) => r.found);
  }

  /** 브라우저에는 폴더 고르기 창이 없다. 데스크톱의 경로를 글로 받는다 */
  async pickFolder(): Promise<string | null> {
    const p = window.prompt("데스크톱 컴퓨터의 폴더 경로를 적어 주세요 (예: ~/workspace/my-app)");
    return p?.trim() || null;
  }

  async reveal(): Promise<void> {
    // 원격에서는 데스크톱 Finder 를 열 수 없다
  }

  async openUrl(url: string): Promise<void> {
    window.open(url, "_blank", "noopener");
  }

  /** 데스크톱에 설치된 글꼴 (폰에는 Nerd Font 가 없어 프롬프트 기호가 깨진다) */
  async fontFaces(family: string): Promise<FontFaceInfo[]> {
    const r = await fetch(`${this.base}/api/fonts?token=${encodeURIComponent(this.token)}&family=${encodeURIComponent(family)}`, { headers: CLIENT });
    return r.ok ? ((await r.json()) as FontFaceInfo[]) : [];
  }

  /** 면 주소는 파일 내용을 따라 정해져 브라우저가 캐시해 둔다 (다음 시작에는 받지 않는다) */
  async fontSource(face: FontFaceInfo): Promise<string> {
    return `url(${this.base}/api/font/${encodeURIComponent(String(face.id))}?token=${encodeURIComponent(this.token)})`;
  }

  onEvent(cb: (e: DaemonEvent) => void): () => void {
    this.listeners.add(cb);
    void this.connect().catch(() => {});
    return () => this.listeners.delete(cb);
  }
}
