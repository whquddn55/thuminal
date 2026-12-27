// 한 창에 로컬과 원격 호스트 모델을 같이 둘 때: 같은 세션 번호·같은 워크트리 경로가 겹쳐도 섞이지 않는지,
// 고르기·⌘ 번호·방문 기록·알림 누르기가 호스트를 넘나드는지 본다. 화면 없이 AppModel 만 돌린다.

import type { DaemonEvent, HostApi, Permission, RemoteHost, SessionInfo, WorkspaceLayout, WorktreeInfo } from "@thuminal/term-core";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import type * as Store from "../src/store";

// ---- 브라우저 흉내 (store 는 window · document · localStorage 를 쓴다) ----

const storage = new Map<string, string>();
let sidebar: { host: string; ws: string }[] = [];
let focused = true;
const windowListeners = new Map<string, Set<() => void>>();
const documentListeners = new Map<string, Set<() => void>>();

function addListener(map: Map<string, Set<() => void>>, type: string, cb: () => void) {
  let set = map.get(type);
  if (!set) map.set(type, (set = new Set()));
  set.add(cb);
}

Object.assign(globalThis, {
  localStorage: {
    getItem: (k: string) => storage.get(k) ?? null,
    setItem: (k: string, v: string) => void storage.set(k, v),
    removeItem: (k: string) => void storage.delete(k),
  },
  window: Object.assign(globalThis, {
    matchMedia: () => ({ matches: false, addEventListener: () => undefined }),
    addEventListener: (type: string, cb: () => void) => addListener(windowListeners, type, cb),
    removeEventListener: (type: string, cb: () => void) => windowListeners.get(type)?.delete(cb),
  }),
  document: {
    documentElement: { classList: { toggle: () => undefined }, style: { setProperty: () => undefined } },
    visibilityState: "visible",
    hasFocus: () => focused,
    addEventListener: (type: string, cb: () => void) => addListener(documentListeners, type, cb),
    removeEventListener: (type: string, cb: () => void) => documentListeners.get(type)?.delete(cb),
    // 사이드바 워크트리 카드 (⌘1~9 가 DOM 차례를 읽는다)
    querySelectorAll: () =>
      sidebar.map((c) => ({ dataset: { dropWorkspace: c.ws }, closest: () => ({ dataset: { host: c.host } }) })),
  },
});

/** 창 포커스가 바뀐 것을 화면에 알린다 */
function setFocus(on: boolean) {
  focused = on;
  for (const cb of windowListeners.get(on ? "focus" : "blur") ?? []) cb();
  for (const cb of documentListeners.get("visibilitychange") ?? []) cb();
}

let S: typeof Store;
let N: typeof import("../src/notice-log");
beforeAll(async () => {
  S = await import("../src/store");
  N = await import("../src/notice-log");
});

/** 일하던 에이전트가 턴을 끝낸다 (알림은 일하던 것이 끝났을 때만 뜬다) */
function turnEnds(host: { emit(e: DaemonEvent): void }, id: number, agent: NonNullable<SessionInfo["agent"]>) {
  host.emit({ type: "session_updated", session: session(id, { agent: { ...agent, state: "working", turn_ended_at: null } }) });
  host.emit({ type: "session_updated", session: session(id, { agent }) });
}

/** 알림 기록 (localStorage 에 남은 것) */
function noticeEntries(): { host: string; session: number; tab?: string; read?: boolean }[] {
  return JSON.parse(storage.get("thuminal.noticeLog") ?? "[]");
}

// ---- 가짜 데몬 ----

const WT = "/Users/me/proj";

const session = (id: number, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id,
  title: `s${id}`,
  cwd: WT,
  command: [],
  cols: 80,
  rows: 24,
  pid: null,
  state: { state: "running" },
  created_at: 0,
  last_output_at: 0,
  attached: 0,
  labels: {},
  agent: null,
  restored_from: null,
  bell_at: 0,
  ...extra,
});

const layout = (ws: string, pane: number, sess: number, tab: number): WorkspaceLayout => ({
  workspace: ws,
  tabs: [{ id: tab, title: null, root: { type: "pane", pane: { id: pane, type: "terminal", session: sess } }, focused: pane, zoomed: null }],
  active_tab: tab,
});

const worktree = (path: string, repo = "r1"): WorktreeInfo => ({ repo, path, branch: "main", head: "abc", is_main: true, name: null, pinned: false });

