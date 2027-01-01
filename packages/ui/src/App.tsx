import { ArrowCircleUpIcon, DesktopIcon, SidebarSimpleIcon } from "@phosphor-icons/react";
import { useEffect, useMemo } from "react";

import { BrowserBase, useBrowserLayer } from "./browser-layer";
import { Button } from "./components/ui/button";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "./components/ui/tooltip";
import { hostAt, useDrag } from "./dnd";
import { panesOf } from "./layout";
import { FloatingPanel, FloatingTrigger } from "./FloatingPanel";
import { useIdleScreen } from "./gym/idle";
import { ConnectionBand, type RemoteConnection } from "./connection-band";
import { cn } from "./lib/utils";
import { actionFor, comboOf, recordingShortcut, shortcutLabel } from "./shortcuts";
import { Dialogs } from "./overlays";
import { RightPanel } from "./RightPanel";
import { useTicketBoard } from "./tickets/board";
import { TicketsScreen } from "./tickets/TicketsScreen";
import type { Services } from "./services";
import { SettingsDialog } from "./Settings";
import { Sidebar } from "./Sidebar";
import { AppModel, HOST_STATE_LABEL, hostStateIsError, ModelContext, OTHER_WORKSPACE, useApp, useModel } from "./store";
import { Toasts } from "./Toasts";
import { EmptyWorkspace, TabBar, TerminalSurface, WorkspaceView } from "./Workspace";
import "./styles.css";

/** conn: 웹 화면이면 데몬 연결 상태 (끊기면 띠를 띄운다) */
export function App({ services, conn }: { services: Services; conn?: RemoteConnection }) {
  const model = useMemo(() => new AppModel(services), [services]);
  useEffect(() => {
    void model.start();
    return () => model.stop();
  }, [model]);
  return (
    <ModelContext.Provider value={model}>
      <TooltipProvider delayDuration={400}>
        <Shell conn={conn} />
      </TooltipProvider>
    </ModelContext.Provider>
  );
}

/**
 * 앱 단축키. 터미널 입력보다 먼저 받는다 (걸린 키는 터미널로 가지 않는다).
 * 키는 사용자가 설정창에서 바꿀 수 있다 (`shortcuts.ts`). 기본값은 Orca 와 같다.
 * `model` 은 root 다. 칸·탭을 다루는 것은 키보드가 가 있는 호스트 모델(`focusedModel`)로, 창 전체 일은 root 로 보낸다
 */
function useShortcuts(root: AppModel) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (recordingShortcut) return;
      const model = root.focusedModel();
      const s = model.get();
      // 브라우저 칸이 포커스면 Orca 와 같이 ⌘[ ] 뒤로·앞으로, ⌘R 새로 고침, ⌘L 주소 칸 (바꿀 수 없다)
      const combo = comboOf(e)?.combo;
      if (!s.dialog && model.currentBrowser() !== null) {
        const cmd = combo === "⌘[" ? "back" : combo === "⌘]" ? "forward" : combo === "⌘R" ? "reload" : combo === "⌘L" ? "address" : null;
        if (cmd) {
          e.preventDefault();
          e.stopPropagation();
          return model.browserCommand(cmd);
        }
      }
      const hit = actionFor(e);
      if (!hit || (s.dialog && !hit.action.inDialog)) return;
      // false 를 돌려준 동작은 키를 그대로 흘려보낸다
      if (runAction(root, model, hit.action.id, hit.digit) === false) return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [root]);
}

