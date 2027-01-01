// 워크스페이스 한 곳을 그린다: 탭 줄 + 지금 탭의 칸 트리.
//
// - 터미널 그림판(렌더러)은 화면 면(메인, 플로팅 패널)마다 하나다. 면 안의 칸들이 그 그림판 하나에 그려진다.
// - 칸 트리는 데몬 배치를 그대로 그린다. 구분선을 끄는 동안만 크기를 여기서 들고 있다가 놓을 때 데몬에 보낸다.
// - 칸이 둘 이상이면 칸마다 머리 줄이 생긴다. 머리 줄을 끌어 칸을 옮기고, 탭을 끌어 칸으로 넣는다.

import {
  ArrowsInSimpleIcon,
  ArrowsOutSimpleIcon,
  BellSimpleRingingIcon,
  FileTextIcon,
  GlobeIcon,
  GitDiffIcon,
  SquareSplitHorizontalIcon,
  SquareSplitVerticalIcon,
  TerminalWindowIcon,
  XIcon,
} from "@phosphor-icons/react";
import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react";
import { useStore } from "zustand";

import { isWorktreeWorkspace, type Pane, type PaneNode, type Renderer, type SessionId, type SessionInfo, type Tab, type WorkspaceId } from "@thuminal/term-core";

import { pageStore } from "./browser-state";
import { BrowserPane } from "./BrowserPane";
import { AgentIcon } from "./agent-icons";
import { resumeLine } from "./agents";
import { Button } from "./components/ui/button";
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuShortcut, ContextMenuTrigger } from "./components/ui/context-menu";
import { beginDrag, useDrag } from "./dnd";
import { activeTab, dropRect, panesOf } from "./layout";
import { cn } from "./lib/utils";
import { keyLabel } from "./platform";
import { NewTabMenu } from "./NewTabMenu";
import { type AppModel, FLOATING_WORKSPACE, teamView, teammatesOf, useApp, useModel } from "./store";
import { rendererOptions } from "./terminal-font";
import { agentStatus, needsYou, statusOf } from "./agent-status";
import { StatusIndicator } from "./Sidebar";
import { GalleryButton } from "./ImagePanel";
import { AgentViewButton, mateColor, mateName, TeamTerminal, useLeaderForcedTerminal, useTeammates } from "./TeamPanel";
import { SizeTakenOverlay } from "./size-overlay";
import { SessionPorts } from "./ports-ui";
import { type DocActions, type DocSpec, DocView } from "./viewers";
import { shortcutLabel } from "./shortcuts";
import { paneTitle, tabTitle } from "./tab-title";

type Surface = "main" | "floating";

/** failed: 이 브라우저에서 그림판을 만들지 못했다 (WebGL2 가 없다) */
export const RendererContext = createContext<{ renderer: Renderer | null; surface: Surface; failed?: boolean }>({ renderer: null, surface: "main" });

/** 그림판을 만든다. 만들지 못하면 null: 터미널만 못 그리고 나머지 화면(대화 · 파일 · 설정)은 그대로 쓴다 */
export function createRenderer(model: AppModel, el: HTMLElement, font: Parameters<typeof rendererOptions>[0], fontSize: number): Renderer | null {
  try {
    return model.services.renderer(el, rendererOptions(font, fontSize));
  } catch (e) {
    console.error("[thuminal]", e);
    return null;
  }
}

export function NoRenderer() {
  return (
    <div className="absolute inset-0 grid place-items-center p-4 text-center text-sm text-muted-foreground" role="alert">
      이 브라우저에서는 WebGL2를 쓸 수 없어 터미널을 그리지 못해요. 브라우저 설정에서 하드웨어 가속을 켜거나 다른 브라우저로 열어 주세요.
    </div>
  );
}

/** 터미널 그림판 하나를 띄우고 그 안에 children 을 그린다. children 의 칸 자리는 모두 이 면 안에 있어야 한다 */
export function TerminalSurface({ surface, className, children }: { surface: Surface; className?: string; children: React.ReactNode }) {
  // 그림판은 창 하나의 것이다. 메인 면이 다른 호스트로 바뀌어도 그대로 둔다
  const model = useModel().root;
  const ref = useRef<HTMLDivElement>(null);
  const [renderer, setRenderer] = useState<Renderer | null>(null);
  const [failed, setFailed] = useState(false);
  // 글꼴이 바뀌면 렌더러를 새로 만든다 (칸 크기를 새 글꼴로 다시 잰다. 터미널 칸은 새 렌더러에 다시 붙는다)
  const font = useApp((s) => s.terminalFont);
  const fontSize = useApp((s) => model.terminalFontSize(s));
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
      r.dispose();
    };
  }, [model, font, fontSize]);
  return (
    <div ref={ref} className={cn("relative min-h-0 min-w-0", className)}>
      <RendererContext.Provider value={{ renderer, surface, failed }}>{children}</RendererContext.Provider>
    </div>
  );
}

