// 폰 화면: 원격 접속(웹·안드로이드 앱)에서 화면이 좁을 때 띄운다.
//
// 데스크톱 화면과 같은 AppModel 을 쓰고 그리기만 폰에 맞춘다. 이 화면들을 오간다 (뒤로 가기는 브라우저 기록과 같이 간다):
// - 처음: 에이전트를 봐야 할 차례(응답 대기 · 작업 중 · 끝남)로 묶은 목록 + 프로젝트별 워크트리. 새 작업(워크트리) 만들기
// - 워크트리: 그 워크트리의 변경과 터미널 목록, 새 터미널·에이전트 띄우기
// - 터미널: 대화 보기, 또는 터미널 하나 + 키 줄(Esc, Tab, Ctrl, 방향키 …) + 입력 줄(한 줄을 다 쓰고 보낸다. 한글·자동 완성이 편하다)
//   제목을 누르면 다른 에이전트로 바로 옮기고, 다른 에이전트가 응답을 기다리면 머리 밑 띠로 알린다
// - 변경 · 문서: 바뀐 파일 목록, diff · 파일 하나. 대화에서 누른 파일도 데스크톱에 칸을 만들지 않고 여기서 본다
// 터미널을 누르면 폰 키보드로 바로 친다. 세션 크기는 마지막으로 입력한 화면을 따른다 (폰에서 치면 폰 크기, 데스크톱에서 치면 데스크톱 크기).

import {
  ArrowDownIcon,
  ArrowLeftIcon,
  ArrowRightIcon,
  ArrowUpIcon,
  CaretDownIcon,
  CaretRightIcon,
  ChatTextIcon,
  ClipboardTextIcon,
  DotsThreeVerticalIcon,
  GitDiffIcon,
  GitForkIcon,
  GlobeIcon,
  KeyboardIcon,
  PaperPlaneRightIcon,
  PlusIcon,
  TerminalWindowIcon,
  UsersThreeIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";

import { baseName, type FileChange, isWorktreeWorkspace, type LineCount, type Renderer, type SessionId, type SessionInfo, type WorkspaceId, type WorktreeInfo } from "@thuminal/term-core";

import { AgentIcon } from "./agent-icons";
import { appBridge } from "./app-bridge";
import { insideWorktree, plainLine, sameName } from "./agent-title";
import { FramePane } from "./BrowserPane";
import { AGENTS } from "./agents";
import { setAgentView, useAgentView } from "./chat/chat-state";
import { ChatView } from "./chat/ChatView";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "./components/ui/dropdown-menu";
import { groupKey, normalizeGroups } from "./groups";
import { paneOfSession, panesOf } from "./layout";
import { Dialogs } from "./overlays";
import { RepoMark } from "./repo-icon";
import { descendantsOf, lineageCounts, lineageKey, loadCollapsed, toggleCollapsed, worktreeForest } from "./lineage";
import { arrangeWorktrees, groupColorVar } from "./worktree-groups";
import { ConnectionBand, type RemoteConnection } from "./connection-band";
import { cn } from "./lib/utils";
import type { Services } from "./services";
import { agentStatus, type Status, StatusIndicator, statusOf } from "./Sidebar";
import { AppModel, type AppState, FLOATING_WORKSPACE, ModelContext, OTHER_WORKSPACE, TEAM_LEADER_LABEL, TEAM_NAME_LABEL, teammatesOf, useApp, useModel, worktreeTitle } from "./store";
import { SizeTakenOverlay, useSizeTaken } from "./size-overlay";
import { createRenderer, NoRenderer } from "./Workspace";
import { AGENT_GROUPS, agentGroup, agentNote, agentTask, agoText } from "./phone-list";
import { LETTER, LineCountBadge, TONE } from "./RightPanel";
import { type DocActions, type DocSpec, DocView } from "./viewers";
import { Header } from "./mobile-parts";
import { FONT_KEY, MOBILE_FONT_SIZE, SettingsScreen, type SettingsPage } from "./MobileSettings";
import "./styles.css";

/** 앱 첫 화면에 넘길 테마 색 (CSS 변수 이름 → 값) */
const THEME_VARS = ["background", "foreground", "card", "border", "muted-foreground", "primary", "primary-foreground", "agent-working", "agent-attention", "agent-done", "agent-failed"];

/** 지금 테마 색을 앱에 알리고, 테마가 바뀌면(`<html>` style 이 바뀐다) 다시 알린다 */
function useShareTheme() {
  useEffect(() => {
    const bridge = appBridge();
    let last = "";
    const send = () => {
      const cs = getComputedStyle(document.documentElement);
      // 브라우저 · 홈 화면 앱의 상태 표시줄도 화면 바탕과 같은 색으로 잇는다
      document.querySelector('meta[name="theme-color"]')?.setAttribute("content", cs.getPropertyValue("--background").trim());
      if (!bridge?.setTheme) return;
      const json = JSON.stringify(Object.fromEntries(THEME_VARS.map((v) => [v, cs.getPropertyValue(`--${v}`).trim()])));
      if (json !== last) bridge.setTheme?.((last = json));
    };
    send();
    const mo = new MutationObserver(send);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["style", "class"] });
    return () => mo.disconnect();
  }, []);
}

/**
 * 화면 키보드가 떠 있는 동안 실제로 보이는 자리. iOS 는 키보드가 떠도 화면 높이가 그대로라 입력 줄이 키보드 밑에 깔린다.
 * 안드로이드는 화면 높이가 스스로 줄어 null 이다
 */
function useKeyboardFrame(): { top: number; height: number } | null {
  const [frame, setFrame] = useState<{ top: number; height: number } | null>(null);
  useEffect(() => {
    const v = window.visualViewport;
    if (!v) return;
    const read = () => {
      const up = v.scale <= 1.01 && window.innerHeight - v.height > 80;
      const next = up ? { top: Math.round(v.offsetTop), height: Math.round(v.height) } : null;
      setFrame((cur) => (cur?.top === next?.top && cur?.height === next?.height ? cur : next));
    };
    read();
    v.addEventListener("resize", read);
    v.addEventListener("scroll", read);
    return () => {
      v.removeEventListener("resize", read);
      v.removeEventListener("scroll", read);
    };
  }, []);
  return frame;
}

type Screen =
  | { kind: "home" }
  | { kind: "ws"; ws: WorkspaceId }
  | { kind: "term"; ws: WorkspaceId; session: SessionId }
  | { kind: "web"; ws: WorkspaceId; pane: number }
  | { kind: "changes"; ws: WorkspaceId }
  | { kind: "doc"; ws: WorkspaceId; doc: DocSpec }
  | { kind: "settings"; page?: SettingsPage };

/** 에이전트 줄 차례: 응답을 기다리는 것부터, 같은 상태면 최근에 바뀐 것부터 */
const RANK: Status[] = ["attention", "error", "working", "background", "done", "interrupted", "ready"];

export function MobileApp({
  services,
  conn,
  onForget,
  openSession,
}: {
  services: Services;
  conn: RemoteConnection;
  /** 이 브라우저에 남긴 토큰을 지운다 */
  onForget: () => void;
  /** 처음 열 세션 (안드로이드 앱 알림 · 컴퓨터 목록에서 골랐다) */
  openSession?: SessionId;
}) {
  const model = useMemo(() => new AppModel(services), [services]);
  useEffect(() => {
    void model.start({ gitStatus: false });
    return () => model.stop();
  }, [model]);
  return (
    <ModelContext.Provider value={model}>
      <Phone conn={conn} onForget={onForget} openSession={openSession} />
      <Dialogs />
    </ModelContext.Provider>
  );
}