interface Fake {
  api: HostApi;
  emit(e: DaemonEvent): void;
  ops: unknown[];
  /** 데몬에 알린 시청 세션들 (보낸 차례) */
  watching: number[][];
}

function fakeHost(hostId: string | undefined, data: { sessions: SessionInfo[]; worktrees: WorktreeInfo[]; layouts: WorkspaceLayout[] }): Fake {
  const listeners = new Set<(e: DaemonEvent) => void>();
  const ops: unknown[] = [];
  const watching: number[][] = [];
  const api = {
    hostId,
    isRemote: hostId !== undefined,
    daemon: async () => ({ engine: "ghostty", version: "0.3.0", protocol: [1, 25] }),
    onEvent: (cb: (e: DaemonEvent) => void) => (listeners.add(cb), () => listeners.delete(cb)),
    setWatching: async (sessions: number[]) => void watching.push([...sessions].sort((a, b) => a - b)),
    listSessions: async () => data.sessions,
    listRepos: async () => [{ id: "r1", name: "proj", path: WT }],
    listGroups: async () => [],
    listWorktrees: async () => data.worktrees,
    getLayout: async () => data.layouts,
    findCommands: async () => [],
    setTerminalColors: async () => undefined,
    git: { status: () => Promise.reject(new Error("없다")) },
    layout: async (op: unknown) => {
      ops.push(op);
      return { layouts: [], created: [] };
    },
  } as unknown as HostApi;
  return { api, emit: (e) => listeners.forEach((l) => l(e)), ops, watching };
}

const remoteHost = (id: string, state: RemoteHost["state"] = "connected"): RemoteHost => ({
  id,
  name: "집 맥",
  address: "100.64.0.2:6780",
  state,
  error: null,
  daemonVersion: "0.1.0",
  protocol: [1, 0],
  warning: null,
  retryInMs: null,
});

const flush = async () => {
  for (let i = 0; i < 10; i++) await new Promise((r) => setTimeout(r, 0));
};

const HOST = "a1b2c3d4";

/** 로컬과 원격 하나. 둘 다 세션 1 이 같은 경로 워크트리 WT 의 칸 1 에 들어 있다 */
async function setup(remoteState: RemoteHost["state"] = "connected") {
  const local = fakeHost(undefined, { sessions: [session(1)], worktrees: [worktree(WT)], layouts: [layout(WT, 1, 1, 1)] });
  const remote = fakeHost(HOST, {
    sessions: [session(1, { title: "원격 셸" })],
    worktrees: [worktree(WT), worktree("/Users/me/other")],
    layouts: [layout(WT, 1, 1, 1)],
  });
  const notify = vi.fn(async () => undefined);
  let click: ((n: number) => void) | null = null;
  let hostsCb: ((h: RemoteHost[]) => void) | null = null;
  Object.assign(local.api, {
    notify,
    onNotificationClick: (cb: (n: number) => void) => ((click = cb), () => undefined),
    hosts: {
      onChange: (cb: (h: RemoteHost[]) => void) => {
        hostsCb = cb;
        cb([remoteHost(HOST, remoteState)]);
        return () => undefined;
      },
      forHost: () => remote.api,
      reconnect: async () => undefined,
    },
  });
  const services = { host: local.api, engines: {}, renderer: () => null, scrollback: 100 } as unknown as Store.AppModel["services"];
  const root = new S.AppModel(services);
  await root.start({ gitStatus: false });
  await flush();
  const child = root.hostModel(HOST)!;
  return { root, child, local, remote, notify, click: (n: number) => click!(n), setHosts: (h: RemoteHost[]) => hostsCb!(h) };
}

/** 한 워크트리에 탭 셋(A=세션 1, B=2, C=3)을 둔 로컬 모델. active_tab 은 A */
async function setupTabs() {
  const layout3: WorkspaceLayout = {
    workspace: WT,
    tabs: [
      { id: 101, title: null, root: { type: "pane", pane: { id: 201, type: "terminal", session: 1 } }, focused: 201, zoomed: null },
      { id: 102, title: null, root: { type: "pane", pane: { id: 202, type: "terminal", session: 2 } }, focused: 202, zoomed: null },
      { id: 103, title: null, root: { type: "pane", pane: { id: 203, type: "terminal", session: 3 } }, focused: 203, zoomed: null },
    ],
    active_tab: 101,
  };
  const local = fakeHost(undefined, { sessions: [session(1), session(2), session(3)], worktrees: [worktree(WT)], layouts: [layout3] });
  const notify = vi.fn(async () => undefined);
  Object.assign(local.api, { notify });
  const services = { host: local.api, engines: {}, renderer: () => null, scrollback: 100 } as unknown as Store.AppModel["services"];
  const root = new S.AppModel(services);
  await root.start({ gitStatus: false });
  await flush();
  return { root, local, notify, layout3 };
}