/** 탭에서 가장 급한 에이전트 상태 (에이전트가 없으면 null) */
function tabAgent(tab: Tab, sessions: Record<number, SessionInfo>) {
  const list = panesOf(tab.root).flatMap((p) => (p.type === "terminal" && sessions[p.session]?.agent ? [sessions[p.session]] : []));
  // 팀원이 일하는 중이면 리더 탭도 그렇게 보인다 (팀원은 칸이 없어 탭 목록에 안 나온다)
  const mates = list.flatMap((s) => teammatesOf(sessions, s.id));
  return list.length ? statusOf([...list, ...mates]) : null;
}

/** 탭 앞 아이콘. 안 읽은 알림이 있으면 상태 아이콘 대신 종을 보여 준다. 묻거나 오류로 끝난 것은 종에 가리지 않는다 */
function TabIcon({ ws, tab, agent, panes, terms }: { ws: WorkspaceId; tab: Tab; agent: ReturnType<typeof tabAgent>; panes: Pane[]; terms: SessionId[] }) {
  const model = useModel();
  const unread = useApp((s) => model.unreadTab(ws, tab, s));
  if (unread && !needsYou(agent)) {
    return (
      <span className="flex shrink-0 items-center text-amber-500" title="새 알림">
        <BellSimpleRingingIcon weight="fill" className="size-3" />
      </span>
    );
  }
  if (agent) {
    return (
      <SessionPorts sessions={terms}>
        <StatusIndicator status={agent} className="size-2.5" />
      </SessionPorts>
    );
  }
  if (panes[0]?.type === "terminal") {
    return (
      <SessionPorts sessions={terms} marked>
        <TerminalWindowIcon className="size-3.5 shrink-0" />
      </SessionPorts>
    );
  }
  if (panes[0]?.type === "doc") {
    const kind = panes[0].doc.kind;
    return kind === "browser" ? (
      <GlobeIcon className="size-3.5 shrink-0" />
    ) : kind === "diff" ? (
      <GitDiffIcon className="size-3.5 shrink-0" />
    ) : (
      <FileTextIcon className="size-3.5 shrink-0" />
    );
  }
  return null;
}