/** 화면 이동. 브라우저 기록에 같이 쌓아 안드로이드 뒤로 가기가 앞 화면으로 간다 */
function useNav(): [Screen, (s: Screen) => void, () => void, (s: Screen) => void] {
  const [screen, setScreen] = useState<Screen>(() => (history.state?.thm as Screen | undefined) ?? { kind: "home" });
  useEffect(() => {
    if (!history.state?.thm) history.replaceState({ thm: { kind: "home" } }, "");
    const onPop = (e: PopStateEvent) => setScreen((e.state?.thm as Screen | undefined) ?? { kind: "home" });
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);
  const go = (s: Screen) => {
    history.pushState({ thm: s }, "");
    setScreen(s);
  };
  const back = () => history.back();
  /** 지금 화면 자리에서 바꾼다. 에이전트끼리 옮겨 다녀도 뒤로 가기 한 번이면 목록이다 */
  const swap = (s: Screen) => {
    history.replaceState({ thm: s }, "");
    setScreen(s);
  };
  return [screen, go, back, swap];
}

/** 폰 화면 공통 메뉴. 터미널 메뉴는 앞에 자기 항목(before)을 둔다 */
function AppMenu({
  go,
  onForget,
  label,
  before,
}: {
  go: (s: Screen) => void;
  onForget: () => void;
  label: string;
  before?: React.ReactNode;
}) {
  const inApp = appBridge() !== null;
  return (
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <button className="flex size-9 shrink-0 items-center justify-center rounded-md text-muted-foreground active:bg-accent" aria-label={label}>
          <DotsThreeVerticalIcon weight="bold" className="size-5" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-44">
        {before}
        {before && <DropdownMenuSeparator />}
        <DropdownMenuItem onSelect={() => go({ kind: "settings" })}>설정</DropdownMenuItem>
        {inApp && <DropdownMenuItem onSelect={() => go({ kind: "settings", page: "about" })}>업데이트 확인</DropdownMenuItem>}
        <DropdownMenuItem onSelect={() => location.reload()}>새로 고침</DropdownMenuItem>
        {inApp && <DropdownMenuItem onSelect={() => appBridge()?.changeServer()}>컴퓨터 목록</DropdownMenuItem>}
        <DropdownMenuSeparator />
        <DropdownMenuItem
          className="text-destructive"
          onSelect={() =>
            confirm(
              inApp
                ? "이 컴퓨터를 목록에서 지울까요? 다시 쓰려면 그 컴퓨터 설정 → 원격 접속의 접속 주소로 다시 넣어야 해요."
                : "이 브라우저의 접속 정보를 지울까요? 다시 쓰려면 데스크톱 설정 → 원격 접속의 접속 주소로 다시 열어야 해요.",
            ) && onForget()
          }
        >
          {inApp ? "목록에서 지우기" : "접속 정보 지우기"}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function Phone({ conn, onForget, openSession }: { conn: RemoteConnection; onForget: () => void; openSession?: SessionId }) {
  const [screen, go, back, swap] = useNav();
  useShareTheme();
  // 안드로이드 앱이 고른 세션: 시작할 때 주소로 받거나, 이미 열려 있으면 window.thuminalOpen 으로 받는다. 배치를 읽으면 그 터미널로 간다
  const [want, setWant] = useState<SessionId | null>(openSession ?? null);
  useEffect(() => {
    const w = window as unknown as { thuminalOpen?: (id: SessionId) => void };
    w.thuminalOpen = setWant;
    return () => void delete w.thuminalOpen;
  }, []);
  const wantWs = useApp((s) => (want === null ? null : (paneOfSession(Object.values(s.layouts), want)?.layout.workspace ?? null)));
  useEffect(() => {
    if (want === null || wantWs === null) return;
    if (screen.kind !== "term" || screen.session !== want) go({ kind: "term", ws: wantWs, session: want });
    setWant(null);
  }, [want, wantWs]); // eslint-disable-line react-hooks/exhaustive-deps
  const toast = useApp((s) => s.toasts.filter((t) => t.kind === "error").at(-1) ?? s.toasts.at(-1) ?? null);
  const model = useModel();
  // 문서와 새 워크트리는 폰 화면으로 연다 (늘 지금 화면을 본다)
  const latest = useRef({ screen, go });
  latest.current = { screen, go };
  useEffect(() => {
    model.phone = {
      openDoc: (ws, doc) => latest.current.go({ kind: "doc", ws, doc: doc as unknown as DocSpec }),
      worktreeReady: (ws) => {
        // 만드는 사이 다른 대화를 열었으면 끌고 가지 않는다
        const session = terminalsOf(model.get().layouts[ws])[0];
        const { screen, go } = latest.current;
        if (screen.kind === "home" || screen.kind === "ws") go(session === undefined ? { kind: "ws", ws } : { kind: "term", ws, session });
        else model.notice(`워크트리를 만들었어요: ${wsTitle(ws, model.get().worktrees)}`);
      },
    };
    return () => void (model.phone = null);
  }, [model]);
  useEffect(() => {
    if (toast?.kind !== "notice") return;
    const t = window.setTimeout(() => model.dismissToast(toast.id), 5000);
    return () => window.clearTimeout(t);
  }, [model, toast]);
  // 지금 화면의 터미널이 사라지면 앞 화면으로. 다시 연결하는 동안은 세션만 비고 배치에는 남아 있다
  const gone = useApp(
    (s) =>
      screen.kind === "term" &&
      !s.sessions[screen.session] &&
      (Object.keys(s.sessions).length > 0 || (Object.keys(s.layouts).length > 0 && !paneOfSession(Object.values(s.layouts), screen.session))),
  );
  useEffect(() => {
    if (gone) back();
  }, [gone]); // eslint-disable-line react-hooks/exhaustive-deps

  const menu = <AppMenu go={go} onForget={onForget} label="메뉴" />;
  const frame = useKeyboardFrame();

  return (
    <div
      className="fixed inset-0 flex flex-col bg-background text-foreground select-none"
      style={{
        paddingTop: "env(safe-area-inset-top)",
        // 가로로 눕히면 카메라 구멍이 옆에 온다
        paddingLeft: "env(safe-area-inset-left)",
        paddingRight: "env(safe-area-inset-right)",
        // 키보드가 뜨면 홈 막대 자리는 키보드 밑이라 비우지 않는다
        ...(frame && ({ top: frame.top, height: frame.height, bottom: "auto", "--thm-safe-bottom": "0px" } as React.CSSProperties)),
      }}
    >
      <ConnectionBand conn={conn} />
      {toast && (
        <button
          role={toast.kind === "error" ? "alert" : "status"}
          className={cn("flex min-h-10 shrink-0 items-center gap-2 px-3 py-1.5 text-left text-[12px]", toast.kind === "error" ? "bg-destructive/15" : "bg-muted")}
          onClick={() => model.clearError()}
        >
          <span className="min-w-0 flex-1">{toast.text}</span>
          <XIcon className="size-4 shrink-0" aria-label="닫기" />
        </button>
      )}
      {screen.kind === "home" && <Home go={go} menu={menu} />}
      {screen.kind === "ws" && <WorkspaceScreen ws={screen.ws} go={go} back={back} menu={menu} />}
      {screen.kind === "term" && <TerminalScreen key={screen.session} ws={screen.ws} session={screen.session} go={go} swap={swap} back={back} onForget={onForget} />}
      {screen.kind === "web" && <WebScreen key={screen.pane} ws={screen.ws} pane={screen.pane} back={back} menu={menu} />}
      {screen.kind === "changes" && <ChangesScreen ws={screen.ws} go={go} back={back} menu={menu} />}
      {screen.kind === "doc" && <DocScreen key={`${screen.ws}:${screen.doc.kind}:${screen.doc.file}`} ws={screen.ws} doc={screen.doc} go={go} swap={swap} back={back} menu={menu} />}
      {screen.kind === "settings" && <SettingsScreen page={screen.page} go={(page) => go({ kind: "settings", page })} back={back} />}
    </div>
  );
}

/** 워크스페이스의 터미널 세션들 (탭 차례, 팀원 빼고) */
function terminalsOf(layout: { tabs: { root: Parameters<typeof panesOf>[0] }[] } | undefined): SessionId[] {
  return (layout?.tabs ?? []).flatMap((t) => panesOf(t.root).flatMap((p) => (p.type === "terminal" ? [p.session] : [])));
}

/** 워크스페이스의 브라우저 칸 (칸 번호 · 주소) */
function browsersOf(layout: { tabs: { root: Parameters<typeof panesOf>[0] }[] } | undefined): { id: number; url: string }[] {
  return (layout?.tabs ?? []).flatMap((t) => panesOf(t.root).flatMap((p) => (p.type === "doc" && p.doc.kind === "browser" ? [{ id: p.id, url: p.doc.url ?? "about:blank" }] : [])));
}

/** 브라우저 칸 하나를 폰 화면 가득 (데몬 대리 주소를 iframe 으로, BrowserPane `FramePane`) */
function WebScreen({ ws, pane, back, menu }: { ws: WorkspaceId; pane: number; back: () => void; menu: React.ReactNode }) {
  const worktrees = useApp((s) => s.worktrees);
  const url = useApp((s) => browsersOf(s.layouts[ws]).find((w) => w.id === pane)?.url);
  return (
    <>
      <Header title="브라우저" sub={wsTitle(ws, worktrees)} back={back} right={menu} />
      <div className="relative min-h-0 flex-1">
        {url ? <FramePane paneId={pane} url={url} focused /> : <p className="p-6 text-center text-[13px] text-muted-foreground">칸이 닫혔어요</p>}
      </div>
    </>
  );
}

function wsTitle(ws: WorkspaceId, worktrees: WorktreeInfo[]): string {
  if (ws === FLOATING_WORKSPACE) return "플로팅 터미널";
  if (ws === OTHER_WORKSPACE) return "기타";
  const w = worktrees.find((x) => x.path === ws);
  return w ? worktreeTitle(w) : baseName(ws);
}

function sessionLabel(s: SessionInfo | undefined): string {
  if (!s) return "";
  return s.title || s.command?.join(" ") || `세션 ${s.id}`;
}

/** 세션이 든 곳: 프로젝트 이름 · 워크트리 이름 (플로팅 · 워크트리 밖은 워크트리 자리에 그 이름만) */
function placeBadges(ws: WorkspaceId, worktrees: WorktreeInfo[], repos: { id: string; name: string }[]): { project?: string; worktree: string } {
  if (ws === FLOATING_WORKSPACE) return { worktree: "플로팅 터미널" };
  if (ws === OTHER_WORKSPACE) return { worktree: "워크트리 밖" };
  const w = worktrees.find((x) => x.path === ws);
  return {
    project: w ? repos.find((r) => r.id === w.repo)?.name : undefined,
    worktree: w ? worktreeTitle(w) : baseName(ws),
  };
}

/** 세션이 든 곳 한 줄 (`shop-api · main`) */
function placeText(ws: WorkspaceId, worktrees: WorktreeInfo[], repos: { id: string; name: string }[]): string {
  const p = placeBadges(ws, worktrees, repos);
  return p.project ? `${p.project} · ${p.worktree}` : p.worktree;
}

interface AgentEntry {
  s: SessionInfo;
  mates: SessionInfo[];
  status: Status;
  ws: WorkspaceId;
}

/** 에이전트가 든 터미널: 급한 것부터, 같은 상태면 최근에 바뀐 것부터 (팀원은 리더 줄에 모은다) */
function useAgents(): AgentEntry[] {
  const model = useModel();
  const sessions = useApp((s) => s.sessions);
  const layouts = useApp((s) => s.layouts);
  return useMemo(
    () =>
      Object.values(sessions)
        .filter((s) => s.agent && !s.labels[TEAM_LEADER_LABEL])
        .flatMap((s) => {
          const mates = teammatesOf(sessions, s.id);
          const ws = model.workspaceOf(s.id);
          return ws === null ? [] : [{ s, mates, status: mates.length ? statusOf([s, ...mates]) : agentStatus(s.agent!), ws }];
        })
        .sort((a, b) => RANK.indexOf(a.status) - RANK.indexOf(b.status) || (b.s.agent?.updated_at ?? 0) - (a.s.agent?.updated_at ?? 0)),
    [model, sessions, layouts],
  );
}

/** 지난 때 글("3분 전")을 30초마다 새로 그린다 */
function useNow(): number {
  const [now, tick] = useReducer(() => Date.now(), 0, () => Date.now());
  useEffect(() => {
    const t = window.setInterval(tick, 30_000);
    return () => window.clearInterval(t);
  }, []);
  return now;
}

/** 에이전트 한 줄: 하던 일, 있는 곳, 기다리는 것이나 마지막 답 */
function AgentRow({ entry, now, onClick }: { entry: AgentEntry; now: number; onClick: () => void }) {
  const { s, mates, status, ws } = entry;
  const place = useApp((st) => placeText(ws, st.worktrees, st.repos));
  const busy = mates.find((m) => m.agent && (m.agent.state === "working" || m.agent.state === "needs_attention"));
  const task = agentTask(s);
  const note = busy && status !== "attention" ? `팀원 ${busy.labels[TEAM_NAME_LABEL] || sessionLabel(busy)} 작업 중` : agentNote(s, status);
  return (
    <Row className="items-start" onClick={onClick}>
      <StatusIndicator status={status} className="mt-1" />
      <div className="min-w-0 flex-1">
        <div className="flex items-baseline gap-2">
          <span className="min-w-0 flex-1 truncate text-[15px] font-medium">{task || place}</span>
          <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">{agoText(s.agent?.updated_at, now)}</span>
        </div>
        <div className="flex min-w-0 items-center gap-1.5 text-[12px] text-muted-foreground">
          {s.agent && s.agent.kind !== "claude" && <AgentIcon kind={s.agent.kind} className="size-3.5" />}
          <span className="truncate">{task ? place : "아직 시킨 일이 없어요"}</span>
        </div>
        {note && (
          <div
            className={cn(
              "mt-0.5 line-clamp-2 text-[13px] break-words",
              status === "attention" ? "font-medium text-agent-attention" : status === "error" ? "text-agent-failed" : "text-foreground/75",
            )}
          >
            {note}
          </div>
        )}
      </div>
    </Row>
  );
}

/** 첫 화면으로 돌아왔을 때 보던 자리와 펼친 묶음 */
const homeMemory = { top: 0, open: new Set<string>() };

/** 접힌 것을 펼치는 줄 */
function MoreRow({ children, onClick }: { children: React.ReactNode; onClick: () => void }) {
  return (
    <button className="mx-2 flex min-h-11 w-[calc(100%-1rem)] items-center gap-1.5 rounded-lg px-3 text-left text-[13px] text-muted-foreground active:bg-accent" onClick={onClick}>
      <CaretDownIcon className="size-3.5" />
      {children}
    </button>
  );
}

function Home({ go, menu }: { go: (s: Screen) => void; menu: React.ReactNode }) {
  const repos = useApp((s) => s.repos);
  const savedGroups = useApp((s) => s.groups);
  // 워크스페이스(프로젝트 묶음). 고치기는 데스크톱에서만 하고, 여기서는 머리 아래 프로젝트를 묶어 보이기만 한다
  const groups = useMemo(() => normalizeGroups(savedGroups, repos), [savedGroups, repos]);
  const worktrees = useApp((s) => s.worktrees);
  const layouts = useApp((s) => s.layouts);
  const model = useModel();
  // 접은 하위 워크트리 (데스크톱 사이드바와 같은 모음에 남는다)
  const [collapsed, setCollapsed] = useState<Set<string>>(loadCollapsed);
  const toggle = (key: string) => setCollapsed(toggleCollapsed(collapsed, key));

  const agents = useAgents();
  const now = useNow();
  const [opened, setOpened] = useState(homeMemory.open);
  const openMore = (key: string) => setOpened((homeMemory.open = new Set([...opened, key])));
  const scroller = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (scroller.current) scroller.current.scrollTop = homeMemory.top;
  }, []);
  const creating = useApp((s) => s.creating);
  // 새 작업은 가장 최근에 일한 프로젝트를 먼저 고른다
  const newWork = () => {
    const recent = [...agents].sort((a, b) => (b.s.agent?.updated_at ?? 0) - (a.s.agent?.updated_at ?? 0)).flatMap((x) => worktrees.find((w) => w.path === x.ws)?.repo ?? [])[0];
    const repo = recent ?? repos[0]?.id;
    if (repo) model.setDialog({ kind: "new-worktree", repo });
  };

  // 플로팅 · 워크트리 밖: 탭이 하나라도 있으면 보인다 (브라우저 탭만 있어도)
  const extra = [FLOATING_WORKSPACE, OTHER_WORKSPACE].filter((ws) => (layouts[ws]?.tabs.length ?? 0) > 0);

  return (
    <>
      <Header
        title="thuminal"
        right={
          <>
            {repos.length > 0 && (
              <button className="flex h-9 shrink-0 items-center gap-1 rounded-md px-2.5 text-[13px] font-medium active:bg-accent" onClick={newWork}>
                <PlusIcon className="size-4" /> 새 작업
              </button>
            )}
            {menu}
          </>
        }
      />
      <div ref={scroller} className="min-h-0 flex-1 overflow-y-auto pb-[var(--thm-safe-bottom)]" onScroll={(e) => (homeMemory.top = e.currentTarget.scrollTop)}>
        {creating.map((c) => (
          <div key={`${c.repo}:${c.branch}`} role="status" className="mx-5 mt-3 flex items-center gap-2.5 text-[13px] text-muted-foreground">
            <StatusIndicator status="working" />
            <span className="min-w-0 truncate">{c.branch} 만드는 중</span>
          </div>
        ))}
        {AGENT_GROUPS.map(({ key, title, limit }) => {
          const list = agents.filter((x) => agentGroup(x.status) === key);
          if (!list.length) return null;
          // 한 줄만 남기고 접지는 않는다
          const shown = opened.has(key) || list.length <= limit + 1 ? list : list.slice(0, limit);
          return (
            <Section key={key} title={title} count={list.length}>
              {shown.map((x) => (
                <AgentRow key={x.s.id} entry={x} now={now} onClick={() => go({ kind: "term", ws: x.ws, session: x.s.id })} />
              ))}
              {shown.length < list.length && <MoreRow onClick={() => openMore(key)}>{list.length - shown.length}개 더 보기</MoreRow>}
            </Section>
          );
        })}
        {groups.map((g) => {
          // 열린 탭이 없는 프로젝트는 접어 둔다 (프로젝트가 많으면 쓰는 것을 찾으려고 한참 내려야 한다)
          const has = (id: string) => worktrees.some((w) => w.repo === id && (layouts[w.path]?.tabs.length ?? 0) > 0);
          const known = g.repos.filter((id) => repos.some((r) => r.id === id) && worktrees.some((w) => w.repo === id));
          const busy = known.filter(has);
          const quietKey = `quiet:${g.id}`;
          const folded = busy.length > 0 && known.length - busy.length > 1 && !opened.has(quietKey);
          const projects = (folded ? busy : known).flatMap((id) => {
            const r = repos.find((x) => x.id === id);
            const list = worktrees.filter((w) => w.repo === id);
            if (!r || !list.length) return [];
            // 워크트리가 하나뿐이면 프로젝트 이름과 한 줄로 합친다
            if (list.length === 1) return [<SoloProject key={r.id} w={list[0]} name={r.name} go={go} />];
            // 워크트리 그룹: main → 그룹들 → 그룹 밖 차례로, 그룹 앞에 이름표를 붙여 늘어놓는다
            const arranged = arrangeWorktrees([...list].sort((a, b) => Number(b.is_main) - Number(a.is_main)), list, r.groups ?? []);
            const tree = (l: WorktreeInfo[]) => {
              const { roots, kids } = worktreeForest(l);
              return roots.map((w) => <WorktreeBranch key={w.path} w={w} kids={kids} collapsed={collapsed} onToggle={toggle} go={go} />);
            };
            return [
              <Section key={r.id} title={r.name} icon={<RepoMark repo={r.id} name={r.name} className="size-4" />}>
                {tree(arranged.main)}
                {arranged.groups.map(({ group, members }) => (
                  <div key={group.id} className="border-l-2 pl-1" style={{ borderColor: groupColorVar(group.color) }}>
                    <div className="px-3 pt-1.5 pb-0.5">
                      <span className="inline-flex h-5 items-center rounded-md px-2 text-[12px] font-semibold text-[var(--wtg-ink)]" style={{ background: groupColorVar(group.color) }}>
                        {group.name}
                      </span>
                    </div>
                    {tree(members)}
                  </div>
                ))}
                {tree(arranged.loose)}
              </Section>,
            ];
          });
          const key = groupKey(g.id);
          const open = !collapsed.has(key);
          return (
            <div key={g.id} className="mt-2.5 first:mt-2">
              {/* 워크스페이스 머리는 데스크톱 사이드바처럼 진한 띠로 칠한다 */}
              <button
                className="mx-2 flex min-h-10 w-[calc(100%-1rem)] items-center gap-2 rounded-lg bg-[color-mix(in_oklab,var(--foreground)_9%,var(--background))] pr-[38px] pl-3 text-left active:bg-[color-mix(in_oklab,var(--foreground)_14%,var(--background))]"
                aria-expanded={open}
                onClick={() => toggle(key)}
              >
                <CaretDownIcon className={cn("size-3.5 text-muted-foreground transition-transform", !open && "-rotate-90")} />
                <span className="min-w-0 flex-1 truncate text-[14px] font-semibold">{g.name}</span>
                <span className="text-[11px] tabular-nums text-muted-foreground">{g.repos.length}</span>
              </button>
              {open && (projects.length ? projects : <p className="px-5 pt-2 pb-1 text-[12px] text-muted-foreground">워크트리가 있는 프로젝트가 없어요</p>)}
              {open && folded && <MoreRow onClick={() => openMore(quietKey)}>터미널이 없는 프로젝트 {known.length - busy.length}개</MoreRow>}
            </div>
          );
        })}
        {extra.length > 0 && (
          <Section title="그 밖">
            {extra.map((ws) => (
              <Row key={ws} onClick={() => go({ kind: "ws", ws })}>
                {/* 위 줄들의 상태 점(12px)과 글자 자리를 맞춘다 */}
                <TerminalWindowIcon className="-mx-0.5 size-4 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1 truncate text-[14px]">{wsTitle(ws, worktrees)}</div>
                <span className="text-[11px] text-muted-foreground">{terminalsOf(layouts[ws]).length + browsersOf(layouts[ws]).length}</span>
                <CaretRightIcon className="size-4 text-muted-foreground" />
              </Row>
            ))}
          </Section>
        )}
        {!repos.length && !extra.length && <p className="p-6 text-center text-[13px] text-muted-foreground">데스크톱에 등록한 프로젝트가 없어요</p>}
      </div>
    </>
  );
}

/** 워크트리가 하나뿐인 프로젝트 한 줄 */
function SoloProject({ w, name, go }: { w: WorktreeInfo; name: string; go: (s: Screen) => void }) {
  const { status, terminals } = useWorktreeStatus(w.path);
  return (
    <Row onClick={() => go({ kind: "ws", ws: w.path })}>
      {/* 아이콘을 다른 프로젝트 머리와 같은 줄에 세운다 (상태 점을 앞에 두면 위 프로젝트의 워크트리처럼 보인다) */}
      <RepoMark repo={w.repo} name={name} className="-ml-1 size-4" />
      <div className="flex min-w-0 flex-1 items-baseline gap-1.5">
        <span className="min-w-0 truncate text-[14px] font-semibold">{name}</span>
        <span className="min-w-0 truncate text-[12px] text-muted-foreground">{worktreeTitle(w)}</span>
      </div>
      {terminals > 0 && <StatusIndicator status={status} />}
      {terminals > 0 && <span className="text-[11px] text-muted-foreground">{terminals}</span>}
      <CaretRightIcon className="size-4 text-muted-foreground" />
    </Row>
  );
}

/** 워크트리 세션들의 상태 (탭 차례, 팀원 빼고) */
function useWorktreeStatus(path: string): { status: Status; terminals: number } {
  return useApp(
    useShallow((s: AppState) => {
      const ids = terminalsOf(s.layouts[path]);
      return { status: statusOf(ids.flatMap((id) => (s.sessions[id] ? [s.sessions[id]] : []))), terminals: ids.length };
    }),
  );
}

/**
 * 워크트리 한 줄과 그 밑의 하위 워크트리. 데스크톱 사이드바처럼 자식은 세로 안내선과 함께 들여 그리고,
 * 부모 줄 밑 "⑂ N개 하위" 단추로 접는다 (접어도 하위 상태 개수가 보인다)
 */
function WorktreeBranch({
  w,
  kids,
  collapsed,
  onToggle,
  go,
  depth = 0,
}: {
  w: WorktreeInfo;
  kids: Map<string, WorktreeInfo[]>;
  collapsed: Set<string>;
  onToggle: (key: string) => void;
  go: (s: Screen) => void;
  depth?: number;
}) {
  const { status, terminals } = useWorktreeStatus(w.path);
  const mine = kids.get(w.path) ?? [];
  const key = lineageKey(w.path);
  const open = !collapsed.has(key);
  // 안쪽 단계는 줄 왼쪽 여백을 줄여 들여쓴 만큼 폭을 덜 잃는다
  const pad = depth > 0 ? "pl-3" : undefined;
  return (
    <>
      <Row className={pad} onClick={() => go({ kind: "ws", ws: w.path })}>
        <StatusIndicator status={status} />
        <div className="min-w-0 flex-1">
          <div className="truncate text-[14px]">{worktreeTitle(w)}</div>
          {!sameName(worktreeTitle(w), w.branch) && <div className="truncate text-[11px] text-muted-foreground">{w.branch || "(브랜치 없음)"}</div>}
        </div>
        {terminals > 0 && <span className="text-[11px] text-muted-foreground">{terminals}</span>}
        <CaretRightIcon className="size-4 text-muted-foreground" />
      </Row>
      {mine.length > 0 && (
        <LineageToggle nested={depth > 0} paths={descendantsOf(w.path, kids).map((d) => d.path)} count={mine.length} open={open} onToggle={() => onToggle(key)} />
      )}
      {mine.length > 0 && open && (
        <div className={cn("flex flex-col border-l border-border", depth > 0 ? "ml-[22px]" : "ml-[26px]")}>
          {mine.map((c) => (
            <WorktreeBranch key={c.path} w={c} kids={kids} collapsed={collapsed} onToggle={onToggle} go={go} depth={depth + 1} />
          ))}
        </div>
      )}
    </>
  );
}

/** 부모 줄 밑 "⑂ 3개 하위 · 상태별 개수 ▾" 단추. 워크트리 이름 줄에 맞춰 들이고, 누를 곳은 44px 높이로 잡는다 */
function LineageToggle({ paths, count, open, onToggle, nested }: { paths: string[]; count: number; open: boolean; onToggle: () => void; nested?: boolean }) {
  const statuses = useApp(
    useShallow((s: AppState) => paths.map((p) => statusOf(terminalsOf(s.layouts[p]).flatMap((id) => (s.sessions[id] ? [s.sessions[id]] : []))))),
  );
  const counts = lineageCounts(statuses);
  return (
    <button
      className={cn("-mt-1 flex min-h-11 w-full items-center pr-4 text-left active:bg-accent", nested ? "pl-[38px]" : "pl-[42px]")}
      aria-expanded={open}
      aria-label={open ? "하위 워크트리 접기" : "하위 워크트리 펴기"}
      onClick={onToggle}
    >
      <span className="flex h-7 items-center gap-1.5 rounded-md border px-2 text-[12px] text-muted-foreground">
        <GitForkIcon className="size-3.5" />
        <span>
          <span className="tabular-nums">{count}</span>개 하위
        </span>
        {counts.length > 0 && (
          <span className="flex items-center gap-1.5 border-l pl-1.5">
            {counts.map(([st, n]) => (
              <span key={st} className="flex items-center gap-0.5 tabular-nums">
                <StatusIndicator status={st} />
                {n}
              </span>
            ))}
          </span>
        )}
        <CaretDownIcon className={cn("size-3.5 transition-transform", !open && "-rotate-90")} />
      </span>
    </button>
  );
}

function Section({ title, icon, count, children }: { title: string; icon?: React.ReactNode; count?: number; children: React.ReactNode }) {
  return (
    <section className="pt-3">
      <h2 className="flex items-center gap-2 px-4 pb-1 text-[14px] font-semibold text-foreground">
        {icon}
        {title}
        {count !== undefined && <span className="text-[12px] font-normal tabular-nums text-muted-foreground">{count}</span>}
      </h2>
      <div className="flex flex-col">{children}</div>
    </section>
  );
}

function Row({ onClick, children, className }: { onClick: () => void; children: React.ReactNode; className?: string }) {
  return (
    <button className={cn("mx-2 flex min-h-12 w-[calc(100%-1rem)] items-center gap-2.5 rounded-lg px-3 py-2 text-left active:bg-accent", className)} onClick={onClick}>
      {children}
    </button>
  );
}

function WorkspaceScreen({ ws, go, back, menu }: { ws: WorkspaceId; go: (s: Screen) => void; back: () => void; menu: React.ReactNode }) {
  const model = useModel();
  const worktrees = useApp((s) => s.worktrees);
  const repos = useApp((s) => s.repos);
  const layout = useApp((s) => s.layouts[ws]);
  const sessions = useApp((s) => s.sessions);
  const agents = useApp((s) => s.agents);
  const w = worktrees.find((x) => x.path === ws);
  // 머리 줄 둘째 줄: 어느 프로젝트 워크트리인지 · 브랜치
  const sub = [w ? repos.find((r) => r.id === w.repo)?.name : undefined, w?.branch].filter(Boolean).join(" · ") || undefined;
  const ids = terminalsOf(layout);
  const webs = browsersOf(layout);
  const [busy, setBusy] = useState(false);

  /** 새 탭을 띄우고 그 터미널로 간다 */
  const launch = async (input?: string) => {
    setBusy(true);
    try {
      const before = new Set(terminalsOf(model.get().layouts[ws]));
      await model.newTab(ws, input);
      const made = terminalsOf(model.get().layouts[ws]).find((id) => !before.has(id));
      if (made !== undefined) go({ kind: "term", ws, session: made });
    } catch (e) {
      model.fail(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Header title={wsTitle(ws, worktrees)} sub={sub} back={back} right={menu} />
      <div className="min-h-0 flex-1 overflow-y-auto">
        {w && <ChangesRow ws={ws} onClick={() => go({ kind: "changes", ws })} />}
        {ids.length === 0 && webs.length === 0 && <p className="p-6 text-center text-[13px] text-muted-foreground">열린 터미널이 없어요</p>}
        {ids.map((id) => {
          const s = sessions[id];
          const mates = Object.values(sessions).filter((m) => m.labels[TEAM_LEADER_LABEL] === String(id));
          const busy = mates.find((m) => m.agent && (m.agent.state === "working" || m.agent.state === "needs_attention"));
          // 탭에 붙인 이름이 있으면 그것으로 부른다 (데스크톱 탭 줄과 같다). 나눈 칸이면 몇 번째 칸인지 덧붙인다
          const tab = layout?.tabs.find((t) => panesOf(t.root).some((p) => p.type === "terminal" && p.session === id));
          const split = tab ? terminalsOf({ tabs: [tab] }) : [];
          const name = tab?.title || sessionLabel(s);
          const place = [tab?.title && sessionLabel(s), split.length > 1 && `칸 ${split.indexOf(id) + 1}/${split.length}`, insideWorktree(s?.cwd, ws)].filter(Boolean).join(" · ");
          const note =
            s?.state.state === "exited"
              ? "끝남"
              : busy
                ? `팀원 ${busy.labels[TEAM_NAME_LABEL] || sessionLabel(busy)} 작업 중`
                : plainLine(s?.agent?.last_assistant_message || s?.agent?.prompt || "") || place;
          return (
            <div key={id}>
              <Row onClick={() => go({ kind: "term", ws, session: id })}>
                {s?.agent ? <StatusIndicator status={mates.length ? statusOf([s, ...mates]) : agentStatus(s.agent)} /> : <span className="size-3 shrink-0" />}
                {s?.agent ? <AgentIcon kind={s.agent.kind} className="size-4" /> : <TerminalWindowIcon className="size-4 shrink-0 text-muted-foreground" />}
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[14px]">{name}</div>
                  {note && <div className="truncate text-[11px] text-muted-foreground">{note}</div>}
                </div>
                <CaretRightIcon className="size-4 text-muted-foreground" />
              </Row>
              {mates.map((m) => (
                <Row key={m.id} className="pl-10" onClick={() => go({ kind: "term", ws, session: m.id })}>
                  {m.agent ? <StatusIndicator status={agentStatus(m.agent)} /> : <span className="size-3" />}
                  <div className="min-w-0 flex-1 truncate text-[13px] text-muted-foreground">팀원 · {m.labels[TEAM_NAME_LABEL] || sessionLabel(m)}</div>
                </Row>
              ))}
            </div>
          );
        })}
        {webs.map((w) => (
          <Row key={`web-${w.id}`} onClick={() => go({ kind: "web", ws, pane: w.id })}>
            <span className="size-3 shrink-0" />
            <GlobeIcon className="size-4 shrink-0 text-muted-foreground" />
            <div className="min-w-0 flex-1">
              <div className="truncate text-[14px]">브라우저</div>
              <div className="truncate text-[11px] text-muted-foreground">{w.url}</div>
            </div>
            <CaretRightIcon className="size-4 text-muted-foreground" />
          </Row>
        ))}
      </div>
      <div className="flex shrink-0 gap-2 border-t p-2 pb-[max(0.5rem,var(--thm-safe-bottom))]">
        <button disabled={busy} className="flex h-11 flex-1 items-center justify-center gap-1.5 rounded-lg border text-[14px] active:bg-accent disabled:opacity-50" onClick={() => void launch()}>
          <PlusIcon className="size-4" /> 터미널
        </button>
        {AGENTS.filter((a) => agents.includes(a.cmd)).map((a) => (
          <button
            key={a.cmd}
            disabled={busy}
            className="flex h-11 flex-1 items-center justify-center gap-1.5 rounded-lg border text-[14px] active:bg-accent disabled:opacity-50"
            onClick={() => void launch(a.cmd)}
          >
            <AgentIcon kind={a.cmd} /> {a.cmd}
          </button>
        ))}
      </div>
    </>
  );
}

/** 화면이 보이는 동안 그 워크트리의 git 상태를 읽는다 (폰 모델은 모든 워크트리를 주기로 읽지 않는다) */
function useStatus(ws: WorkspaceId) {
  const model = useModel();
  useEffect(() => {
    const read = () => document.visibilityState === "visible" && void model.refreshStatus(ws);
    read();
    const t = window.setInterval(read, 5000);
    return () => window.clearInterval(t);
  }, [model, ws]);
  return useApp((s) => s.status[ws]);
}

/** 워크트리 화면 맨 위: 바뀐 파일 수. 누르면 변경 목록 */
function ChangesRow({ ws, onClick }: { ws: WorkspaceId; onClick: () => void }) {
  const status = useStatus(ws);
  const n = status?.files.length ?? 0;
  return (
    <Row className="mt-1" onClick={onClick}>
      <span className="size-3 shrink-0" />
      <GitDiffIcon className="size-4 shrink-0 text-muted-foreground" />
      <span className="min-w-0 flex-1 truncate text-[14px]">변경</span>
      <span className="text-[12px] text-muted-foreground">{!status ? "" : n ? `파일 ${n}개` : "없음"}</span>
      <CaretRightIcon className="size-4 text-muted-foreground" />
    </Row>
  );
}

/** 바뀐 파일 목록. 누르면 diff 를 본다. 커밋 · 되돌리기는 데스크톱에서 하거나 에이전트에게 시킨다 */
function ChangesScreen({ ws, go, back, menu }: { ws: WorkspaceId; go: (s: Screen) => void; back: () => void; menu: React.ReactNode }) {
  const host = useModel().services.host;
  const place = useApp((s) => placeText(ws, s.worktrees, s.repos));
  const status = useStatus(ws);
  const files = status?.files ?? [];
  const [counts, setCounts] = useState<Map<string, LineCount>>(new Map());
  useEffect(() => {
    let alive = true;
    void host.git.lineCounts(ws).then(
      (list) => alive && setCounts(new Map(list.map((c) => [`${c.staged}:${c.path}`, c]))),
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, [host, ws, status]);
  const list = (title: string, files: FileChange[], staged: boolean) =>
    files.length > 0 && (
      <Section title={title} count={files.length}>
        {files.map((f) => {
          const kind = (staged ? f.staged : f.unstaged)!;
          const dir = f.path.slice(0, -baseName(f.path).length - 1);
          return (
            <Row key={f.path} onClick={() => go({ kind: "doc", ws, doc: { kind: "diff", file: f.path, staged: staged ? "1" : "0" } })}>
              <span className={cn("w-4 shrink-0 text-center font-mono text-[12px]", TONE[kind])}>{LETTER[kind]}</span>
              <div className="min-w-0 flex-1">
                <div className="truncate text-[14px]">{baseName(f.path)}</div>
                {dir && <div className="truncate text-[11px] text-muted-foreground">{dir}</div>}
              </div>
              <LineCountBadge count={counts.get(`${staged}:${f.path}`)} />
              <CaretRightIcon className="size-4 shrink-0 text-muted-foreground" />
            </Row>
          );
        })}
      </Section>
    );
  return (
    <>
      <Header title="변경" sub={place} back={back} right={menu} />
      <div className="min-h-0 flex-1 overflow-y-auto pb-[var(--thm-safe-bottom)]">
        {!files.length && <p className="p-6 text-center text-[13px] text-muted-foreground">{status ? "바뀐 파일이 없어요" : "불러오는 중…"}</p>}
        {list("스테이지됨", files.filter((f) => f.staged), true)}
        {list("변경", files.filter((f) => f.unstaged && f.unstaged !== "untracked"), false)}
        {list("새 파일", files.filter((f) => f.unstaged === "untracked"), false)}
      </div>
    </>
  );
}

/** diff · 파일 하나 (데스크톱 문서 칸과 같은 화면). 데스크톱에는 칸을 만들지 않는다 */
function DocScreen({ ws, doc, go, swap, back, menu }: { ws: WorkspaceId; doc: DocSpec; go: (s: Screen) => void; swap: (s: Screen) => void; back: () => void; menu: React.ReactNode }) {
  const model = useModel();
  const host = model.services.host;
  const place = useApp((s) => placeText(ws, s.worktrees, s.repos));
  const actions: DocActions = {
    update: (next) => swap({ kind: "doc", ws, doc: next }),
    openFile: (file, line) => go({ kind: "doc", ws, doc: line ? { kind: "file", file, line: String(line) } : { kind: "file", file } }),
    openUrl: (url) => (host.openUrl ? void host.openUrl(url).catch(model.fail) : window.open(url, "_blank", "noopener")),
    notice: model.notice,
  };
  return (
    <>
      <Header title={baseName(doc.file)} sub={place} back={back} right={menu} />
      <div data-phone-doc className="relative mb-[var(--thm-safe-bottom)] min-h-0 flex-1">
        <DocView host={host} worktree={ws} doc={doc} generation={0} actions={actions} />
      </div>
    </>
  );
}

/** 폰 글자 크기로 렌더러 하나를 띄운다 (데스크톱 TerminalSurface 와 같고 글자 크기만 바꿀 수 있다) */
function useRenderer(ref: React.RefObject<HTMLDivElement | null>, fontSize: number): { renderer: Renderer | null; failed: boolean } {
  const model = useModel();
  const [renderer, setRenderer] = useState<Renderer | null>(null);
  const [failed, setFailed] = useState(false);
  const font = useApp((s) => s.terminalFont);
  useEffect(() => {
    const r = createRenderer(model, ref.current!, font, fontSize);
    setRenderer(r);
    setFailed(!r);
    if (!r) return;
    let raf = 0;
    const loop = () => {
      r.frame();
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => {
      cancelAnimationFrame(raf);
      setRenderer(null);
      r.dispose();
    };
  }, [model, ref, font, fontSize]);
  return { renderer, failed };
}

/**
 * 에이전트 팀 (데스크톱 칸 머리의 팀 단추와 같다): 리더 터미널이면 팀원 수, 팀원 터미널이면 리더로 가는 단추.
 * 누르면 리더와 팀원 목록이 뜨고 고르면 그 터미널로 간다
 */
function TeamButton({ session, ws, go }: { session: SessionId; ws: WorkspaceId; go: (s: Screen) => void }) {
  const me = useApp((st) => st.sessions[session]);
  const leaderId = me?.labels[TEAM_LEADER_LABEL] ? Number(me.labels[TEAM_LEADER_LABEL]) : session;
  const leader = useApp((st) => st.sessions[leaderId]);
  const mates = useApp(useShallow((st: AppState) => Object.values(st.sessions).filter((m) => m.labels[TEAM_LEADER_LABEL] === String(leaderId))));
  if (!mates.length) return null;
  const row = (x: SessionInfo, name: string) => (
    <DropdownMenuItem key={x.id} disabled={x.id === session} onSelect={() => go({ kind: "term", ws, session: x.id })} className="gap-2">
      {x.agent ? <StatusIndicator status={agentStatus(x.agent)} /> : <span className="size-3" />}
      <span className="min-w-0 flex-1 truncate">{name}</span>
    </DropdownMenuItem>
  );
  return (
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <button className="flex h-9 items-center gap-1 rounded-md px-2 text-[13px] text-muted-foreground active:bg-accent" aria-label="팀원">
          <UsersThreeIcon className="size-5" />
          {mates.length}
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-52">
        {leader && row(leader, `리더 · ${sessionLabel(leader)}`)}
        <DropdownMenuSeparator />
        {mates.map((m) => row(m, m.labels[TEAM_NAME_LABEL] || sessionLabel(m)))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/**
 * 글을 클립보드에 쓴다. 안드로이드 앱 WebView 는 navigator.clipboard 를 막아 앱이 이어 주고,
 * 원격 접속은 보통 http(Tailscale 주소)라 navigator.clipboard 가 없을 수 있어 그때는 옛 방식(execCommand)으로 쓴다
 */
function copyText(text: string) {
  const app = appBridge();
  if (app) return app.copyText(text);
  if (navigator.clipboard && window.isSecureContext) {
    void navigator.clipboard.writeText(text).catch(() => copyByCommand(text));
    return;
  }
  copyByCommand(text);
}

function copyByCommand(text: string) {
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.setAttribute("readonly", "");
  Object.assign(ta.style, { position: "fixed", top: "0", left: "0", opacity: "0" });
  document.body.appendChild(ta);
  ta.select();
  document.execCommand("copy");
  ta.remove();
}

/** 머리 제목을 누르면 펼치는 에이전트 목록. 첫 화면까지 돌아가지 않고 옮긴다 */
function AgentPicker({ session, swap, home }: { session: SessionId; swap: (s: Screen) => void; home: () => void }) {
  const agents = useAgents();
  const worktrees = useApp((s) => s.worktrees);
  const repos = useApp((s) => s.repos);
  const now = useNow();
  return (
    <>
      {agents.map(({ s, status, ws }) => {
        const place = placeText(ws, worktrees, repos);
        const task = agentTask(s);
        return (
          <DropdownMenuItem key={s.id} className={cn("items-start gap-2.5 py-2", s.id === session && "bg-accent")} onSelect={() => s.id !== session && swap({ kind: "term", ws, session: s.id })}>
            <StatusIndicator status={status} className="mt-1" />
            <span className="min-w-0 flex-1">
              <span className="block truncate text-[14px]">{task || place}</span>
              <span className={cn("block truncate text-[11px]", status === "attention" ? "text-agent-attention" : "text-muted-foreground")}>
                {status === "attention" ? `${agentNote(s, status)} · ${place}` : task ? place : "아직 시킨 일이 없어요"}
              </span>
            </span>
            <span className="mt-0.5 shrink-0 text-[11px] text-muted-foreground">{agoText(s.agent?.updated_at, now)}</span>
          </DropdownMenuItem>
        );
      })}
      <DropdownMenuSeparator />
      <DropdownMenuItem onSelect={home}>처음 화면</DropdownMenuItem>
    </>
  );
}

/** 다른 에이전트가 응답을 기다리면 머리 밑에 알린다. 누르면 그리로 옮긴다 */
function WaitingBand({ session, swap }: { session: SessionId; swap: (s: Screen) => void }) {
  const waiting = useAgents().filter((x) => x.s.id !== session && x.status === "attention");
  const first = waiting[0];
  const place = useApp((s) => (first ? placeText(first.ws, s.worktrees, s.repos) : ""));
  if (!first) return null;
  return (
    <button
      className="flex min-h-11 shrink-0 items-center gap-2 border-b bg-agent-attention/10 px-3 text-left text-[13px] active:bg-agent-attention/20"
      onClick={() => swap({ kind: "term", ws: first.ws, session: first.s.id })}
    >
      <StatusIndicator status="attention" />
      <span className="min-w-0 flex-1 truncate">
        <span className="font-medium">{place}</span> {agentNote(first.s, "attention")}
      </span>
      {waiting.length > 1 && <span className="shrink-0 text-[12px] text-muted-foreground">외 {waiting.length - 1}개</span>}
      <CaretRightIcon className="size-4 shrink-0 text-muted-foreground" />
    </button>
  );
}

/** 대화 · 원본 메뉴가 같이 쓰는 항목: 결과 보기, 새로 띄우기, 닫기 */
function SessionItems({ ws, session, go }: { ws: WorkspaceId; session: SessionId; go: (s: Screen) => void }) {
  const model = useModel();
  const pane = useApp((s) => paneOfSession(Object.values(s.layouts), session)?.pane.id);
  return (
    <>
      {isWorktreeWorkspace(ws) && <DropdownMenuItem onSelect={() => go({ kind: "changes", ws })}>변경 보기</DropdownMenuItem>}
      <DropdownMenuItem onSelect={() => go({ kind: "ws", ws })}>이 워크트리의 터미널</DropdownMenuItem>
      {pane !== undefined && (
        <DropdownMenuItem className="text-destructive" onSelect={() => model.closePane(pane)}>
          터미널 닫기
        </DropdownMenuItem>
      )}
    </>
  );
}

interface TerminalScreenProps {
  ws: WorkspaceId;
  session: SessionId;
  go: (s: Screen) => void;
  /** 뒤로 가기에 쌓지 않고 바꾼다 */
  swap: (s: Screen) => void;
  back: () => void;
  onForget: () => void;
}

/** 터미널 화면. claude 세션은 기본으로 대화 보기로 그리고, 머리 줄 단추로 원본(터미널)과 오간다. 팀원은 원본이 기본이다 */
function TerminalScreen(props: TerminalScreenProps) {
  const model = useModel();
  const s = useApp((st) => st.sessions[props.session]);
  const mate = !!s?.labels[TEAM_LEADER_LABEL];
  const now = useAgentView(model.services.host, model.hostKey, s, mate ? "terminal" : undefined);
  // 닫히는 중이거나 다시 연결하는 동안은 세션 정보가 비어 있다. 보던 화면을 그대로 둔다 (대화를 보다가 터미널이 번쩍이지 않게)
  const last = useRef(now);
  if (s) last.current = now;
  const view = last.current;
  return view === "chat" ? <ChatScreen {...props} /> : <RawTerminalScreen {...props} canChat={view !== null} />;
}

const viewButton = "flex h-9 items-center gap-1 rounded-md px-2 text-[13px] text-muted-foreground active:bg-accent";

/**
 * 대화 보기. 터미널에 붙지 않아 세션 크기를 가져오지 않는다 (데스크톱 칸이 폰 크기로 줄지 않는다).
 * 화면 키보드가 올라와도 입력 줄이 보이게 보이는 높이를 따르는 것은 바깥 틀이 한다 (`useKeyboardFrame`)
 */
function ChatScreen({ ws, session, go, swap, back, onForget }: TerminalScreenProps) {
  const model = useModel();
  const s = useApp((st) => st.sessions[session]);
  const place = useApp((st) => placeText(ws, st.worktrees, st.repos));
  const rewind = useRef<(() => void) | null>(null);
  const status = s?.agent ? agentStatus(s.agent) : null;
  const toTerminal = () => setAgentView(model.hostKey, session, "terminal");
  return (
    <>
      <Header
        title={
          <span className="flex items-center gap-1.5">
            {status && <StatusIndicator status={status} />}
            <span className="truncate">{(s?.agent && agentTask(s)) || sessionLabel(s)}</span>
          </span>
        }
        sub={place}
        back={back}
        pick={<AgentPicker session={session} swap={swap} home={() => go({ kind: "home" })} />}
        pickLabel="다른 에이전트로 옮기기"
        right={
          <>
            <TeamButton session={session} ws={ws} go={go} />
            <button className={viewButton} onClick={toTerminal} aria-label="원본">
              <TerminalWindowIcon className="size-5" />
              원본
            </button>
            <AppMenu
              go={go}
              onForget={onForget}
              label="메뉴"
              before={
                <>
                  {s?.agent?.kind !== "agy" && <DropdownMenuItem onSelect={() => rewind.current?.()}>되감기</DropdownMenuItem>}
                  <SessionItems ws={ws} session={session} go={go} />
                </>
              }
            />
          </>
        }
      />
      <WaitingBand session={session} swap={swap} />
      {/* 대화 보기는 부모를 꽉 채우는 absolute 라 안전 영역 여백은 한 겹 바깥에 둔다 */}
      <div className="flex min-h-0 flex-1 flex-col pb-[var(--thm-safe-bottom)]">
        <div className="relative min-h-0 flex-1">
          <ChatView key={session} ws={ws} session={session} keyboard={false} onTerminal={toTerminal} compact rewindRef={rewind} />
        </div>
      </div>
    </>
  );
}

function RawTerminalScreen({ ws, session, go, swap, back, canChat, onForget }: TerminalScreenProps & { canChat: boolean }) {
  const model = useModel();
  const s = useApp((st) => st.sessions[session]);
  const place = useApp((st) => placeText(ws, st.worktrees, st.repos));
  const layout = useApp((st) => st.layouts[ws]);
  const generation = useApp((st) => st.generation);
  const [fontSize, setFontSize] = useState(() => Number(localStorage.getItem(FONT_KEY)) || MOBILE_FONT_SIZE);
  const surfaceRef = useRef<HTMLDivElement>(null);
  const hostRef = useRef<HTMLDivElement>(null);
  const { renderer, failed } = useRenderer(surfaceRef, fontSize);
  const [ctrl, setCtrl] = useState(false);
  const [line, setLine] = useState("");
  const c = model.controller(session);
  const taken = useSizeTaken(c);
  // 길게 눌러 고른 글: [복사] 줄을 띄운다
  const [selected, setSelected] = useState(c.touchSelected);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    setSelected(c.touchSelected);
    return c.onTouchSelect(() => setSelected(c.touchSelected));
  }, [c]);
  const copy = () => {
    const text = c.takeTouchSelection();
    if (!text) return;
    copyText(text);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1200);
  };

  useLayoutEffect(() => {
    if (!renderer || !hostRef.current) return;
    c.show(hostRef.current, renderer, 0);
    return () => c.hide();
  }, [c, renderer, generation]);

  const changeFont = (d: number) => {
    const next = Math.min(20, Math.max(8, fontSize + d));
    localStorage.setItem(FONT_KEY, String(next));
    setFontSize(next);
  };

  const siblings = terminalsOf(layout);
  const key = (k: string, mods?: { ctrl?: boolean }) => c.sendKey(k, mods);
  const sendLine = () => {
    c.sendText(line + "\r");
    setLine("");
  };
  const paste = async () => {
    // 안드로이드 앱 WebView 는 navigator.clipboard 를 막는다. 앱이 이어 준다
    const app = appBridge();
    if (app) {
      const text = app.clipboardText();
      if (text) c.paste(text);
      return;
    }
    try {
      const text = await navigator.clipboard.readText();
      if (text) c.paste(text);
    } catch {
      const text = prompt("붙여 넣을 글");
      if (text) c.paste(text);
    }
  };

  const status = s?.agent ? agentStatus(s.agent) : null;
  return (
    <>
      <Header
        title={
          <span className="flex items-center gap-1.5">
            {status && <StatusIndicator status={status} />}
            <span className="truncate">{(s?.agent && agentTask(s)) || sessionLabel(s)}</span>
          </span>
        }
        sub={place}
        back={back}
        pick={<AgentPicker session={session} swap={swap} home={() => go({ kind: "home" })} />}
        pickLabel="다른 에이전트로 옮기기"
        right={
          <>
            <TeamButton session={session} ws={ws} go={go} />
            {canChat && (
              <button className={viewButton} onClick={() => setAgentView(model.hostKey, session, "chat")} aria-label="대화로 보기">
                <ChatTextIcon className="size-5" />
                대화
              </button>
            )}
            <AppMenu
              go={go}
              onForget={onForget}
              label="터미널 메뉴"
              before={
                <>
                  <DropdownMenuItem onSelect={(e) => (e.preventDefault(), changeFont(1))}>글자 크게 ({fontSize})</DropdownMenuItem>
                  <DropdownMenuItem onSelect={(e) => (e.preventDefault(), changeFont(-1))}>글자 작게</DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => c.claimSize()}>폰 크기에 맞추기</DropdownMenuItem>
                  {siblings.length > 1 && <DropdownMenuSeparator />}
                  {siblings
                    .filter((id) => id !== session)
                    .map((id) => (
                      <DropdownMenuItem key={id} onSelect={() => go({ kind: "term", ws, session: id })}>
                        {sessionLabel(model.get().sessions[id])}
                      </DropdownMenuItem>
                    ))}
                  <DropdownMenuSeparator />
                  <SessionItems ws={ws} session={session} go={go} />
                </>
              }
            />
          </>
        }
      />
      <WaitingBand session={session} swap={swap} />
      <div ref={surfaceRef} className="relative min-h-0 flex-1" style={{ touchAction: "none" }}>
        <div ref={hostRef} className="absolute inset-x-1 inset-y-0.5" />
        {failed && <NoRenderer />}
        {/* 데스크톱이나 다른 기기가 세션 크기를 가져갔으면 덮는다. [세션 가져오기] 를 눌러야 폰 크기로 돌아온다 */}
        <SizeTakenOverlay c={c} cols={s?.cols} rows={s?.rows} />
        {(selected || copied) && (
          <div className="absolute top-2 left-1/2 z-20 flex -translate-x-1/2 items-center gap-1 rounded-lg border bg-popover p-1 text-[14px] text-popover-foreground shadow-lg">
            {copied ? (
              <span className="px-3 py-1.5">복사했어요</span>
            ) : (
              <>
                <button className="rounded-md px-3 py-1.5 active:bg-accent" onClick={copy}>
                  복사
                </button>
                <button className="rounded-md px-3 py-1.5 text-muted-foreground active:bg-accent" onClick={() => c.clearTouchSelection()}>
                  취소
                </button>
              </>
            )}
          </div>
        )}
      </div>
      {/* 덮여 있는 동안은 키 줄 · 입력 줄도 막는다 (터미널은 입력을 받지 않는다) */}
      <div className={cn("shrink-0 border-t bg-card pb-[var(--thm-safe-bottom)]", taken && "pointer-events-none opacity-40")} aria-disabled={taken}>
        {ctrl && (
          <KeyRow>
            {"CDZLRAEUWK".split("").map((ch) => (
              <Key
                key={ch}
                onPress={() => {
                  key(ch.toLowerCase(), { ctrl: true });
                  setCtrl(false);
                }}
              >
                ^{ch}
              </Key>
            ))}
          </KeyRow>
        )}
        <KeyRow>
          <Key onPress={() => key("Escape")}>Esc</Key>
          <Key onPress={() => key("Tab")}>Tab</Key>
          <Key active={ctrl} onPress={() => setCtrl((v) => !v)}>
            Ctrl
          </Key>
          <Key onPress={() => key("ArrowUp")} label="위">
            <ArrowUpIcon className="size-4" />
          </Key>
          <Key onPress={() => key("ArrowDown")} label="아래">
            <ArrowDownIcon className="size-4" />
          </Key>
          <Key onPress={() => key("ArrowLeft")} label="왼쪽">
            <ArrowLeftIcon className="size-4" />
          </Key>
          <Key onPress={() => key("ArrowRight")} label="오른쪽">
            <ArrowRightIcon className="size-4" />
          </Key>
          <Key onPress={() => key("c", { ctrl: true })}>^C</Key>
          <Key onPress={() => void paste()} label="붙여넣기">
            <ClipboardTextIcon className="size-4" />
          </Key>
          <Key onPress={() => c.focus()} label="키보드">
            <KeyboardIcon className="size-4" />
          </Key>
        </KeyRow>
        <form
          className="flex items-center gap-1.5 px-2 pb-2"
          onSubmit={(e) => {
            e.preventDefault();
            sendLine();
          }}
        >
          <input
            className="h-10 min-w-0 flex-1 rounded-lg border bg-background px-3 text-[15px] outline-none focus:border-ring"
            placeholder="명령이나 메시지 입력"
            value={line}
            enterKeyHint="send"
            onChange={(e) => setLine(e.target.value)}
          />
          <button type="submit" className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-primary text-primary-foreground active:opacity-80" aria-label="보내기">
            <PaperPlaneRightIcon weight="fill" className="size-4" />
          </button>
        </form>
      </div>
    </>
  );
}

function KeyRow({ children }: { children: React.ReactNode }) {
  return <div className="flex gap-1 overflow-x-auto px-1.5 py-1.5 [scrollbar-width:none]">{children}</div>;
}

/** 키 줄 단추. 누를 때 터미널 키보드 포커스를 빼앗지 않는다 */
function Key({ children, onPress, active, label }: { children: React.ReactNode; onPress: () => void; active?: boolean; label?: string }) {
  return (
    <button
      aria-label={label}
      className={cn(
        "flex h-9 min-w-10 shrink-0 items-center justify-center rounded-md border px-2 font-mono text-[13px] active:bg-accent",
        active && "border-primary bg-primary/15 text-primary",
      )}
      onPointerDown={(e) => e.preventDefault()}
      onClick={onPress}
    >
      {children}
    </button>
  );
}

/** 토큰 없이 열었을 때: 데스크톱에서 등록하는 법을 알리고 주소·토큰을 붙여 넣게 한다 */
export function PairScreen({ onToken }: { onToken: (token: string) => void }) {
  const [text, setText] = useState("");
  const token = text.match(/token=([0-9a-f]{16,})/)?.[1] ?? (/^[0-9a-f]{16,}$/.test(text.trim()) ? text.trim() : null);
  return (
    <div className="flex min-h-dvh flex-col items-center justify-center gap-4 bg-background p-6 text-foreground">
      <h1 className="text-xl font-semibold">thuminal</h1>
      <p className="max-w-sm text-center text-[14px] leading-6 text-muted-foreground">
        아직 연결할 컴퓨터를 넣지 않았어요. 데스크톱 thuminal의 설정 → 원격 접속에 있는 접속 주소의 QR을 찍거나 주소를 붙여 넣어 주세요.
      </p>
      <input
        className="h-11 w-full max-w-sm rounded-lg border bg-card px-3 text-[14px] outline-none focus:border-ring"
        placeholder="http://100.x.y.z:6780/#token=…"
        value={text}
        onChange={(e) => setText(e.target.value)}
      />
      <button
        disabled={!token}
        className="h-11 w-full max-w-sm rounded-lg bg-primary text-[14px] font-medium text-primary-foreground disabled:opacity-40"
        onClick={() => token && onToken(token)}
      >
        연결
      </button>
    </div>
  );
}