beforeEach(() => {
  storage.clear();
  sidebar = [];
  focused = true;
  windowListeners.clear();
  documentListeners.clear();
  N.clearNotices();
});

describe("호스트 모델", () => {
  it("같은 세션 번호·워크트리 경로가 겹쳐도 호스트마다 따로 든다", async () => {
    const { root, child, remote } = await setup();
    expect(child).toBeDefined();
    expect(root.get().sessions[1].title).toBe("s1");
    expect(child.get().sessions[1].title).toBe("원격 셸");
    expect(child.get().worktrees).toHaveLength(2);
    expect(root.get().worktrees).toHaveLength(1);

    // 원격 이벤트는 원격 모델만 바꾼다
    remote.emit({ type: "session_updated", session: session(1, { title: "바뀐 원격" }) });
    expect(child.get().sessions[1].title).toBe("바뀐 원격");
    expect(root.get().sessions[1].title).toBe("s1");
  });

  it("고르기: 호스트와 그 모델의 active 가 함께 바뀌고, 읽은 때·최근 목록 키가 갈린다", async () => {
    const { root, child, local, remote } = await setup();
    const at = Date.now() + 10;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 1, agent);
    remote.emit({ type: "session_updated", session: session(1, { title: "원격 셸", agent }) });
    expect(root.get().activeHost).toBe("");
    child.select("/Users/me/other");
    expect(root.get().activeHost).toBe(HOST);
    expect(child.get().active).toBe("/Users/me/other");
    // 로컬은 고른 곳을 그대로 둔다
    expect(root.get().active).toBe(WT);
    expect(root.get().recent[0]).toBe(`${HOST}|/Users/me/other`);
    expect(Object.keys(root.get().seenSessions)).toContain("1");
    // 같은 경로라도 원격 WT 는 고른 것이 아니다
    expect(root.activeModel()).toBe(child);
    expect(root.currentPlace()).toBe(`${HOST}|/Users/me/other`);
    // 원격 WT 의 세션은 호스트를 붙인 키로 따로 남는다
    child.select(WT);
    expect(Object.keys(root.get().seenSessions)).toContain(`${HOST}|1`);
    expect(Object.keys(root.get().seenSessions)).toContain("1");
  });

  it("창 전체 상태는 root 가 들고 자식이 비춘다", async () => {
    const { root, child } = await setup();
    child.setDialog({ kind: "jump" });
    expect(root.get().dialog).toEqual({ kind: "jump" });
    expect(root.get().dialogHost).toBe(HOST);
    root.setPanel("files");
    expect(child.get().panel).toBe("files");
    expect(child.get().remoteHosts[0].id).toBe(HOST);
  });

  it("안 읽음: 같은 경로라도 호스트마다 따로 친다", async () => {
    const { root, child, remote } = await setup();
    // 로컬 WT 를 보고 있다. 원격 WT 에서 에이전트가 턴을 끝냈다
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: Date.now() + 10, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: Date.now() + 10 };
    turnEnds(remote, 1, agent);
    expect(child.unread(WT)).toBe(true);
    expect(root.unread(WT)).toBe(false);
  });

  it("안 읽음: A 를 보는 동안 B 알림이 오면 B 탭과 워크트리만 안 읽음이 된다", async () => {
    const { root, local, notify, layout3 } = await setupTabs();
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 2, agent);
    expect(notify).toHaveBeenCalledTimes(1);
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(false);
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(true);
    expect(root.unreadTab(WT, layout3.tabs[2])).toBe(false);
    expect(root.unread(WT)).toBe(true);
  });

  it("안 읽음: B 알림 뒤 워크트리를 골라 A 가 떠도 B 탭의 안 읽음이 남는다", async () => {
    const { root, local, layout3 } = await setupTabs();
    // 다른 워크스페이스를 보는 동안 B 에 알림이 왔다
    root.select("/Users/me/other");
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 2, agent);
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(true);
    // 워크트리를 고르면 active_tab 은 A 그대로이고, A 만 읽음이 된다
    root.select(WT);
    expect(root.get().active).toBe(WT);
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(false);
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(true);
    expect(root.unread(WT)).toBe(true);
    // B 탭을 고르면 그때 B 가 읽음이 된다
    local.emit({ type: "layout_changed", layout: { ...layout3, active_tab: 102 } });
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(false);
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(false);
    expect(root.unread(WT)).toBe(false);
  });

  it("안 읽음: 보던 탭의 이벤트는 탭을 옮겨도 안 읽음이 되지 않는다", async () => {
    const { root, local, layout3 } = await setupTabs();
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 1, agent);
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(false);
    expect(root.unread(WT)).toBe(false);
    local.emit({ type: "layout_changed", layout: { ...layout3, active_tab: 102 } });
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(false);
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(false);
    expect(root.unread(WT)).toBe(false);
  });

  it("안 읽음: 워크트리 알림을 읽음으로 누르면 모든 탭의 안 읽음이 사라진다", async () => {
    const { root, local, layout3 } = await setupTabs();
    root.select("/Users/me/other");
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "needs_attention" as const, updated_at: at, prompt: "물어봐", last_assistant_message: null, tool_name: "AskUserQuestion", model: null, turn_ended_at: null };
    local.emit({ type: "session_updated", session: session(2, { agent }) });
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(true);
    root.markRead(WT);
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(false);
    expect(root.unread(WT)).toBe(false);
  });

  it("seenSessions: 데몬이 다시 뜬 뒤 세션 번호가 다시 쓰이면 옛 읽음 기록을 새 세션에 쓰지 않는다", async () => {
    storage.set(
      "thuminal.seenSessions",
      JSON.stringify({
        "1": { at: 9_999_999_999_999, created: 100 },
        "2": { at: 9_999_999_999_999, created: 200 },
      }),
    );
    const done = (at: number) => ({ kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at });
    const layout2: WorkspaceLayout = {
      workspace: WT,
      tabs: [
        { id: 101, title: null, root: { type: "pane", pane: { id: 201, type: "terminal", session: 1 } }, focused: 201, zoomed: null },
        { id: 102, title: null, root: { type: "pane", pane: { id: 202, type: "terminal", session: 2 } }, focused: 202, zoomed: null },
      ],
      active_tab: 102,
    };
    const local = fakeHost(undefined, {
      sessions: [session(1, { created_at: 300, agent: done(500) }), session(2, { created_at: 400, restored_from: 1, agent: done(100) })],
      worktrees: [worktree(WT)],
      layouts: [layout2],
    });
    const services = { host: local.api, engines: {}, renderer: () => null, scrollback: 100 } as unknown as Store.AppModel["services"];
    const root = new S.AppModel(services);
    await root.start({ gitStatus: false });
    await flush();
    root.select("/Users/me/other");
    // old 세션 1 로 만든 새 세션 1 은 만든 때가 달라 옛 읽음 기록을 쓰지 않는다
    expect(root.unreadTab(WT, layout2.tabs[0])).toBe(true);
    // restored_from 이 1 인 세션 2 는 옛 세션 1 의 읽음 기록을 이어받는다
    expect(root.unreadTab(WT, layout2.tabs[1])).toBe(false);
  });

  it("⌘ 번호: 사이드바 차례로 원격 워크트리도 고른다", async () => {
    const { root, child } = await setup();
    sidebar = [
      { host: "", ws: WT },
      { host: HOST, ws: WT },
      { host: HOST, ws: "/Users/me/other" },
    ];
    root.selectWorktreeIndex(1);
    expect(root.get().activeHost).toBe(HOST);
    expect(child.get().active).toBe(WT);
    root.selectNearWorktree(1);
    expect(child.get().active).toBe("/Users/me/other");
    root.selectWorktreeIndex(0);
    expect(root.get().activeHost).toBe("");
  });

  it("방문 기록: 호스트를 넘어 뒤로·앞으로 간다", async () => {
    const { root, child } = await setup();
    child.select("/Users/me/other");
    root.select(WT);
    expect(root.get().activeHost).toBe("");
    root.goHistory(-1);
    expect(root.get().activeHost).toBe(HOST);
    expect(child.get().active).toBe("/Users/me/other");
    root.goHistory(1);
    expect(root.get().activeHost).toBe("");
  });

  it("알림: 원격 세션은 따로 번호를 실어 띄우고, 누르면 그 호스트 세션으로 간다", async () => {
    const { root, remote, notify, click, child } = await setup();
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: 5, prompt: "해 줘", last_assistant_message: "다 했다", tool_name: null, model: null, turn_ended_at: 5 };
    turnEnds(remote, 1, agent);
    expect(notify).toHaveBeenCalledTimes(1);
    const n = (notify.mock.calls[0] as unknown as [{ session: number; title: string }])[0];
    expect(n.session).not.toBe(1);
    expect(n.title).toContain("집 맥");
    click(n.session);
    expect(root.get().activeHost).toBe(HOST);
    expect(child.get().active).toBe(WT);
    // 로컬 세션 번호는 그대로 로컬로 간다
    child.select("/Users/me/other");
    click(1);
    expect(root.get().activeHost).toBe("");
  });

  it("아직 붙지 않은 원격은 붙으면 읽고, 지우면 모델을 없앤다", async () => {
    const { root, setHosts } = await setup("connecting");
    const child = root.hostModel(HOST)!;
    expect(child.get().worktrees).toHaveLength(0);
    setHosts([remoteHost(HOST, "connected")]);
    await flush();
    expect(child.get().worktrees).toHaveLength(2);
    child.select(WT);
    setHosts([]);
    expect(root.hostModel(HOST)).toBeUndefined();
    expect(root.get().activeHost).toBe("");
  });

  it("알림: 알림 단추와 탭 종이 같은 읽음 상태를 본다 (탭 이름 · 읽음 동기화)", async () => {
    const { root, local, layout3 } = await setupTabs();
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 2, agent);
    await flush();
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(true);
    expect(noticeEntries()).toHaveLength(1);
    expect(noticeEntries()[0]).toMatchObject({ session: 2, tab: "s2", read: false });
    // B 탭을 열면 탭 종과 알림 단추가 함께 읽음이 된다
    local.emit({ type: "layout_changed", layout: { ...layout3, active_tab: 102 } });
    await flush();
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(false);
    expect(noticeEntries().every((e) => e.read)).toBe(true);
  });

  it("알림: 창이 뒤에 있으면 활성 탭 알림도 안 읽음이고, 창이 앞에 오면 함께 읽음이 된다", async () => {
    const { root, local, notify, layout3 } = await setupTabs();
    setFocus(false);
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 1, agent);
    await flush();
    expect(notify).toHaveBeenCalledTimes(1);
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(true);
    expect(root.unread(WT)).toBe(true);
    expect(noticeEntries().filter((e) => !e.read)).toHaveLength(1);
    setFocus(true);
    await flush();
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(false);
    expect(root.unread(WT)).toBe(false);
    expect(noticeEntries().every((e) => e.read)).toBe(true);
  });

  it("알림: OSC 터미널 알림도 탭 종 · 알림 단추가 함께 안 읽음이고 탭을 열면 지워진다", async () => {
    const { root, local, notify, layout3 } = await setupTabs();
    local.emit({ type: "session_notification", session: 2, title: "빌드 끝", body: "됐어요" });
    await flush();
    expect(notify).toHaveBeenCalledTimes(1);
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(true);
    expect(root.unreadTabs().map((x) => x.session)).toEqual([2]);
    expect(root.unreadTabCount(WT)).toBe(1);
    expect(noticeEntries()).toHaveLength(1);
    expect(noticeEntries()[0]).toMatchObject({ session: 2, tab: "s2", read: false });
    local.emit({ type: "layout_changed", layout: { ...layout3, active_tab: 102 } });
    await flush();
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(false);
    expect(root.unread(WT)).toBe(false);
    expect(noticeEntries().every((e) => e.read)).toBe(true);
  });

  it("안 읽음 목록: 워크트리 통째가 아니라 알림이 온 탭마다 하나씩이다", async () => {
    const { root, local } = await setupTabs();
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 2, agent);
    local.emit({ type: "session_updated", session: session(3, { agent: { ...agent, updated_at: at + 1, turn_ended_at: at + 1 } }) });
    await flush();
    expect(root.unreadTabs().map((x) => ({ tab: x.tab.id, session: x.session }))).toEqual([
      { tab: 102, session: 2 },
      { tab: 103, session: 3 },
    ]);
    expect(root.unreadTabCount(WT)).toBe(2);
  });

  it("보는 중: 보고 있는 탭의 세션을 데몬에 알리고, 다른 탭·창 뒤로 가면 바꾼다", async () => {
    const { root, local, layout3 } = await setupTabs();
    await flush();
    expect(local.watching.at(-1)).toEqual([1]);
    const next = { ...layout3, active_tab: 102 };
    Object.assign(local.api, { layout: async () => ({ layouts: [next], created: [] }) });
    root.selectTab(102);
    await flush();
    expect(local.watching.at(-1)).toEqual([2]);
    setFocus(false);
    await flush();
    expect(local.watching.at(-1)).toEqual([]);
    setFocus(true);
    await flush();
    expect(local.watching.at(-1)).toEqual([2]);
  });

  it("알림: 창이 앞에 있으면 document.hasFocus 가 false 여도 보고 있는 탭은 알리지 않는다", async () => {
    const { root, local, notify, layout3 } = await setupTabs();
    // WebKitGTK 처럼 document.hasFocus() 가 실제 창 포커스와 어긋나도 window focus 이벤트로 따로 든 focus 상태를 본다
    focused = false;
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 1, agent);
    await flush();
    expect(notify).not.toHaveBeenCalled();
    expect(root.unreadTab(WT, layout3.tabs[0])).toBe(false);
    expect(noticeEntries()).toHaveLength(0);
  });

  it("알림: 턴이 끝난 뒤 새 턴이 시작되면 탭 종은 사라지고 알림 목록의 옛 알림도 읽음이 된다", async () => {
    const { root, local } = await setupTabs();
    const at = Date.now() + 1000;
    const done = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 2, done);
    await flush();
    expect(root.unreadTab(WT, { id: 102, title: null, root: { type: "pane", pane: { id: 202, type: "terminal", session: 2 } }, focused: 202, zoomed: null })).toBe(true);
    expect(noticeEntries().filter((e) => !e.read)).toHaveLength(1);
    // 새 프롬프트로 상태가 working 이 되면 turn_ended_at 이 비고, 그 세션은 더 안 읽음이 아니다
    const working = { ...done, state: "working" as const, updated_at: at + 1000, turn_ended_at: null };
    local.emit({ type: "session_updated", session: session(2, { agent: working }) });
    await flush();
    expect(root.unreadTabs()).toEqual([]);
    expect(noticeEntries().every((e) => e.read)).toBe(true);
  });

  it("안 읽음: 창이 뒤에 있어도 탭을 직접 고르면 그 탭은 읽음이 된다", async () => {
    const { root, local, layout3 } = await setupTabs();
    Object.assign(local.api, { layout: async () => ({ layouts: [layout3], created: [] }) });
    setFocus(false);
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 2, agent);
    await flush();
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(true);
    root.selectTab(102);
    await flush();
    expect(root.unreadTab(WT, layout3.tabs[1])).toBe(false);
  });

  it("안 읽음: 플로팅 패널을 열면 플로팅의 모든 안 읽은 탭이 읽음이 된다", async () => {
    const floating: WorkspaceLayout = {
      workspace: "floating",
      tabs: [
        { id: 201, title: null, root: { type: "pane", pane: { id: 301, type: "terminal", session: 11 } }, focused: 301, zoomed: null },
        { id: 202, title: null, root: { type: "pane", pane: { id: 302, type: "terminal", session: 12 } }, focused: 302, zoomed: null },
      ],
      active_tab: 201,
    };
    const local = fakeHost(undefined, {
      sessions: [session(1), session(11), session(12)],
      worktrees: [worktree(WT)],
      layouts: [layout(WT, 1, 1, 1), floating],
    });
    Object.assign(local.api, { notify: vi.fn(async () => undefined) });
    const services = { host: local.api, engines: {}, renderer: () => null, scrollback: 100 } as unknown as Store.AppModel["services"];
    const root = new S.AppModel(services);
    await root.start({ gitStatus: false });
    await flush();
    const at = Date.now() + 1000;
    const agent = { kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at };
    turnEnds(local, 11, agent);
    turnEnds(local, 12, agent);
    await flush();
    expect(root.unread("floating")).toBe(true);
    await root.toggleFloating();
    await flush();
    expect(root.unread("floating")).toBe(false);
  });

  it("알림: 읽지 않은 탭의 알림은 하나만 남고, 모두 읽기로 탭 · 기록을 함께 지운다", async () => {
    const { root, local } = await setupTabs();
    const first = Date.now() + 1000;
    const done = (at: number) => ({ kind: "claude", session_id: null, transcript: null, state: "idle" as const, updated_at: at, prompt: null, last_assistant_message: "끝", tool_name: null, model: null, turn_ended_at: at });
    turnEnds(local, 2, done(first));
    await flush();
    turnEnds(local, 2, done(first + 1000));
    await flush();
    expect(noticeEntries().filter((e) => !e.read)).toHaveLength(1);
    expect(noticeEntries()[0]).toMatchObject({ session: 2, tab: "s2" });
    root.markAllRead();
    await flush();
    expect(root.unreadTabs()).toEqual([]);
    expect(noticeEntries().every((e) => e.read)).toBe(true);
  });

  it("단축키가 다룰 모델: 메인 면 호스트, 플로팅에 키보드가 있으면 로컬", async () => {
    const { root, child } = await setup();
    child.select(WT);
    expect(root.focusedModel()).toBe(child);
    await root.toggleFloating();
    expect(root.focusedModel()).toBe(root);
    expect(child.currentWorkspace()).toBe(WT);
  });
});