/** 탭 줄. windowDrag 면 빈 곳을 끌어 앱 창을 옮긴다 (메인 제목 줄) */
export function TabBar({ ws, className, windowDrag, children }: { ws: WorkspaceId; className?: string; windowDrag?: boolean; children?: React.ReactNode }) {
  const drag = windowDrag ? { "data-tauri-drag-region": true } : {};
  const model = useModel();
  const layout = useApp((s) => s.layouts[ws]);
  const sessions = useApp((s) => s.sessions);
  const pages = useStore(pageStore);
  const drop = useDrag((d) => (d.target?.kind === "tabbar" && d.target.workspace === ws ? d.target.index : null));
  const [renaming, setRenaming] = useState<number | null>(null);
  const tabs = layout?.tabs ?? [];
  const active = activeTab(layout);

  return (
    <div className={cn("relative flex min-w-0 items-center gap-0.5", className)} data-drop-tabbar={ws} {...drag}>
      {tabs.map((t, i) => {
        const agent = tabAgent(t, sessions);
        const panes = panesOf(t.root);
        const terms = panes.flatMap((p) => (p.type === "terminal" ? [p.session] : []));
        const exited = panes.every((p) => p.type === "terminal" && sessions[p.session]?.state.state === "exited");
        const isActive = t.id === active?.id;
        const title = tabTitle(t, sessions, pages, model.hostKey);
        return (
          <ContextMenu key={t.id}>
            <ContextMenuTrigger asChild>
              <div
                data-tab-index={i}
                className={cn(
                  "group relative flex h-7 max-w-52 min-w-0 shrink cursor-default items-center gap-1.5 rounded-md pr-1 pl-2 text-xs text-muted-foreground transition-colors",
                  isActive ? "bg-accent text-foreground shadow-xs" : "hover:bg-accent/50 hover:text-foreground",
                  exited && "opacity-60",
                )}
                title={title}
                onPointerDown={(e) => {
                  if ((e.target as HTMLElement).closest("button,input")) return;
                  // 탭은 뗄 때 바꾼다. 누르자마자 바꾸면 지금 보이는 탭의 칸으로 끌어 넣을 수 없다
                  beginDrag(e, model, { kind: "tab", tab: t.id, workspace: ws, title, panes: panes.map((p) => p.id) }, () => model.selectTab(t.id));
                }}
                onDoubleClick={() => setRenaming(t.id)}
                // 가운데 버튼(휠 클릭)으로 닫는다. 누를 때 막아야 자동 스크롤이 시작되지 않는다
                onMouseDown={(e) => e.button === 1 && e.preventDefault()}
                onAuxClick={(e) => {
                  if (e.button !== 1) return;
                  e.preventDefault();
                  model.closeTab(t.id);
                }}
              >
                <span className="text-[10px] tabular-nums text-muted-foreground/70">{i + 1}</span>
                <TabIcon ws={ws} tab={t} agent={agent} panes={panes} terms={terms} />
                {renaming === t.id ? (
                  <input
                    autoFocus
                    className="h-5 w-28 rounded border bg-background px-1 text-xs outline-none"
                    defaultValue={t.title ?? ""}
                    placeholder={title}
                    onKeyDown={(e) => {
                      e.stopPropagation();
                      if (e.key === "Enter") {
                        model.renameTab(t.id, e.currentTarget.value);
                        setRenaming(null);
                      } else if (e.key === "Escape") setRenaming(null);
                    }}
                    onBlur={() => setRenaming(null)}
                  />
                ) : (
                  <span className="min-w-0 truncate">{title}</span>
                )}
                {panes.length > 1 && <span className="rounded bg-foreground/10 px-1 text-[10px] tabular-nums">{panes.length}</span>}
                <button
                  className="flex size-4 shrink-0 items-center justify-center rounded opacity-0 group-hover:opacity-100 focus-visible:opacity-100 hover:bg-foreground/10"
                  aria-label={`${title} 탭 닫기`}
                  onClick={(e) => {
                    e.stopPropagation();
                    model.closeTab(t.id);
                  }}
                >
                  <XIcon className="size-3" />
                </button>
                {drop === i && <span className="absolute top-1 bottom-1 -left-[2px] w-0.5 rounded-full bg-drop" />}
              </div>
            </ContextMenuTrigger>
            <ContextMenuContent className="w-56">
              <ContextMenuItem onSelect={() => void model.split("right", { by: "id", value: t.focused })}>
                오른쪽에 나누기
                <ContextMenuShortcut>{shortcutLabel("splitRight")}</ContextMenuShortcut>
              </ContextMenuItem>
              <ContextMenuItem onSelect={() => void model.split("down", { by: "id", value: t.focused })}>
                아래에 나누기
                <ContextMenuShortcut>{shortcutLabel("splitDown")}</ContextMenuShortcut>
              </ContextMenuItem>
              {model.services.host.browser && (
                <ContextMenuItem onSelect={() => void model.splitBrowser("right", { by: "id", value: t.focused })}>오른쪽에 브라우저 열기</ContextMenuItem>
              )}
              <ContextMenuItem
                onSelect={() => void model.op({ op: "equalize", tab: { by: "id", value: t.id } })}
                disabled={panes.length < 2}
              >
                칸 크기 똑같이
              </ContextMenuItem>
              <ContextMenuSeparator />
              <ContextMenuItem onSelect={() => setRenaming(t.id)}>탭 이름 바꾸기</ContextMenuItem>
              <ContextMenuItem onSelect={() => void navigator.clipboard.writeText(`t${t.id}`).catch(() => undefined)}>
                탭 id 복사 <span className="ml-auto font-mono text-xs text-muted-foreground">t{t.id}</span>
              </ContextMenuItem>
              <ContextMenuSeparator />
              <ContextMenuItem variant="destructive" onSelect={() => model.closeTab(t.id)}>
                탭 닫기
                <ContextMenuShortcut>{panes.length > 1 ? "" : shortcutLabel("closeCurrent")}</ContextMenuShortcut>
              </ContextMenuItem>
              <ContextMenuItem variant="destructive" disabled={tabs.length < 2} onSelect={() => model.closeOtherTabs(t.id)}>
                다른 탭 닫기
              </ContextMenuItem>
            </ContextMenuContent>
          </ContextMenu>
        );
      })}
      {drop === tabs.length && <span className="h-5 w-0.5 rounded-full bg-drop" />}
      <NewTabMenu ws={ws} />
      <div className="h-full min-w-4 flex-1" {...drag} />
      {children}
    </div>
  );
}

