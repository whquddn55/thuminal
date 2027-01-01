// 폰 화면: 원격 접속(웹·안드로이드 앱)에서 화면이 좁을 때 띄운다.
//
// 데스크톱 화면과 같은 AppModel 을 쓰고 그리기만 폰에 맞춘다. 이 화면들을 오간다 (뒤로 가기는 브라우저 기록과 같이 간다):
// - 컴퓨터: 프로젝트를 최근에 일한 차례로 (찾기 · 새 작업). 여기가 첫 화면이면(폰 브라우저, 컴퓨터가 하나인 앱) 그 위에 봐야 할
//   에이전트(응답 대기 · 새 결과 · 작업 중)를 둔다. 컴퓨터가 여럿인 앱은 모든 컴퓨터 것을 모은 앱 첫 화면(home.html)이 그것을 보인다
// - 프로젝트(워크트리): 변경과 터미널 목록, 새 터미널·에이전트 띄우기
// - 새 작업: 시킬 말을 적으면 워크트리를 만들어 claude 에게 바로 시킨다
// - 터미널: 대화 보기, 또는 터미널 하나 + 키 줄(Esc, Tab, Ctrl, 방향키 …) + 입력 줄(한 줄을 다 쓰고 보낸다. 한글·자동 완성이 편하다)
//   제목을 누르면 다른 에이전트로 바로 옮기고, 다른 에이전트가 응답을 기다리면 머리 밑 띠로 알린다
// - 변경 · 문서: 바뀐 파일과 커밋한 변경, diff · 파일 하나. 대화에서 누른 파일도 데스크톱에 칸을 만들지 않고 여기서 본다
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
  MagnifyingGlassIcon,
  PaperPlaneRightIcon,
  PlusIcon,
  TerminalWindowIcon,
  UsersThreeIcon,
  XIcon,
} from "@phosphor-icons/react";
import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";

import { baseName, type BranchCompare, type BranchList, type ChangeKind, COMPARE_PROTOCOL_MINOR, DEFAULT_GROUP, type FileChange, isWorktreeWorkspace, type LineCount, type Renderer, type SessionId, type SessionInfo, type WorkspaceId, type WorktreeInfo } from "@thuminal/term-core";

import { AgentIcon } from "./agent-icons";
import { appBridge } from "./app-bridge";
import { insideWorktree, plainLine, sameName } from "./agent-title";
import { FramePane } from "./BrowserPane";
import { AGENTS } from "./agents";
import { setAgentView, useAgentView } from "./chat/chat-state";
import { ChatView } from "./chat/ChatView";
import { usesTouchKeyboard } from "./platform";
import { resumeLine } from "./agents";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "./components/ui/dropdown-menu";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./components/ui/select";
import { useDaemonSupports } from "./file-features";
import { DEFAULT_GROUP_NAME, normalizeGroups } from "./groups";
import { paneOfSession, panesOf } from "./layout";
import { branchFromName, Dialogs } from "./overlays";
import { RepoMark } from "./repo-icon";
import { effectiveGroup, groupColorVar, repoGroups } from "./worktree-groups";
import { ConnectionBand, type RemoteConnection } from "./connection-band";
import { ClipsScreen } from "./clipboard/ClipboardHistory";
import { FilesScreen } from "./transfer/Transfers";
import { copyText } from "./lib/copy-text";
import { cn } from "./lib/utils";
import type { Services } from "./services";
import { agentsText, agentStatus, isDone, type Status, statusOf, statusRank } from "./agent-status";
import { BackgroundChip, StatusIndicator } from "./Sidebar";
import { AppModel, type AppState, FLOATING_WORKSPACE, ModelContext, OTHER_WORKSPACE, TEAM_LEADER_LABEL, TEAM_NAME_LABEL, teammatesOf, useApp, useModel, worktreeTitle } from "./store";
import { SizeTakenOverlay, useSizeTaken } from "./size-overlay";
import { createRenderer, NoRenderer } from "./Workspace";
import { AGENT_GROUPS, agentGroup, agentNote, agentTask, agoText, dayTitle, freeBranch, matchesPlace, type PlaceWork, type ProjectWork, projectWork, workName } from "./phone-list";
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
  | { kind: "new"; ws?: WorkspaceId }
  | { kind: "doc"; ws: WorkspaceId; doc: DocSpec }
  | { kind: "clips"; id?: number }
  | { kind: "files"; path?: string }
  | { kind: "settings"; page?: SettingsPage };

/** 처음 열 곳 (안드로이드 앱 첫 화면 · 알림에서 골랐다) */
export interface PhoneStart {
  session?: SessionId;
  workspace?: WorkspaceId;
  /** 새 작업 화면 */
  create?: boolean;
}

/** 앱 첫 화면(컴퓨터 목록)이 이 화면 앞에 있는지. 있으면 맨 처음에서 뒤로 가면 거기로 나가고, 머리에 컴퓨터 이름을 붙인다 */
const HostListContext = createContext(false);

/** 이 컴퓨터 이름 (기본 워크스페이스 이름). 이름을 모르는 옛 데몬이면 null */
function useComputerName(): string | null {
  return useApp((s) => {
    const name = s.groups.find((g) => g.id === DEFAULT_GROUP)?.name;
    return name && name !== DEFAULT_GROUP_NAME ? name : null;
  });
}

/** 머리 둘째 줄: 컴퓨터가 여럿이면 앞에 컴퓨터 이름을 붙인다 (같은 프로젝트가 두 컴퓨터에 있으면 이름만으로 가려지지 않는다) */
function useWhere(place: string): string {
  const many = useContext(HostListContext);
  const computer = useComputerName();
  return [many && computer, place].filter(Boolean).join(" · ");
}