describe("처음 설정", () => {
  /** 원격 접속과 클립보드 공유를 켤지 정한 적이 없는 새 설치본. `turnOnDefaults` 는 배포한 앱만 준다 */
  async function fresh({ remote = {}, on = null as boolean | null, turnOnDefaults = true, seen = false } = {}) {
    storage.clear();
    if (seen) storage.set("thuminal.setup-seen", "1");
    const st = { enabled: false, decided: false, ...remote };
    const clip = { available: true, on, days: 30, devices: [] };
    const shown: unknown[] = []; // 켜는 순간에 떠 있던 창
    const local = fakeHost(undefined, { sessions: [], worktrees: [], layouts: [] });
    Object.assign(local.api, {
      daemon: async () => ({ engine: "ghostty", version: "0.4.1", protocol: [1, 33] }),
      remote: { status: async () => ({ ...st }), set: async (c: object) => (shown.push(root.get().dialog), { ...Object.assign(st, c, { decided: true }) }), screen: async () => ({ watchers: [] }) },
      clipboard: { status: async () => ({ ...clip }), set: async (c: object) => ({ ...Object.assign(clip, c) }) },
      hosts: { onChange: () => () => undefined, found: async () => ({ hosts: [], error: null }) },
    });
    const root: Store.AppModel = new S.AppModel({ host: local.api, engines: {}, renderer: () => null, scrollback: 100, turnOnDefaults } as unknown as Store.AppModel["services"]);
    await root.start({ gitStatus: false });
    await flush();
    return { root, st, clip, shown };
  }

  it("내 기기끼리 쓰는 기능을 켜고, 무엇이 켜졌는지 한 번 보인다", async () => {
    const { root, st, clip, shown } = await fresh();
    expect([st.enabled, clip.on]).toEqual([true, true]);
    expect(shown).toEqual([null]); // 창은 다 켠 뒤에 뜬다 (먼저 뜨면 꺼졌다고 보인다)
    expect(root.get().clipboard?.on).toBe(true);
    expect(root.get().dialog).toEqual({ kind: "setup" });
    root.closeSetup();
    expect(root.get().dialog).toBeNull();
    expect(storage.get("thuminal.setup-seen")).toBe("1");
    expect((await fresh({ seen: true })).root.get().dialog).toBeNull();
  });

  it("직접 끈 것은 다시 켜지 않는다", async () => {
    const off = await fresh({ remote: { decided: true } });
    // 원격 접속을 껐으면 나눌 길이 없어 클립보드도 그대로 둔다
    expect([off.st.enabled, off.clip.on]).toEqual([false, null]);
    const clip = await fresh({ on: false });
    expect([clip.st.enabled, clip.clip.on]).toEqual([true, false]);
  });

  it("자동 실행과 가상 화면은 한 번만 켜고, 끈 것은 다시 켜지 않는다", async () => {
    const start = async (o: { headless?: boolean; minor?: number; keep?: boolean; auto?: boolean | null } = {}) => {
      if (!o.keep) storage.clear();
      const now = { auto: o.auto === undefined ? false : o.auto, screen: "off", asked: 0 };
      const local = fakeHost(undefined, { sessions: [], worktrees: [], layouts: [] });
      Object.assign(local.api, {
        daemon: async () => ({ engine: "ghostty", version: "0.4.6", protocol: [1, o.minor ?? 35] }),
        autostart: { get: async () => now.auto, set: async (on: boolean) => (now.auto = on) },
        remote: {
          status: async () => ({ enabled: false, decided: true }),
          screen: async () => ({ watchers: [] }),
          virtualScreen: async () => (now.asked++, { state: now.screen, headless: o.headless ?? true }),
          setVirtualScreen: async (on: boolean) => ({ state: (now.screen = on ? "on" : "off"), headless: true }),
        },
        clipboard: { status: async () => ({ available: true, on: false, days: 30, devices: [] }) },
      });
      const root: Store.AppModel = new S.AppModel({ host: local.api, engines: {}, renderer: () => null, scrollback: 100, turnOnDefaults: true } as unknown as Store.AppModel["services"]);
      await root.start({ gitStatus: false });
      await flush();
      return now;
    };
    expect(await start()).toMatchObject({ auto: true, screen: "on" });
    // 켠 적이 있는데 꺼져 있으면 사용자가 끈 것이다
    expect(await start({ keep: true })).toMatchObject({ auto: false, screen: "off" });
    expect(await start({ headless: false }), "모니터가 있다").toMatchObject({ auto: true, screen: "off" });
    expect(await start({ keep: true }), "모니터를 뺐다").toMatchObject({ screen: "on" });
    expect(await start({ minor: 34 }), "옛 데몬에는 묻지 않는다").toMatchObject({ auto: true, asked: 0 });
    expect(await start({ auto: null }), "설치본이 아니다").toMatchObject({ auto: null });
  });

  it("개발 앱은 켜지 않는다", async () => {
    const { st, clip } = await fresh({ turnOnDefaults: false });
    expect([st.enabled, clip.on]).toEqual([false, null]);
  });
});