/** 단축키 동작을 한다. 할 수 없으면 false */
function runAction(root: AppModel, model: AppModel, id: string, digit: number): boolean | void {
  const s = model.get();
  // ⌘+ ⌘- ⌘0 : 터미널에 포커스가 있으면 터미널 글자 크기, 아니면 앱 화면 배율 (웹은 브라우저 확대에 맡긴다)
  const zoom = (dir: 1 | -1 | 0) => {
    if (document.activeElement?.classList.contains("thm-input")) return root.zoomTerminal(dir);
    // 대화 보기 입력창이면 대화 글자 크기 (그 칸이 든 호스트 것이 아니라 창 전체 설정이다)
    if (document.activeElement?.closest("[data-chat-view]")) return root.zoomChat(dir);
    return root.zoomUi(dir);
  };
  switch (id) {
    case "worktreeN":
      // 사이드바 순서로 n 번째 워크트리 (원격 컴퓨터 것도)
      return root.selectWorktreeIndex(digit - 1);
    case "prevWorktree":
      return root.selectNearWorktree(-1);
    case "nextWorktree":
      return root.selectNearWorktree(1);
    case "historyBack":
      return root.goHistory(-1);
    case "historyForward":
      return root.goHistory(1);
    case "jump":
      return root.setDialog({ kind: "jump" });
    case "newWorktree": {
      const repo = s.worktrees.find((w) => w.path === s.active)?.repo ?? s.repos[0]?.id;
      if (!repo) return false;
      return model.setDialog({ kind: "new-worktree", repo });
    }
    case "toggleSidebar":
      return root.toggleSidebar();
    case "toggleRight":
      return model.toggleRight();
    case "filesPanel":
      return model.setPanel("files");
    case "changesPanel":
      return model.setPanel("changes");
    case "searchPanel":
      return model.setPanel("search");
    case "openMarkdown":
      // 지금 워크트리의 Markdown 파일(또는 전체 경로) 열기 (Orca 와 같다)
      return model.setDialog({ kind: "open-markdown" });
    case "floating":
      return void root.toggleFloating();
    case "floatingMax":
      return void root.toggleFloating(true);
    case "clipboard":
      // 데몬이 옛 버전이면 없는 기능이다
      if (!s.clipboard) return false;
      return root.setDialog({ kind: "clipboard" });
    case "settings":
      return root.setDialog({ kind: "settings" });
    case "tabN":
      // 지금 워크스페이스의 n 번째 탭
      return model.selectTabIndex(digit - 1);
    case "prevTab":
      return model.selectNearTab(-1);
    case "nextTab":
      return model.selectNearTab(1);
    case "newTab":
      return void model.newTab();
    case "newAgentTab":
      // 찾은 에이전트 중 첫째 (보통 claude)
      return void model.newTab(undefined, s.agents[0] ?? "claude");
    case "newBrowserTab":
      return void model.newBrowserTab();
    case "closeCurrent":
      return void model.closeCurrent();
    case "toggleAgentView":
      return model.toggleAgentView();
    case "splitRight":
      return void model.split("right");
    case "splitDown":
      return void model.split("down");
    case "zoomPane":
      return model.zoom();
    case "equalize":
      return model.equalize();
    case "prevPane":
      return model.focusCycle(-1);
    case "nextPane":
      return model.focusCycle(1);
    case "focusLeft":
      return model.focusDir("left");
    case "focusRight":
      return model.focusDir("right");
    case "focusUp":
      return model.focusDir("up");
    case "focusDown":
      return model.focusDir("down");
    case "resizeLeft":
      return model.resizeBy(-0.05, "row");
    case "resizeRight":
      return model.resizeBy(0.05, "row");
    case "resizeUp":
      return model.resizeBy(-0.05, "column");
    case "resizeDown":
      return model.resizeBy(0.05, "column");
    case "zoomIn":
      return zoom(1);
    case "zoomOut":
      return zoom(-1);
    case "zoomReset":
      return zoom(0);
  }
  return false;
}

/** 운영체제에서 파일을 터미널 칸에 끌어 놓으면 경로를 셸에 맞게 감싸 붙여 넣는다. 원격 칸이면 그 컴퓨터로 보낸다.
 * 파일 보내기 창(`data-drop-files` 에 받을 기기)에 놓아도 보낸다 */
function useFileDrop(root: AppModel) {
  useEffect(() => {
    const quote = (p: string) => (/^[\w@%+=:,./-]+$/.test(p) ? p : `'${p.replace(/'/g, "'\\''")}'`);
    return root.services.host.onFileDrop?.((paths, x, y) => {
      const at = document.elementFromPoint(x, y);
      const to = at?.closest<HTMLElement>("[data-drop-files]");
      if (to) return void root.sendFiles(paths, to.dataset.dropFiles ?? "", to.dataset.dropFolder || null);
      const el = at?.closest<HTMLElement>("[data-drop-pane]");
      if (!el) return;
      const model = root.hostModel(hostAt(el));
      if (!model) return;
      if (model.services.host.isRemote) {
        const { remoteHosts, transfers } = root.get();
        const peer = transfers?.peers.find((p) => p.node === remoteHosts.find((h) => h.id === model.services.host.hostId)?.node);
        if (!peer || peer.outdated) return root.notice("그 컴퓨터로 파일을 보낼 수 없어요. 두 컴퓨터의 thuminal을 업데이트해 주세요");
        root.notice(`${peer.name}의 다운로드 폴더로 보내요`);
        return void root.sendFiles(paths, peer.node);
      }
      // 대화 보기 칸이면 입력창에 넣는다 (그림은 붙이고 나머지는 경로). PTY 에 바로 넣으면 대화 보기에 보이지 않는다
      const composer = at?.closest("[data-chat-view]")?.querySelector("[data-chat-composer]");
      if (composer) return void composer.dispatchEvent(new CustomEvent("thuminal-drop-paths", { detail: paths }));
      const id = Number(el.dataset.dropPane);
      const pane = Object.values(model.get().layouts)
        .flatMap((l) => l.tabs)
        .flatMap((t) => panesOf(t.root))
        .find((p) => p.id === id);
      if (pane?.type !== "terminal") return;
      // 팀원 팝업의 터미널 위에 놓았으면 그 팀원에게 넣고 키보드도 그 팀원에게 준다
      const onMate = Number(at?.closest<HTMLElement>("[data-drop-session]")?.dataset.dropSession);
      const session = onMate && model.get().sessions[onMate] ? onMate : pane.session;
      const c = model.controller(session);
      c.paste(`${paths.map(quote).join(" ")} `);
      model.focusPane(pane.id);
      if (session !== pane.session) model.teamKeys(pane.session, true);
      c.focus();
    });
  }, [root]);
}