export function MobileApp({
  services,
  conn,
  onForget,
  start,
  hostList = false,
}: {
  services: Services;
  conn: RemoteConnection;
  /** 이 브라우저에 남긴 토큰을 지운다 */
  onForget: () => void;
  start?: PhoneStart;
  /** 컴퓨터가 여럿인 안드로이드 앱에서 열었다 */
  hostList?: boolean;
}) {
  const model = useMemo(() => new AppModel(services), [services]);
  useEffect(() => {
    void model.start({ gitStatus: false });
    return () => model.stop();
  }, [model]);
  return (
    <ModelContext.Provider value={model}>
      <HostListContext value={hostList}>
        <Phone conn={conn} onForget={onForget} start={start} />
      </HostListContext>
      <Dialogs />
    </ModelContext.Provider>
  );
}

/**
 * 화면 이동. 브라우저 기록에 같이 쌓아 안드로이드 뒤로 가기가 앞 화면으로 간다.
 * `depth` 는 쌓은 수다. 바닥(0)에서 뒤로 가면 `leave` 를 부른다 (안드로이드 뒤로 가기는 앱이 받아 컴퓨터 목록으로 간다)
 */
function useNav(base: Screen, leave: () => void): [Screen, (s: Screen) => void, () => void, (s: Screen) => void] {
  const [screen, setScreen] = useState<Screen>(() => (history.state?.thm as Screen | undefined) ?? base);
  useEffect(() => {
    if (!history.state?.thm) history.replaceState({ thm: base, depth: 0 }, "");
    const onPop = (e: PopStateEvent) => setScreen((e.state?.thm as Screen | undefined) ?? { kind: "home" });
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  const depth = () => (history.state?.depth as number | undefined) ?? 0;
  const go = (s: Screen) => {
    history.pushState({ thm: s, depth: depth() + 1 }, "");
    setScreen(s);
  };
  const back = () => (depth() > 0 ? history.back() : leave());
  /** 지금 화면 자리에서 바꾼다. 에이전트끼리 옮겨 다녀도 뒤로 가기 한 번이면 목록이다 */
  const swap = (s: Screen) => {
    history.replaceState({ thm: s, depth: depth() }, "");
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
  const clipboard = useApp((s) => s.clipboard !== null);
  const files = useApp((s) => s.transfers !== null);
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
        {appBridge()?.remoteControl && <DropdownMenuItem onSelect={() => appBridge()?.remoteControl?.()}>원격 제어</DropdownMenuItem>}
        {clipboard && <DropdownMenuItem onSelect={() => go({ kind: "clips" })}>클립보드 기록</DropdownMenuItem>}
        {files && <DropdownMenuItem onSelect={() => go({ kind: "files" })}>파일 보내기</DropdownMenuItem>}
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
                ? "이 컴퓨터를 목록에서 지울까요? 다시 쓰려면 컴퓨터 추가에서 주소를 다시 넣어야 해요."
                : "이 브라우저에 남은 예전 접속 정보를 지울까요? 같은 Tailscale 계정이면 지워도 계속 연결돼요.",
            ) && onForget()
          }
        >
          {inApp ? "목록에서 지우기" : "접속 정보 지우기"}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function Phone({ conn, onForget, start }: { conn: RemoteConnection; onForget: () => void; start?: PhoneStart }) {
  const hostList = useContext(HostListContext);
  // 앱 첫 화면에서 고른 곳은 그 화면 바로 다음이다: 누르지 않은 컴퓨터 화면이 사이에 끼지 않게 바닥에 둔다.
  // 앱 첫 화면이 없으면(컴퓨터 하나) 컴퓨터 화면 위에 쌓는다
  const target: Screen | null = start?.create ? { kind: "new", ws: start.workspace } : start?.workspace ? { kind: "ws", ws: start.workspace } : null;
  const [screen, go, back, swap] = useNav((hostList && target) || { kind: "home" }, () => (hostList ? appBridge()?.changeServer() : swap({ kind: "home" })));
  useEffect(() => {
    if (target && !hostList) go(target);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  useShareTheme();
  // 안드로이드 앱이 고른 세션: 시작할 때 주소로 받거나, 이미 열려 있으면 window.thuminalOpen 으로 받는다. 배치를 읽으면 그 터미널로 간다
  const [want, setWant] = useState<SessionId | null>(start?.session ?? null);
  const first = useRef(start?.session !== undefined);
  useEffect(() => {
    const w = window as unknown as { thuminalOpen?: (id: SessionId) => void };
    w.thuminalOpen = setWant;
    return () => void delete w.thuminalOpen;
  }, []);
  const wantWs = useApp((s) => (want === null ? null : (paneOfSession(Object.values(s.layouts), want)?.layout.workspace ?? null)));
  useEffect(() => {
    if (want === null || wantWs === null) return;
    if (screen.kind !== "term" || screen.session !== want) (first.current && hostList ? swap : go)({ kind: "term", ws: wantWs, session: want });
    first.current = false;
    setWant(null);
  }, [want, wantWs]); // eslint-disable-line react-hooks/exhaustive-deps
  // 고른 터미널이 그사이 닫혔으면 컴퓨터 화면을 보인다
  const loaded = useApp((s) => s.worktrees.length > 0 || Object.keys(s.layouts).length > 0);
  useEffect(() => {
    if (!loaded || want === null || wantWs !== null) return;
    first.current = false;
    setWant(null);
    model.notice("그 터미널은 닫혔어요");
  }, [loaded, want, wantWs]); // eslint-disable-line react-hooks/exhaustive-deps
  const opening = want !== null && first.current && hostList;
  const toast = useApp((s) => s.toasts.filter((t) => t.kind === "error").at(-1) ?? s.toasts.at(-1) ?? null);
  const model = useModel();
  // 문서와 새 워크트리는 폰 화면으로 연다 (늘 지금 화면을 본다)
  const latest = useRef({ screen, go, swap });
  latest.current = { screen, go, swap };
  useEffect(() => {
    model.phone = {
      openDoc: (ws, doc) => latest.current.go({ kind: "doc", ws, doc: doc as unknown as DocSpec }),
      worktreeReady: (ws) => {
        // 만드는 사이 다른 대화를 열었으면 끌고 가지 않는다
        const session = terminalsOf(model.get().layouts[ws])[0];
        const { screen, go, swap } = latest.current;
        const next: Screen = session === undefined ? { kind: "ws", ws } : { kind: "term", ws, session };
        // 새 작업 화면은 할 일을 마쳤으니 그 자리에서 바꾼다
        if (screen.kind === "new") swap(next);
        else if (screen.kind === "home" || screen.kind === "ws") go(next);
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
  // 보고 있는 대화와 그사이 끝난 답은 읽은 것이다
  const viewed = screen.kind === "term" ? screen.session : null;
  const ended = useApp((s) => (viewed === null ? 0 : (s.sessions[viewed]?.agent?.turn_ended_at ?? 0)));
  useEffect(() => {
    if (viewed === null) return;
    const see = () => void (document.visibilityState === "visible" && model.phoneSees([viewed]));
    see();
    document.addEventListener("visibilitychange", see);
    return () => document.removeEventListener("visibilitychange", see);
  }, [model, viewed, ended]);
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
      {opening ? <Header title="여는 중" back={back} /> : screen.kind === "home" && <Home go={go} back={hostList ? back : undefined} menu={menu} />}
      {screen.kind === "new" && <NewWorkScreen from={screen.ws} back={back} />}
      {screen.kind === "ws" && <WorkspaceScreen ws={screen.ws} go={go} back={back} menu={menu} />}
      {screen.kind === "term" && <TerminalScreen key={screen.session} ws={screen.ws} session={screen.session} go={go} swap={swap} back={back} onForget={onForget} />}
      {screen.kind === "web" && <WebScreen key={screen.pane} ws={screen.ws} pane={screen.pane} back={back} menu={menu} />}
      {screen.kind === "changes" && <ChangesScreen ws={screen.ws} go={go} back={back} menu={menu} />}
      {screen.kind === "doc" && <DocScreen key={`${screen.ws}:${screen.doc.kind}:${screen.doc.file}`} ws={screen.ws} doc={screen.doc} go={go} swap={swap} back={back} menu={menu} />}
      {screen.kind === "clips" && <ClipsScreen id={screen.id} open={(id) => go({ kind: "clips", id })} back={back} menu={menu} />}
      {screen.kind === "files" && <FilesScreen path={screen.path} open={(path) => go({ kind: "files", path })} back={back} menu={menu} />}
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
  const place = useWhere(useApp((s) => placeText(ws, s.worktrees, s.repos)));
  const url = useApp((s) => browsersOf(s.layouts[ws]).find((w) => w.id === pane)?.url);
  return (
    <>
      <Header title="브라우저" sub={place} back={back} right={menu} />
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
        .sort((a, b) => statusRank(a.status) - statusRank(b.status) || (b.s.agent?.updated_at ?? 0) - (a.s.agent?.updated_at ?? 0)),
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
        <BackgroundChip agent={s.agent} text className="mt-0.5 flex max-w-full gap-1 text-[12px] text-muted-foreground" />
      </div>
    </Row>
  );
}

/** 컴퓨터 화면으로 돌아왔을 때 보던 자리, 펼친 묶음, 고른 워크스페이스, 찾던 글 */
const homeMemory = { top: 0, open: new Set<string>(), group: null as string | null, query: "" };

/** 접힌 것을 펼치는 줄 */
function MoreRow({ children, onClick }: { children: React.ReactNode; onClick: () => void }) {
  return (
    <button className="mx-2 flex min-h-11 w-[calc(100%-1rem)] items-center gap-1.5 rounded-lg px-3 text-left text-[13px] text-muted-foreground active:bg-accent" onClick={onClick}>
      <CaretDownIcon className="size-3.5" />
      {children}
    </button>
  );
}

/** 찾기 칸은 프로젝트가 이만큼 있을 때부터 보인다 */
const SEARCH_FROM = 6;

/**
 * 컴퓨터 화면: 프로젝트를 최근에 일한 차례로 늘어놓는다. `back` 이 있으면(컴퓨터가 여럿인 앱) 봐야 할 에이전트는
 * 앞 화면이 이미 모아 보이므로 되풀이하지 않는다
 */
function Home({ go, back, menu }: { go: (s: Screen) => void; back?: () => void; menu: React.ReactNode }) {
  const model = useModel();
  const repos = useApp((s) => s.repos);
  const savedGroups = useApp((s) => s.groups);
  // 워크스페이스(프로젝트 묶음). 고치기는 데스크톱에서만 하고, 여기서는 둘 이상일 때 골라 보기만 한다
  const groups = useMemo(() => normalizeGroups(savedGroups, repos), [savedGroups, repos]);
  const worktrees = useApp((s) => s.worktrees);
  const layouts = useApp((s) => s.layouts);
  const sessions = useApp((s) => s.sessions);
  const creating = useApp((s) => s.creating);
  const computer = useComputerName();
  const agents = useAgents();
  const now = useNow();
  const canPrompt = useDaemonSupports(model.services.host, COMPARE_PROTOCOL_MINOR);
  const [opened, setOpened] = useState(homeMemory.open);
  const openMore = (key: string) => setOpened((homeMemory.open = new Set([...opened, key])));
  const [group, setGroup] = useState(homeMemory.group);
  const [query, setQuery] = useState(homeMemory.query);
  homeMemory.group = group;
  homeMemory.query = query;
  const scroller = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (scroller.current) scroller.current.scrollTop = homeMemory.top;
  }, []);

  const projects = useMemo(
    () => projectWork(repos, worktrees, (path) => terminalsOf(layouts[path]).flatMap((id) => (sessions[id] ? [sessions[id]] : [])), now),
    [repos, worktrees, layouts, sessions, now],
  );
  const picked = groups.length > 1 ? groups.find((g) => g.id === group) : undefined;
  const listed = picked ? projects.filter((p) => picked.repos.includes(p.repo.id)) : projects;
  const q = projects.length >= SEARCH_FROM ? query.trim() : "";
  const found = q ? listed.flatMap((p) => [...p.places, ...p.quiet].filter((x) => matchesPlace(p.repo, x, q)).map((x) => ({ repo: p.repo, place: x }))).sort((a, b) => b.place.at - a.place.at) : null;
  // 새 작업은 가장 최근에 일한 프로젝트를 먼저 고른다. 옛 데몬은 시킬 말을 받지 못해 워크트리 창을 연다
  const newWork = () => (canPrompt ? go({ kind: "new" }) : model.setDialog({ kind: "new-worktree", repo: projects[0]?.repo.id ?? repos[0].id }));

  // 플로팅 · 워크트리 밖: 탭이 하나라도 있으면 보인다 (브라우저 탭만 있어도)
  const extra = [FLOATING_WORKSPACE, OTHER_WORKSPACE].filter((ws) => (layouts[ws]?.tabs.length ?? 0) > 0);
  let day = "";

  return (
    <>
      <Header
        title={computer ?? "thuminal"}
        back={back}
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
        {!back &&
          AGENT_GROUPS.map(({ key, title, limit }) => {
            const list = agents.filter((x) => agentGroup(x.status, model.sessionUnread(x.s.id)) === key);
            if (!list.length) return null;
            // 한 줄만 남기고 접지는 않는다
            const shown = opened.has(key) || list.length <= limit + 1 ? list : list.slice(0, limit);
            return (
              <Section
                key={key}
                title={title}
                count={list.length}
                action={
                  key === "new" && (
                    <button className="-my-2 min-h-9 px-2 text-[12px] font-normal text-muted-foreground active:text-foreground" onClick={() => void model.phoneSees(list.map((x) => x.s.id))}>
                      모두 읽음
                    </button>
                  )
                }
              >
                {shown.map((x) => (
                  <AgentRow key={x.s.id} entry={x} now={now} onClick={() => go({ kind: "term", ws: x.ws, session: x.s.id })} />
                ))}
                {shown.length < list.length && <MoreRow onClick={() => openMore(key)}>{list.length - shown.length}개 더 보기</MoreRow>}
              </Section>
            );
          })}
        {!back && projects.length > 0 && <h2 className="px-4 pt-5 text-[14px] font-semibold">프로젝트</h2>}
        {projects.length >= SEARCH_FROM && (
          <label className="mx-3 mt-2.5 flex h-10 items-center gap-2 rounded-lg bg-muted px-3 text-muted-foreground">
            <MagnifyingGlassIcon className="size-4 shrink-0" />
            <input
              className="min-w-0 flex-1 bg-transparent text-[15px] text-foreground outline-none placeholder:text-muted-foreground"
              placeholder="프로젝트나 하던 일 찾기"
              autoCapitalize="none"
              autoCorrect="off"
              enterKeyHint="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
            />
            {query && (
              <button className="-mr-2 flex size-9 shrink-0 items-center justify-center" aria-label="찾기 지우기" onClick={() => setQuery("")}>
                <XIcon className="size-4" />
              </button>
            )}
          </label>
        )}
        {groups.length > 1 && (
          <div className="flex gap-1.5 overflow-x-auto px-3 pt-2.5" role="group" aria-label="워크스페이스">
            {[null, ...groups].map((g) => (
              <button
                key={g?.id ?? ""}
                aria-pressed={(picked?.id ?? null) === (g?.id ?? null)}
                className="h-9 shrink-0 rounded-full border px-3.5 text-[13px] aria-pressed:border-foreground aria-pressed:bg-foreground aria-pressed:text-background"
                onClick={() => setGroup(g?.id ?? null)}
              >
                {/* 기본 워크스페이스 이름은 컴퓨터 이름이라 머리 제목과 겹친다 */}
                {!g ? "전체" : g.id === DEFAULT_GROUP ? DEFAULT_GROUP_NAME : g.name}
              </button>
            ))}
          </div>
        )}
        {found?.map(({ repo, place }) => <PlaceRow key={place.w.path} place={place} project={repo.name} now={now} go={go} />)}
        {found?.length === 0 && <p className="p-6 text-center text-[13px] text-muted-foreground">찾는 프로젝트가 없어요</p>}
        {!found &&
          listed.map((p) => {
            const title = dayTitle(p.at, now);
            const head = title !== day;
            day = title;
            return (
              <div key={p.repo.id}>
                {head && <h3 className="px-4 pt-4 pb-0.5 text-[12px] font-medium text-muted-foreground">{title}</h3>}
                <Project project={p} now={now} go={go} open={opened.has(`quiet:${p.repo.id}`)} onOpen={() => openMore(`quiet:${p.repo.id}`)} />
              </div>
            );
          })}
        {extra.length > 0 && !found && (
          <>
            <h3 className="px-4 pt-4 pb-0.5 text-[12px] font-medium text-muted-foreground">프로젝트 밖</h3>
            {extra.map((ws) => (
              <Row key={ws} onClick={() => go({ kind: "ws", ws })}>
                <TerminalWindowIcon className="size-5 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1 truncate text-[15px]">{wsTitle(ws, worktrees)}</div>
                <span className="text-[12px] text-muted-foreground">{terminalsOf(layouts[ws]).length + browsersOf(layouts[ws]).length}개</span>
              </Row>
            ))}
          </>
        )}
        {!repos.length && !extra.length && <p className="p-6 text-center text-[13px] text-muted-foreground">데스크톱에 등록한 프로젝트가 없어요</p>}
      </div>
    </>
  );
}

/** 프로젝트 하나. 워크트리가 하나면 한 줄로 합치고, 여럿이면 이름 밑에 최근에 일한 차례로 둔다 */
function Project({ project, now, go, open, onOpen }: { project: ProjectWork; now: number; go: (s: Screen) => void; open: boolean; onOpen: () => void }) {
  const { repo, places, quiet } = project;
  if (places.length + quiet.length === 1) return <PlaceRow place={places[0]} project={repo.name} now={now} go={go} />;
  return (
    <section className="pt-2">
      <h4 className="flex items-center gap-2.5 px-5 pb-0.5 text-[15px] font-semibold">
        <RepoMark repo={repo.id} name={repo.name} className="size-5" />
        <span className="min-w-0 truncate">{repo.name}</span>
      </h4>
      {(open ? [...places, ...quiet] : places).map((p) => (
        <PlaceRow key={p.w.path} place={p} now={now} go={go} />
      ))}
      {quiet.length > 0 && !open && (
        <div className="pl-[30px]">
          <MoreRow onClick={onOpen}>다른 워크트리 {quiet.length}개</MoreRow>
        </div>
      )}
    </section>
  );
}

/** 워크트리 한 줄: 이름과 마지막으로 일한 때, 그 밑에 하던 일. `project` 를 주면 프로젝트 이름을 앞에 둔다 */
function PlaceRow({ place, project, now, go }: { place: PlaceWork; project?: string; now: number; go: (s: Screen) => void }) {
  const { w, at, lead, terminals } = place;
  const model = useModel();
  const status = useApp((s) => statusOf(terminalsOf(s.layouts[w.path]).flatMap((id) => (s.sessions[id] ? [s.sessions[id]] : []))));
  const group = useApp((s) => {
    const id = effectiveGroup(w, s.worktrees, repoGroups(s.repos, w.repo));
    return id ? repoGroups(s.repos, w.repo).find((g) => g.id === id) : undefined;
  });
  const parent = useApp((s) => (w.parent ? s.worktrees.find((x) => x.path === w.parent) : undefined));
  const fresh = lead !== null && isDone(status) && model.sessionUnread(lead.id);
  const asks = status === "attention" && lead !== null;
  const line = lead ? (asks ? agentNote(lead, "attention") : agentTask(lead)) : terminals > 0 ? `터미널 ${terminals}개` : "";
  const name = worktreeTitle(w);
  return (
    <Row className="items-start" onClick={() => go({ kind: "ws", ws: w.path })}>
      {project ? <RepoMark repo={w.repo} name={project} className="mt-0.5 size-5" /> : <span className="w-5 shrink-0" />}
      <div className="min-w-0 flex-1">
        <div className="flex items-baseline gap-1.5">
          {project && <span className="max-w-[70%] shrink-0 truncate text-[15px] font-semibold">{project}</span>}
          <span className={cn("min-w-0 flex-1 truncate", project ? "text-[12px] text-muted-foreground" : "text-[14px]")}>{name}</span>
          <span className="shrink-0 text-[12px] tabular-nums text-muted-foreground">{agoText(at, now)}</span>
        </div>
        {(group || parent) && (
          <div className="flex min-w-0 items-center gap-2 text-[12px] text-muted-foreground">
            {group && (
              <span className="inline-flex shrink-0 items-center gap-1">
                <span className="size-2 rounded-full" style={{ background: groupColorVar(group.color) }} />
                {group.name}
              </span>
            )}
            {parent && (
              <span className="inline-flex min-w-0 items-center gap-1">
                <GitForkIcon className="size-3.5 shrink-0" />
                <span className="truncate">{worktreeTitle(parent)}의 하위</span>
              </span>
            )}
          </div>
        )}
        {line && (
          <div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[13px]">
            {lead && <StatusIndicator status={status} />}
            <span className={cn("min-w-0 truncate", asks ? "font-medium text-agent-attention" : fresh ? "font-medium" : "text-muted-foreground")}>{line}</span>
            {fresh && <span className="shrink-0 rounded-full bg-agent-done/15 px-1.5 text-[11px] font-medium text-foreground">새 결과</span>}
          </div>
        )}
      </div>
    </Row>
  );
}

function loadNewWork(key: string): { text: string; repo?: string } {
  try {
    const d = JSON.parse(localStorage.getItem(key) ?? "null") as { text?: unknown; repo?: unknown } | null;
    return { text: typeof d?.text === "string" ? d.text : "", repo: typeof d?.repo === "string" ? d.repo : undefined };
  } catch {
    return { text: "" };
  }
}

/** 새 작업: 시킬 말만 적으면 워크트리 이름과 브랜치를 지어 만들고 claude 에게 바로 시킨다. `from` 은 먼저 고를 프로젝트의 워크트리다 */
function NewWorkScreen({ from, back }: { from?: WorkspaceId; back: () => void }) {
  const model = useModel();
  const host = model.services.host;
  const repos = useApp((s) => s.repos);
  const worktrees = useApp((s) => s.worktrees);
  const sessions = useApp((s) => s.sessions);
  const layouts = useApp((s) => s.layouts);
  // 최근에 일한 프로젝트부터 고른다
  const recent = useMemo(
    () => projectWork(repos, worktrees, (path) => terminalsOf(layouts[path]).flatMap((id) => (sessions[id] ? [sessions[id]] : [])), Date.now()).map((p) => p.repo),
    [repos, worktrees, layouts, sessions],
  );
  // 쓰다가 나가도 남겨 두고, 다시 열면 이어 쓴다. 시키면 지운다
  const draft = `thuminal.newWork.${model.hostKey}`;
  const [kept] = useState(() => loadNewWork(draft));
  const [picked, setPicked] = useState<string | undefined>(undefined);
  const known = (id?: string) => (repos.some((r) => r.id === id) ? id : undefined);
  const repo = known(picked) ?? known(worktrees.find((w) => w.path === from)?.repo) ?? known(kept.repo) ?? recent[0]?.id;
  const [text, setText] = useState(kept.text);
  useEffect(() => {
    if (text.trim()) localStorage.setItem(draft, JSON.stringify({ text, repo }));
    else localStorage.removeItem(draft);
  }, [draft, text, repo]);
  const [branches, setBranches] = useState<BranchList | null>(null);
  const [base, setBase] = useState("");
  const [name, setName] = useState<string | null>(null);
  const [advanced, setAdvanced] = useState(false);
  const [busy, setBusy] = useState(false);
  const where = useWhere("");
  useEffect(() => {
    if (!repo) return;
    let alive = true;
    setBranches(null);
    host.git.branches(repo).then(
      (b) => {
        if (!alive) return;
        setBranches(b);
        setBase(b.default ?? b.current ?? b.local[0] ?? "");
      },
      (e) => alive && model.fail(e),
    );
    return () => {
      alive = false;
    };
  }, [host, model, repo]);
  const title = name ?? workName(text);
  const branch = freeBranch(branchFromName(title), branches?.local ?? []);
  const ok = !!repo && !!branches && !!text.trim() && !!branch && !busy;
  const submit = async () => {
    if (!ok) return;
    setBusy(true);
    // 다 되면 `worktreeReady` 가 그 대화로 옮긴다. 못 만들면 까닭이 위에 뜨고 적은 글은 남는다
    if (await model.newWorktree({ repo: repo!, name: title, branch, base: base || undefined, start: "claude", prompt: text.trim() })) localStorage.removeItem(draft);
    setBusy(false);
  };
  const field = "grid gap-1.5 text-[13px] text-muted-foreground";
  return (
    <>
      <Header title="새 작업" sub={where || undefined} back={back} />
      <div className="grid min-h-0 flex-1 content-start gap-4 overflow-y-auto p-4">
        <label className={field}>
          무엇을 시킬까요?
          <textarea
            autoFocus
            rows={5}
            className="resize-none rounded-lg border bg-transparent px-3 py-2.5 text-[16px] leading-relaxed text-foreground outline-none select-text focus:border-ring"
            placeholder="예: 로그인 화면에서 비밀번호 오류 문구를 고쳐 줘"
            value={text}
            onChange={(e) => setText(e.target.value)}
          />
        </label>
        <div className={field}>
          프로젝트
          <Select value={repo ?? ""} onValueChange={setPicked}>
            <SelectTrigger className="h-11! w-full text-[15px] text-foreground" aria-label="프로젝트">
              <SelectValue />
            </SelectTrigger>
            <SelectContent className="max-h-[50vh]">
              {recent.map((r) => (
                <SelectItem key={r.id} value={r.id} className="min-h-11 text-[15px]">
                  {r.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <button className="flex min-h-9 w-fit items-center gap-1 text-[13px] text-muted-foreground" aria-expanded={advanced} onClick={() => setAdvanced(!advanced)}>
          <CaretDownIcon className={cn("size-3.5 transition-transform", !advanced && "-rotate-90")} /> 고급
        </button>
        {advanced && (
          <>
            <label className={field}>
              이름
              <input className="h-11 rounded-lg border bg-transparent px-3 text-[15px] text-foreground outline-none select-text focus:border-ring" value={title} onChange={(e) => setName(e.target.value)} />
            </label>
            <div className={field}>
              시작 브랜치
              <Select value={base} onValueChange={setBase} disabled={!branches}>
                <SelectTrigger className="h-11! w-full text-[15px] text-foreground" aria-label="시작 브랜치">
                  <SelectValue placeholder="불러오는 중…" />
                </SelectTrigger>
                <SelectContent className="max-h-[50vh]">
                  {[...(branches?.remote ?? []), ...(branches?.local ?? [])].map((b) => (
                    <SelectItem key={b} value={b} className="min-h-11 text-[15px]">
                      {b}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </>
        )}
      </div>
      <div className="grid shrink-0 gap-2 border-t p-3 pb-[max(0.75rem,var(--thm-safe-bottom))]">
        {branch && base && (
          <p className="truncate text-[12px] text-muted-foreground">
            {base}에서 새 브랜치 {branch}
          </p>
        )}
        <button className="flex h-12 items-center justify-center gap-2 rounded-lg bg-primary text-[15px] font-medium text-primary-foreground disabled:opacity-40" disabled={!ok} onClick={() => void submit()}>
          {busy ? "만드는 중…" : "시키기"}
        </button>
      </div>
    </>
  );
}

function Section({ title, icon, count, action, children }: { title: string; icon?: React.ReactNode; count?: number; action?: React.ReactNode; children: React.ReactNode }) {
  return (
    <section className="pt-3">
      <h2 className="flex items-center gap-2 px-4 pb-1 text-[14px] font-semibold text-foreground">
        {icon}
        {title}
        {count !== undefined && <span className="text-[12px] font-normal tabular-nums text-muted-foreground">{count}</span>}
        {action && <span className="ml-auto">{action}</span>}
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
  // 제목은 누르고 온 프로젝트 이름. 기본 워크트리는 어느 프로젝트나 `main` 이라 둘째 줄에 둔다
  const project = w ? repos.find((r) => r.id === w.repo)?.name : undefined;
  const title = wsTitle(ws, worktrees);
  const sub = useWhere(project ? [title, w && !sameName(title, w.branch) && w.branch].filter(Boolean).join(" · ") : "") || undefined;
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
      <Header title={project ?? title} sub={sub} back={back} right={menu} />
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
          // 에이전트는 목록에서 보던 이름(하던 일)으로 부른다
          const task = s?.agent ? agentTask(s) : "";
          const name = tab?.title || task || sessionLabel(s);
          const place = [tab?.title && (task || sessionLabel(s)), split.length > 1 && `칸 ${split.indexOf(id) + 1}/${split.length}`, insideWorktree(s?.cwd, ws)].filter(Boolean).join(" · ");
          const note =
            s?.state.state === "exited"
              ? "끝남"
              : busy
                ? `팀원 ${busy.labels[TEAM_NAME_LABEL] || sessionLabel(busy)} 작업 중`
                : s?.agent && agentStatus(s.agent) === "agents"
                  ? agentsText(s.agent)
                  : plainLine(s?.agent?.last_assistant_message || s?.agent?.prompt || "") || place;
          return (
            <div key={id}>
              <Row onClick={() => go({ kind: "term", ws, session: id })}>
                {s?.agent ? <StatusIndicator status={mates.length ? statusOf([s, ...mates]) : agentStatus(s.agent)} /> : <span className="size-3 shrink-0" />}
                {s?.agent ? <AgentIcon kind={s.agent.kind} className="size-4" /> : <TerminalWindowIcon className="size-4 shrink-0 text-muted-foreground" />}
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[14px]">{name}</div>
                  {note && <div className="truncate text-[11px] text-muted-foreground">{note}</div>}
                  <BackgroundChip agent={s?.agent} text className="flex max-w-full gap-1 text-[11px] text-muted-foreground" />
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

/** 기준 브랜치보다 앞선 커밋과 파일. 옛 데몬이면 null 로 남는다 */
function useCompare(ws: WorkspaceId): BranchCompare | null {
  const host = useModel().services.host;
  const ok = useDaemonSupports(host, COMPARE_PROTOCOL_MINOR);
  const [compare, setCompare] = useState<BranchCompare | null>(null);
  useEffect(() => {
    if (!ok) return;
    let alive = true;
    const read = () =>
      document.visibilityState === "visible" &&
      void host.git.compare(ws).then(
        (c) => alive && setCompare(c),
        () => undefined,
      );
    read();
    const t = window.setInterval(read, 10_000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [host, ws, ok]);
  return compare;
}

/** 워크트리 화면 맨 위: 바뀐 것. 커밋한 일도 센다 (에이전트가 커밋까지 했는데 "없음"이면 일을 안 한 것으로 보인다) */
function ChangesRow({ ws, onClick }: { ws: WorkspaceId; onClick: () => void }) {
  const status = useStatus(ws);
  const compare = useCompare(ws);
  const n = status?.files.length ?? 0;
  const parts = [compare?.ahead && `커밋 ${compare.ahead}개`, n && `커밋 안 한 파일 ${n}개`].filter(Boolean);
  return (
    <Row className="mt-1" onClick={onClick}>
      <span className="size-3 shrink-0" />
      <GitDiffIcon className="size-4 shrink-0 text-muted-foreground" />
      <span className="min-w-0 flex-1 truncate text-[14px]">변경</span>
      <span className="text-[12px] text-muted-foreground">{parts.length ? parts.join(" · ") : status ? "없음" : ""}</span>
      <CaretRightIcon className="size-4 text-muted-foreground" />
    </Row>
  );
}

/** 바뀐 파일 목록: 커밋하지 않은 것과, 기준 브랜치에서 갈라진 뒤 커밋한 것. 누르면 diff 를 본다. 커밋 · 되돌리기는 데스크톱에서 하거나 에이전트에게 시킨다 */
function ChangesScreen({ ws, go, back, menu }: { ws: WorkspaceId; go: (s: Screen) => void; back: () => void; menu: React.ReactNode }) {
  const host = useModel().services.host;
  const place = useWhere(useApp((s) => placeText(ws, s.worktrees, s.repos)));
  const status = useStatus(ws);
  const compare = useCompare(ws);
  const now = useNow();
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
  const row = (path: string, kind: ChangeKind, count: LineCount | undefined, doc: Partial<DocSpec>) => {
    const dir = path.slice(0, -baseName(path).length - 1);
    return (
      <Row key={path} onClick={() => go({ kind: "doc", ws, doc: { kind: "diff", file: path, ...doc } })}>
        <span className={cn("w-4 shrink-0 text-center font-mono text-[12px]", TONE[kind])}>{LETTER[kind]}</span>
        <div className="min-w-0 flex-1">
          <div className="truncate text-[14px]">{baseName(path)}</div>
          {dir && <div className="truncate text-[11px] text-muted-foreground">{dir}</div>}
        </div>
        <LineCountBadge count={count} />
        <CaretRightIcon className="size-4 shrink-0 text-muted-foreground" />
      </Row>
    );
  };
  const list = (title: string, files: FileChange[], staged: boolean) =>
    files.length > 0 && (
      <Section title={title} count={files.length}>
        {files.map((f) => row(f.path, (staged ? f.staged : f.unstaged)!, counts.get(`${staged}:${f.path}`), { staged: staged ? "1" : "0" }))}
      </Section>
    );
  return (
    <>
      <Header title="변경" sub={place} back={back} right={menu} />
      <div className="min-h-0 flex-1 overflow-y-auto pb-[var(--thm-safe-bottom)]">
        {!files.length && !compare?.ahead && <p className="p-6 text-center text-[13px] text-muted-foreground">{status ? "바뀐 파일이 없어요" : "불러오는 중…"}</p>}
        {list("스테이지됨", files.filter((f) => f.staged), true)}
        {list("커밋 안 한 변경", files.filter((f) => f.unstaged && f.unstaged !== "untracked"), false)}
        {list("커밋 안 한 새 파일", files.filter((f) => f.unstaged === "untracked"), false)}
        {!!compare?.ahead && (
          <>
            <Section title={`커밋 (${compare.base}에 없는 것)`} count={compare.ahead}>
              {compare.commits.map((c) => (
                <div key={c.id} className="flex items-baseline gap-2.5 px-5 py-1.5 text-[14px]">
                  <span className="min-w-0 flex-1 break-words">{c.title}</span>
                  <span className="shrink-0 text-[12px] text-muted-foreground">{agoText(c.at, now)}</span>
                </div>
              ))}
              {compare.ahead > compare.commits.length && <p className="px-5 py-1.5 text-[13px] text-muted-foreground">외 {compare.ahead - compare.commits.length}개</p>}
            </Section>
            <Section title="커밋한 파일" count={compare.files.length}>
              {compare.files.map((f) => row(f.path, f.kind, { path: f.path, staged: false, added: f.added, removed: f.removed }, { committed: "1" }))}
            </Section>
          </>
        )}
      </div>
    </>
  );
}

/** diff · 파일 하나 (데스크톱 문서 칸과 같은 화면). 데스크톱에는 칸을 만들지 않는다 */
function DocScreen({ ws, doc, go, swap, back, menu }: { ws: WorkspaceId; doc: DocSpec; go: (s: Screen) => void; swap: (s: Screen) => void; back: () => void; menu: React.ReactNode }) {
  const model = useModel();
  const host = model.services.host;
  const place = useWhere(useApp((s) => placeText(ws, s.worktrees, s.repos)));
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
      <DropdownMenuItem onSelect={home}>모든 프로젝트</DropdownMenuItem>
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
  const place = useWhere(useApp((st) => placeText(ws, st.worktrees, st.repos)));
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
  const place = useWhere(useApp((st) => placeText(ws, st.worktrees, st.repos)));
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
  // 에이전트에게는 메시지를 쓰는 칸이라 대화 입력창처럼 Enter 가 줄바꿈이다. 셸에서는 명령 한 줄이라 Enter 로 실행한다
  const multi = !!s?.agent && usesTouchKeyboard();
  const sendLine = () => {
    setLine("");
    if (!s?.agent) return c.sendText(line + "\r");
    // 글과 Enter 를 한 번에 보내면 에이전트가 Enter 까지 붙여 넣은 글로 읽는다. 여러 줄은 붙여넣기로 감싸고, 받아 그린 뒤에 Enter 를 친다
    const many = line.includes("\n");
    c.sendText(many ? `\x1b[200~${line}\x1b[201~` : line);
    window.setTimeout(() => c.sendText("\r"), many ? 500 : 80);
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
      {s?.state.state === "exited" && (
        <div className="flex shrink-0 items-center gap-2 border-t bg-card px-3 py-2 text-[13px]">
          <span className="min-w-0 flex-1 text-muted-foreground">끝남</span>
          {resumeLine(s) && (
            <button
              className="h-10 rounded-lg bg-primary px-4 font-medium text-primary-foreground active:opacity-80"
              onClick={() => void model.resumeEnded(session).then((id) => id !== null && swap({ kind: "term", ws, session: id }), model.fail)}
            >
              대화 이어 가기
            </button>
          )}
        </div>
      )}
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
          className="flex items-end gap-1.5 px-2 pb-2"
          onSubmit={(e) => {
            e.preventDefault();
            sendLine();
          }}
        >
          {multi ? (
            <textarea
              rows={1}
              className="field-sizing-content max-h-32 min-h-10 min-w-0 flex-1 resize-none rounded-lg border bg-background px-3 py-2 text-[16px] leading-[22px] outline-none focus:border-ring"
              placeholder="메시지 입력"
              value={line}
              enterKeyHint="enter"
              onChange={(e) => setLine(e.target.value)}
            />
          ) : (
            <input
              className="h-10 min-w-0 flex-1 rounded-lg border bg-background px-3 text-[16px] outline-none focus:border-ring"
              placeholder="명령이나 메시지 입력"
              value={line}
              enterKeyHint="send"
              onChange={(e) => setLine(e.target.value)}
            />
          )}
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

/** 데몬이 이 기기를 확인하지 못했을 때: 계정을 맞추고 다시 확인하게 한다. 예전 접속 주소(토큰)도 받는다 */
export function PairScreen({ onToken }: { onToken: (token: string) => void }) {
  const [text, setText] = useState("");
  const token = text.match(/token=([0-9a-f]{16,})/)?.[1] ?? (/^[0-9a-f]{16,}$/.test(text.trim()) ? text.trim() : null);
  return (
    <div className="flex min-h-dvh flex-col items-center justify-center gap-4 bg-background p-6 text-foreground">
      <h1 className="text-xl font-semibold">thuminal</h1>
      <p className="max-w-sm text-center text-[14px] leading-6 text-muted-foreground">
        이 컴퓨터가 지금 쓰는 기기를 확인하지 못했어요. 두 기기가 같은 Tailscale 계정으로 로그인돼 있는지 확인해 주세요.
      </p>
      <button className="h-11 w-full max-w-sm rounded-lg bg-primary text-[14px] font-medium text-primary-foreground" onClick={() => location.reload()}>
        다시 확인
      </button>
      <details className="w-full max-w-sm text-[13px] text-muted-foreground">
        <summary className="flex min-h-11 cursor-pointer items-center justify-center">예전 접속 주소로 연결</summary>
        <div className="flex flex-col gap-2 pt-1">
          <input
            className="h-11 w-full rounded-lg border bg-card px-3 text-[14px] text-foreground outline-none focus:border-ring"
            placeholder="http://100.x.y.z:6780/#token=…"
            aria-label="예전 접속 주소"
            value={text}
            onChange={(e) => setText(e.target.value)}
          />
          <button disabled={!token} className="h-11 w-full rounded-lg border text-[14px] font-medium text-foreground disabled:opacity-40" onClick={() => token && onToken(token)}>
            연결
          </button>
        </div>
      </details>
    </div>
  );
}