describe("다른 컴퓨터 업데이트", () => {
  it("옛 버전인 컴퓨터만 고르고, 부탁한 뒤 진행과 결과를 보인다", async () => {
    const { root, child, remote } = await setup();
    let started = 0;
    Object.assign(remote.api, {
      daemon: async () => ({ engine: "ghostty", version: "0.4.0", protocol: [1, 33] }),
      appUpdate: { status: async () => ({ app: "0.4.1", phase: "idle" }), start: async () => (started++, { app: "0.4.1", phase: "waiting" }) },
    });
    remote.emit({ type: "daemon_reconnected" });
    await flush();
    const can = () => S.canUpdateHost(root.get(), root.get().remoteHosts[0]);
    root.set({ appVersion: "0.4.1" });
    expect(can(), "같은 버전").toBe(false);
    root.set({ appVersion: "0.4.10" });
    expect(can()).toBe(true);

    root.confirmHostUpdates([HOST]);
    const asked = root.get().dialog as { title: string; run: () => void };
    expect(asked.title).toBe("집 맥 컴퓨터를 업데이트할까요?");
    asked.run();
    await flush();
    expect(started).toBe(1);
    expect(can(), "하는 중에는 또 누르지 못한다").toBe(false);
    remote.emit({ type: "app_update_changed", update: { app: "0.4.1", phase: "downloading", version: "0.4.10", percent: 40 } });
    expect(child.get().appUpdates[HOST].percent).toBe(40);
    expect(root.get().updating, "이 컴퓨터의 진행이 아니다").toBeNull();
    remote.emit({ type: "app_update_changed", update: { app: "0.4.10", phase: "latest" } });
    expect(root.get().toasts.at(-1)?.text).toBe("집 맥: 0.4.10 버전으로 업데이트했어요.");
    expect(can()).toBe(false);
  });

  it("다른 컴퓨터가 이 앱의 업데이트를 부탁하면 진행을 띄우고, 실패하면 걷는다", async () => {
    const { root, local } = await setup();
    local.emit({ type: "app_update_changed", update: { app: "0.4.0", phase: "downloading", version: "0.4.1", percent: 7 } });
    expect(root.get().updating).toEqual({ version: "0.4.1", asked: true, progress: { phase: "download", downloaded: 7, total: 100 } });
    local.emit({ type: "app_update_changed", update: { app: "0.4.0", phase: "failed", error: "내려받지 못했어요" } });
    expect(root.get().updating).toBeNull();
  });
});

describe("placeKey", () => {
  it("로컬은 그대로, 원격은 호스트를 붙이고 되돌린다", () => {
    expect(S.placeKey("", "/a/b")).toBe("/a/b");
    expect(S.parsePlace("/a/b")).toEqual({ host: "", ws: "/a/b" });
    expect(S.parsePlace(S.placeKey(HOST, "/a|b"))).toEqual({ host: HOST, ws: "/a|b" });
    expect(S.parsePlace("floating")).toEqual({ host: "", ws: "floating" });
  });
});