function Shell({ conn }: { conn?: RemoteConnection }) {
  const model = useModel();
  // 화면 보호기 키 듣기를 앱 단축키보다 먼저 건다 (떠 있는 동안 키를 먼저 가져간다)
  const idleScreen = useIdleScreen(model);
  useShortcuts(model);
  useFileDrop(model);
  useBrowserLayer(model.services.host.browser);
  const under = !!model.services.host.browser;
  const floating = useApp((s) => s.floating.open);
  const sidebarOpen = useApp((s) => s.sidebarOpen);
  // 메인 면과 오른쪽 사이드바는 고른 호스트 모델로 그린다 (지운 원격이면 로컬)
  const activeHost = useApp((s) => s.activeHost);
  useApp((s) => s.remoteHosts);
  const main = model.hostModel(activeHost) ?? model;

  // 메인 층과 그 위에 뜨는 것(플로팅 패널, 버튼, 알림)을 나눠 둔다. 브라우저 칸을 밑에 깔면 메인 층만 플로팅 패널 칸 자리를 잘라 낸다 (browser-layer.tsx)
  return (
    <>
      <div className="relative isolate flex h-full" data-browser-level="main">
        {under && <BrowserBase />}
        {sidebarOpen && <Sidebar />}
        <div className="relative flex min-w-0 flex-1">
          <ModelContext.Provider value={main}>
            <MainArea conn={conn} />
          </ModelContext.Provider>
          {/* 티켓은 오른쪽 사이드바 자리에 선다 (둘 중 하나만 보인다). 크게 보면 메인 면을 덮는다 */}
          <TicketsScreen />
        </div>
      </div>
      {floating && <FloatingPanel />}
      <FloatingTrigger />
      <Dialogs />
      <SettingsDialog />
      <DragGhost />
      {idleScreen}
      <Toasts>
        <UpdateProgressCard />
      </Toasts>
    </>
  );
}

/** 메인 면(탭 줄 + 칸) 과 오른쪽 사이드바. 고른 호스트 모델 안에서 그린다 */
function MainArea({ conn }: { conn?: RemoteConnection }) {
  const model = useModel();
  const active = useApp((s) => s.active);
  const panel = useApp((s) => s.panel);
  const changes = useApp((s) => s.status[s.active]?.files.length ?? 0);
  const inWorktree = active !== OTHER_WORKSPACE;
  const tickets = useTicketBoard((s) => s.open);
  return (
    <>
      <main
        className="flex min-w-0 flex-1 flex-col bg-background"
        data-host={model.hostKey}
        onPointerDownCapture={() => model.get().focusArea !== "main" && model.setFocusArea("main")}
      >
        <div className="flex h-10 shrink-0 items-center border-b pr-2 pl-2" data-tauri-drag-region>
          <TabBar ws={active} windowDrag className="h-full flex-1">
            {inWorktree && (
              <PanelButton on={!!panel && !tickets} label={`오른쪽 사이드바: 파일, 변경, 검색 (${shortcutLabel("toggleRight")})`} onClick={() => model.toggleRight()}>
                {changes > 0 && <span className="text-[10px] tabular-nums">{changes}</span>}
                <SidebarSimpleIcon className="-scale-x-100" />
              </PanelButton>
            )}
          </TabBar>
        </div>
        <ScreenBand />
        {!model.isRoot && <HostBand />}
        {conn && <ConnectionBand conn={conn} />}
        <TerminalSurface surface="main" className="flex-1">
          <WorkspaceView ws={active} empty={<EmptyWorkspace ws={active} />} />
        </TerminalSurface>
      </main>
      {panel && inWorktree && !tickets && <RightPanel />}
    </>
  );
}

/** 다른 컴퓨터가 이 컴퓨터 화면을 보고 있는 동안 떠 있는 띠. 언제든 여기서 끊는다 */
function ScreenBand() {
  const model = useModel();
  const watchers = useApp((s) => s.screenWatchers);
  if (!watchers.length) return null;
  const names = [...new Set(watchers.map((w) => w.name))].join(", ");
  return (
    <div role="status" className="flex h-8 shrink-0 items-center gap-2 border-b bg-agent-attention/15 px-3 text-xs">
      <DesktopIcon className="size-3.5 shrink-0" />
      <span className="min-w-0 flex-1 truncate">{names}에서 이 컴퓨터를 제어하고 있어요</span>
      <Button variant="outline" size="sm" className="h-6 px-2 text-xs" onClick={() => void model.root.services.host.remote?.kickScreen().catch(model.fail)}>
        끊기
      </Button>
    </div>
  );
}