/** 탭이 없는 워크스페이스 (메인 면, 플로팅 모두): 새 터미널 · claude 띄우기 */
export function EmptyWorkspace({ ws }: { ws: WorkspaceId }) {
  const model = useModel();
  const floating = ws === FLOATING_WORKSPACE;
  return (
    <div className="grid h-full place-content-center gap-3 text-center text-muted-foreground">
      <TerminalWindowIcon className="mx-auto size-8 opacity-50" />
      <p>{isWorktreeWorkspace(ws) ? "이 워크트리에 열린 터미널이 없어요." : "열린 터미널이 없어요."}</p>
      <div className="flex justify-center gap-2">
        <Button size="sm" variant="outline" onClick={() => void model.newTab(ws)}>
          새 터미널 ({shortcutLabel("newTab")})
        </Button>
        <Button size="sm" variant="outline" onClick={() => void model.newTab(ws, "claude")}>
          claude 실행
        </Button>
      </div>
      <p className="text-2xs">
        {shortcutLabel("splitRight")} 오른쪽에 나누기 · {shortcutLabel("splitDown")} 아래에 나누기 · {shortcutLabel("floating")} {floating ? "플로팅 닫기" : "플로팅"}
      </p>
    </div>
  );
}

/** 워크스페이스의 지금 탭 (칸 트리). 탭이 없으면 empty 를 그린다 */
export function WorkspaceView({ ws, empty }: { ws: WorkspaceId; empty: React.ReactNode }) {
  const tab = useApp((s) => activeTab(s.layouts[ws]));
  const { renderer } = useContext(RendererContext);
  // 칸이 옮겨지거나 맞바뀌면 크기는 그대로여도 그림판 자리를 다시 재야 한다
  const shape = tab ? JSON.stringify([tab.id, tab.root, tab.zoomed]) : "";
  useLayoutEffect(() => {
    renderer?.layout();
  }, [renderer, shape]);
  if (!tab) return <>{empty}</>;
  const zoomed = tab.zoomed !== null ? panesOf(tab.root).find((p) => p.id === tab.zoomed) : undefined;
  const multi = panesOf(tab.root).length > 1;
  return (
    <div className="absolute inset-0 flex">
      {zoomed ? (
        <PaneView ws={ws} tab={tab} pane={zoomed} header={multi} />
      ) : (
        <NodeView ws={ws} tab={tab} node={tab.root} path={[]} header={multi} />
      )}
    </div>
  );
}

function NodeView({ ws, tab, node, path, header }: { ws: WorkspaceId; tab: Tab; node: PaneNode; path: number[]; header: boolean }) {
  if (node.type === "pane") return <PaneView ws={ws} tab={tab} pane={node.pane} header={header} />;
  return <SplitView ws={ws} tab={tab} node={node} path={path} header={header} />;
}