/** 메인 면이 원격 컴퓨터인데 붙어 있지 않으면 위에 띠를 띄운다. 다시 붙으면 터미널은 저장본으로 다시 그린다 */
function HostBand() {
  const model = useModel();
  const host = useApp((s) => s.remoteHosts.find((h) => h.id === model.hostKey));
  if (!host || host.state === "connected") return null;
  const error = hostStateIsError(host.state);
  return (
    <div className={cn("flex h-8 shrink-0 items-center gap-2 border-b px-3 text-xs", error ? "bg-destructive/10 text-destructive" : "bg-muted/60 text-muted-foreground")}>
      <span className="min-w-0 flex-1 truncate">
        {host.name}: {HOST_STATE_LABEL[host.state]}
        {host.error && ` (${host.error})`}
        {host.state === "disconnected" && host.retryInMs !== null && ` · ${Math.ceil(host.retryInMs / 1000)}초 뒤 다시 연결`}
      </span>
      {error ? (
        <Button size="xs" variant="outline" onClick={() => model.setDialog({ kind: "settings", section: "hosts" })}>
          설정에서 다시 등록
        </Button>
      ) : (
        <Button size="xs" variant="outline" onClick={() => void model.root.services.host.hosts?.reconnect(model.hostKey).catch(model.fail)}>
          다시 연결
        </Button>
      )}
    </div>
  );
}

function PanelButton({ on, label, onClick, children }: { on: boolean; label: string; onClick: () => void; children: React.ReactNode }) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button variant="ghost" size="xs" className={cn("h-7 gap-1 text-muted-foreground", on && "bg-accent text-foreground")} onClick={onClick}>
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

const mb = (n: number) => (n / 1024 / 1024).toFixed(1);

/** 업데이트를 설치하는 동안 오른쪽 아래에 띄우는 진행. 앱이 다시 시작될 때까지 남는다 (취소는 없다) */
function UpdateProgressCard() {
  const updating = useApp((s) => s.updating);
  if (!updating) return null;
  const p = updating.progress;
  const ratio = p?.phase === "install" ? 1 : p?.phase === "download" && p.total ? Math.min(1, p.downloaded / p.total) : null;
  const status =
    p === null
      ? "내려받을 준비 중이에요"
      : p.phase === "download" && updating.asked
        ? "다른 컴퓨터에서 부탁해 내려받고 있어요"
      : p.phase === "install"
        ? "설치하고 있어요. 곧 앱이 다시 시작돼요"
        : p.total
          ? `내려받는 중 · ${mb(p.downloaded)} / ${mb(p.total)} MB`
          : `내려받는 중 · ${mb(p.downloaded)} MB`;
  return (
    <div data-browser-cover className="pointer-events-auto flex flex-col gap-2 rounded-lg border bg-popover px-3 py-2.5 text-xs text-popover-foreground shadow-lg">
      <div className="flex items-center gap-1.5">
        <ArrowCircleUpIcon className="size-4 shrink-0 text-primary" />
        <span className="min-w-0 flex-1 truncate font-medium">thuminal {updating.version} 업데이트</span>
        {ratio !== null && <span className="tabular-nums text-muted-foreground">{Math.round(ratio * 100)}%</span>}
      </div>
      <div className="h-1.5 overflow-hidden rounded-full bg-muted">
        {ratio === null ? (
          <div className="h-full w-1/3 animate-pulse rounded-full bg-primary/70" />
        ) : (
          <div className="h-full rounded-full bg-primary transition-[width] duration-150" style={{ width: `${ratio * 100}%` }} />
        )}
      </div>
      <span className="text-muted-foreground tabular-nums">{status}</span>
    </div>
  );
}

/** 끄는 동안 손가락 옆에 따라다니는 이름표 */
function DragGhost() {
  const source = useDrag((d) => d.source);
  const x = useDrag((d) => d.x);
  const y = useDrag((d) => d.y);
  const hasTarget = useDrag((d) => d.target !== null);
  if (!source) return null;
  return (
    <div
      className={cn(
        "pointer-events-none fixed z-[60] max-w-60 truncate rounded-md border bg-popover px-2 py-1 text-xs text-popover-foreground shadow-lg",
        !hasTarget && "opacity-70",
      )}
      style={{ left: x + 12, top: y + 12 }}
    >
      {{ tab: "탭: ", pane: "칸: ", project: "프로젝트: " }[source.kind]}
      {source.title}
    </div>
  );
}