function SplitView({
  ws,
  tab,
  node,
  path,
  header,
}: {
  ws: WorkspaceId;
  tab: Tab;
  node: Extract<PaneNode, { type: "split" }>;
  path: number[];
  header: boolean;
}) {
  const model = useModel();
  const { renderer } = useContext(RendererContext);
  const ref = useRef<HTMLDivElement>(null);
  const [live, setLive] = useState<number[] | null>(null);
  const sizes = live ?? node.sizes;
  const row = node.axis === "row";
  // 데몬이 새 크기를 보내오면 끄는 동안 들고 있던 값을 버린다
  const key = node.sizes.join(",");
  useEffect(() => setLive(null), [key]);

  const startResize = (i: number, e: React.PointerEvent) => {
    e.preventDefault();
    const box = ref.current!.getBoundingClientRect();
    const total = row ? box.width : box.height;
    const start = row ? e.clientX : e.clientY;
    const base = [...sizes];
    // 칸이 50px 보다 작아지지 않게 한다
    const min = Math.min(0.45, 50 / total);
    let last = base;
    const move = (ev: PointerEvent) => {
      const d = ((row ? ev.clientX : ev.clientY) - start) / total;
      const pair = base[i] + base[i + 1];
      const a = Math.min(pair - min, Math.max(min, base[i] + d));
      last = base.map((v, j) => (j === i ? a : j === i + 1 ? pair - a : v));
      setLive(last);
      renderer?.layout();
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      document.body.style.cursor = "";
      void model.op({ op: "set_sizes", tab: tab.id, path, sizes: last });
    };
    document.body.style.cursor = row ? "col-resize" : "row-resize";
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  return (
    <div ref={ref} className={cn("flex min-h-0 min-w-0 flex-1", row ? "flex-row" : "flex-col")}>
      {node.children.map((child, i) => (
        <div key={i} className="contents">
          {i > 0 && (
            // 칸 사이 선: 3px, 글자색 45% 를 터미널 바탕에 섞은 색 (테두리 토큰은 어두운 터미널 바탕 위에서 거의 사라졌다)
            <div
              className={cn(
                "group relative z-[7] shrink-0 bg-[color-mix(in_oklab,var(--terminal-foreground)_45%,var(--terminal-background))]",
                row ? "w-[3px] cursor-col-resize" : "h-[3px] cursor-row-resize",
              )}
              onPointerDown={(e) => startResize(i - 1, e)}
              onDoubleClick={() => {
                const pair = sizes[i - 1] + sizes[i];
                void model.op({ op: "set_sizes", tab: tab.id, path, sizes: sizes.map((v, j) => (j === i - 1 || j === i ? pair / 2 : v)) });
              }}
            >
              {/* 잡기 쉬운 자리: 선 양쪽 2px 더 */}
              <div className={cn("absolute", row ? "inset-y-0 -left-[2px] w-[7px]" : "inset-x-0 -top-[2px] h-[7px]")} />
              <div className={cn("absolute inset-0 bg-ring/0 transition-colors group-hover:bg-ring/60")} />
            </div>
          )}
          <div className="flex min-h-0 min-w-0" style={{ flex: `${sizes[i]} 1 0` }}>
            <NodeView ws={ws} tab={tab} node={child} path={[...path, i]} header={header} />
          </div>
        </div>
      ))}
    </div>
  );
}

function PaneView({ ws, tab, pane, header }: { ws: WorkspaceId; tab: Tab; pane: Pane; header: boolean }) {
  const model = useModel();
  const focused = tab.focused === pane.id;
  // 브라우저 칸 제목은 페이지 제목을 따라간다
  const pages = useStore(pageStore);
  const title = useApp((s) => paneTitle(pane, s.sessions, pages, model.hostKey));
  const session = useApp((s) => (pane.type === "terminal" ? s.sessions[pane.session] : undefined));
  const drop = useDrag((d) => (d.target?.kind === "pane" && d.target.pane === pane.id ? d.target.side : null));
  const dragging = useDrag((d) => d.source?.kind === "pane" && d.source.pane === pane.id);
  const mates = useTeammates(pane.type === "terminal" ? pane.session : -1);
  const team = useApp((s) => (pane.type === "terminal" ? teamView(s, pane.session) : null));
  // 띄운 팀원이 키보드를 가져갔으면 그 팝업이 초록 테두리를 가진다 (칸은 아니다)
  const teamKeys = !!team?.keys && mates.some((m) => m.id === team.mate);
  // 팀원 원본 팝업이 열려 있는 동안 리더 칸은 원본으로 그려진다. 보기 단추가 화면과 어긋나므로 숨긴다
  const forcedTerminal = useLeaderForcedTerminal(pane.type === "terminal" ? pane.session : -1);
  // 키보드를 받는 면(메인 · 플로팅 패널)에 있을 때만 초록 테두리를 그린다
  const { surface } = useContext(RendererContext);
  const areaFocused = useApp((s) => s.focusArea === surface);
  // 머리 줄이 있으면 팀원 단추를 거기 둔다 (없으면 팀원 팝업 쪽이 칸 오른쪽 위에 띄운다)
  const id = { by: "id" as const, value: pane.id };

  return (
    <div className={cn("relative flex min-h-0 min-w-0 flex-1 flex-col", dragging && "opacity-50")}>
      {header && (
        <div
          className={cn(
            "group flex h-6 shrink-0 cursor-grab items-center gap-1.5 border-b px-2 text-[11px] active:cursor-grabbing",
            focused ? "bg-accent text-foreground" : "bg-muted/40 text-muted-foreground",
          )}
          onPointerDown={(e) => {
            if ((e.target as HTMLElement).closest("button")) return;
            if (!focused) model.focusPane(pane.id);
            beginDrag(e, model, { kind: "pane", pane: pane.id, tab: tab.id, workspace: ws, title });
          }}
        >
          {session?.agent ? (
            <SessionPorts sessions={[session.id]}>
              <StatusIndicator status={agentStatus(session.agent)} className="size-2.5" />
              <AgentIcon kind={session.agent.kind} className="size-3" />
            </SessionPorts>
          ) : (
            pane.type === "terminal" && (
              <SessionPorts sessions={[pane.session]} marked>
                <TerminalWindowIcon className="size-3 shrink-0" />
              </SessionPorts>
            )
          )}
          <span className="min-w-0 flex-1 truncate">{title}</span>
          {pane.type === "terminal" && <GalleryButton session={pane.session} />}
          {pane.type === "terminal" && !forcedTerminal && <AgentViewButton session={pane.session} />}
          {mates.length > 0 && pane.type === "terminal" && (
            <button
              className="flex h-4 items-center gap-1 rounded bg-primary/15 px-1.5 text-[10px] text-foreground hover:bg-primary/25"
              title={`팀원 ${mates.map(mateName).join(", ")}. 눌러서 목록 ${team?.open ? "닫기" : "보기"}`}
              onClick={() => model.toggleTeam(pane.session)}
            >
              {mates.map((m) => (
                <span key={m.id} className="size-1.5 rounded-full" style={{ background: mateColor(m) }} />
              ))}
              팀원 {mates.length}
            </button>
          )}
          <span className="flex items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
            <PaneButton title={`오른쪽에 나누기 (${shortcutLabel("splitRight")})`} onClick={() => void model.split("right", id)}>
              <SquareSplitHorizontalIcon />
            </PaneButton>
            <PaneButton title={`아래에 나누기 (${shortcutLabel("splitDown")})`} onClick={() => void model.split("down", id)}>
              <SquareSplitVerticalIcon />
            </PaneButton>
            <PaneButton title={`펼치기 (${shortcutLabel("zoomPane")})`} onClick={() => void model.op({ op: "zoom", target: id })}>
              {tab.zoomed === pane.id ? <ArrowsInSimpleIcon /> : <ArrowsOutSimpleIcon />}
            </PaneButton>
            <PaneButton title={`칸 닫기 (${shortcutLabel("closeCurrent")})`} onClick={() => model.closePane(pane.id)}>
              <XIcon />
            </PaneButton>
          </span>
        </div>
      )}
      <div className="relative min-h-0 min-w-0 flex-1 bg-terminal" data-drop-pane={pane.id}>
        {pane.type === "terminal" ? (
          <TeamTerminal ws={ws} tab={tab} paneId={pane.id} session={pane.session} focused={focused} header={header} />
        ) : pane.doc.kind === "browser" ? (
          <BrowserPane paneId={pane.id} url={pane.doc.url ?? "about:blank"} focused={focused} inFloating={ws === FLOATING_WORKSPACE} />
        ) : (
          <DocPane ws={ws} paneId={pane.id} doc={pane.doc as unknown as DocSpec} onFocus={() => !focused && model.focusPane(pane.id)} />
        )}
        {session?.state.state === "exited" && (
          <div className="absolute right-2 bottom-2 z-[8] flex items-center gap-2 rounded-md border bg-popover px-2.5 py-1.5 text-xs text-popover-foreground shadow-md">
            <span>
              끝남{session.state.code !== null && ` (코드 ${session.state.code})`}
            </span>
            {resumeLine(session) && (
              <Button size="xs" onClick={() => void model.resumeEnded(session.id).catch(model.fail)}>
                대화 이어 가기
              </Button>
            )}
            <Button size="xs" variant="outline" onClick={() => void model.op({ op: "close_pane", target: id })}>
              닫기
            </Button>
          </div>
        )}
        {drop && (
          <div className="pointer-events-none absolute inset-0 z-[9]">
            <div
              className="absolute flex items-center justify-center rounded border-2 border-drop/60 bg-drop/20 text-xs font-medium text-foreground transition-all duration-100"
              style={dropRect(drop)}
            >
              {drop === "center" ? "맞바꾸기" : "여기에 놓기"}
            </div>
          </div>
        )}
      </div>
      {/* 키보드를 받는 칸을 초록 테두리로 감싼다 (머리 줄이 있으면 머리 줄까지). 팀원 팝업이 키보드를 가져가면
          그 팝업이 초록을 가지므로 칸은 비운다 */}
      {focused && areaFocused && !teamKeys && <div className="pointer-events-none absolute inset-0 z-[9] border-2 border-pane-focus" />}
    </div>
  );
}

/** 터미널 오른쪽 클릭 메뉴 (Orca 와 같은 항목) */
export function TerminalMenu({ tab, paneId, session, children }: { tab: Tab; paneId: number; session: number; children: React.ReactNode }) {
  const model = useModel();
  const [selected, setSelected] = useState(false);
  const id = { by: "id" as const, value: paneId };
  const c = () => model.controller(session);
  const copyId = (text: string) => void navigator.clipboard.writeText(text).catch(() => undefined);
  return (
    <ContextMenu onOpenChange={(o) => o && setSelected(c().hasSelection())}>
      <ContextMenuTrigger asChild>
        <div className="absolute inset-0">{children}</div>
      </ContextMenuTrigger>
      <ContextMenuContent className="w-56" onCloseAutoFocus={(e) => (e.preventDefault(), c().focus())}>
        <ContextMenuItem disabled={!selected} onSelect={() => c().copySelection()}>
          복사
          <ContextMenuShortcut>{keyLabel("⌘C")}</ContextMenuShortcut>
        </ContextMenuItem>
        <ContextMenuItem
          onSelect={() =>
            void navigator.clipboard.readText().then(
              (t) => c().paste(t),
              (e) => model.fail(`클립보드를 읽지 못했어요: ${e}`),
            )
          }
        >
          붙여넣기
          <ContextMenuShortcut>{keyLabel("⌘V")}</ContextMenuShortcut>
        </ContextMenuItem>
        <ContextMenuItem onSelect={() => c().selectAll()}>모두 고르기</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={() => void model.split("right", id)}>
          오른쪽에 나누기
          <ContextMenuShortcut>{shortcutLabel("splitRight")}</ContextMenuShortcut>
        </ContextMenuItem>
        <ContextMenuItem onSelect={() => void model.split("down", id)}>
          아래에 나누기
          <ContextMenuShortcut>{shortcutLabel("splitDown")}</ContextMenuShortcut>
        </ContextMenuItem>
        {model.services.host.browser && (
          <>
            <ContextMenuItem onSelect={() => void model.splitBrowser("right", id)}>오른쪽에 브라우저 열기</ContextMenuItem>
            <ContextMenuItem onSelect={() => void model.splitBrowser("down", id)}>아래에 브라우저 열기</ContextMenuItem>
          </>
        )}
        <ContextMenuItem disabled={panesOf(tab.root).length < 2} onSelect={() => void model.op({ op: "zoom", target: id })}>
          {tab.zoomed === paneId ? "펼친 칸 접기" : "칸 펼치기"}
          <ContextMenuShortcut>{shortcutLabel("zoomPane")}</ContextMenuShortcut>
        </ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={() => c().sendText("\x0c")}>화면 지우기 (Ctrl+L)</ContextMenuItem>
        <ContextMenuItem onSelect={() => copyId(`p${paneId}`)}>
          칸 id 복사 <span className="ml-auto font-mono text-xs text-muted-foreground">p{paneId}</span>
        </ContextMenuItem>
        <ContextMenuItem onSelect={() => copyId(String(session))}>
          세션 번호 복사 <span className="ml-auto font-mono text-xs text-muted-foreground">{session}</span>
        </ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem variant="destructive" onSelect={() => model.closePane(paneId)}>
          칸 닫기
          <ContextMenuShortcut>{shortcutLabel("closeCurrent")}</ContextMenuShortcut>
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );
}

/** 칸이 그 탭의 포커스 칸인지 (팀원을 눌러도 리더 칸이 포커스가 되게 할 때 본다) */
export function isFocusedPane(model: ReturnType<typeof useModel>, ws: WorkspaceId, paneId: number) {
  return activeTab(model.get().layouts[ws])?.focused === paneId;
}

function PaneButton({ title, onClick, children }: { title: string; onClick: () => void; children: React.ReactNode }) {
  return (
    <button
      title={title}
      className="flex size-[18px] items-center justify-center rounded text-muted-foreground hover:bg-foreground/10 hover:text-foreground [&>svg]:size-3"
      onClick={onClick}
    >
      {children}
    </button>
  );
}

/** 터미널 하나를 칸 자리에 그린다. 에이전트 팀원도 이것으로 그린다 (paneId 는 리더 칸) */
export function TerminalPane({
  ws,
  paneId,
  session,
  focused,
  onActivate,
  layer = 0,
}: {
  ws: WorkspaceId;
  paneId: number;
  session: number;
  focused: boolean;
  /** 눌러서 키보드를 가져갈 때 (팀원·리더가 키보드를 주고받는다) */
  onActivate?: () => void;
  /** 다른 터미널 위에 뜨면 1 (팀원 팝업) */
  layer?: number;
}) {
  const model = useModel();
  const { renderer, surface, failed } = useContext(RendererContext);
  const ref = useRef<HTMLDivElement>(null);
  const generation = useApp((s) => s.generation);
  // 키보드를 받을 칸: 이 면이 키보드를 받고, 이 칸이 포커스 칸이고, 창이 열려 있지 않을 때
  const keyboard = useApp((s) => focused && s.focusArea === surface && s.dialog === null);
  const state = useRef({ surface, ws, onActivate });
  state.current = { surface, ws, onActivate };

  useLayoutEffect(() => {
    if (!renderer || !ref.current) return;
    const c = model.controller(session);
    c.onActivate = () => {
      const cur = state.current;
      if (model.get().focusArea !== cur.surface) model.setFocusArea(cur.surface);
      cur.onActivate?.();
      if (!isFocusedPane(model, cur.ws, paneId)) model.focusPane(paneId);
    };
    c.show(ref.current, renderer, layer);
    return () => {
      c.onActivate = null;
      c.hide();
    };
  }, [model, renderer, session, paneId, generation, layer]);

  useEffect(() => {
    const c = model.controller(session);
    if (keyboard) c.focus();
    else c.blur();
  }, [model, session, keyboard, generation]);

  // 폰(원격 접속)이나 다른 창이 세션 크기를 가져갔으면 칸을 덮는다. [세션 가져오기] 를 눌러야 이 칸 크기로 돌아온다
  const info = useApp((s) => s.sessions[session]);

  return (
    <>
      <div ref={ref} className="absolute inset-0" />
      {failed && <NoRenderer />}
      <SizeTakenOverlay c={model.controller(session)} cols={info?.cols} rows={info?.rows} />
    </>
  );
}

function DocPane({ ws, paneId, doc, onFocus }: { ws: WorkspaceId; paneId: number; doc: DocSpec; onFocus: () => void }) {
  const model = useModel();
  const status = useApp((s) => s.status[ws]);
  // git 상태가 바뀔 때마다 다시 읽는다 (store 는 내용이 달라졌을 때만 새 객체를 넣는다)
  const [generation, reread] = useReducer((n: number) => n + 1, 0);
  useEffect(reread, [status]);
  const actions = useMemo<DocActions>(
    () => ({
      update: (doc) => void model.op({ op: "update_doc", pane: { by: "id", value: paneId }, doc: { ...doc } }).catch(model.fail),
      openFile: (file, line) => model.openDoc(line ? { kind: "file", file, line: String(line) } : { kind: "file", file }),
      // ⌘⇧+클릭은 앱 안 브라우저 칸으로. 브라우저 칸을 못 띄우는 껍데기(웹)는 바깥 브라우저로 연다
      openUrl: (url, inApp) => {
        const host = model.services.host;
        if (inApp && host.browser) void model.newBrowserTab(ws, url).catch(model.fail);
        else if (host.openUrl) void host.openUrl(url).catch(model.fail);
        else window.open(url, "_blank", "noopener");
      },
      notice: model.notice,
    }),
    [model, ws, paneId],
  );
  if (ws === FLOATING_WORKSPACE) return null;
  return (
    <div className="absolute inset-0 z-[7]" onPointerDown={onFocus}>
      <DocView host={model.services.host} worktree={ws} doc={doc} generation={generation} actions={actions} />
    </div>
  );
}
