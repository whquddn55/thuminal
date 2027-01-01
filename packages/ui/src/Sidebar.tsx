// 왼쪽 사이드바: 워크스페이스(프로젝트 묶음) → 프로젝트(저장소) → 워크트리 카드. 카드 모양은 Orca 를 따른다.
//
// 워크스페이스가 기본 하나뿐이고 원격 컴퓨터도 없으면 머리를 감춰 프로젝트만 늘어놓는다 (묶음을 쓰지 않는 사람에게는 전과 같다).
// 원격 컴퓨터마다 그 이름의 고정 워크스페이스가 내 워크스페이스들 아래에 하나씩 붙고, 그 컴퓨터의 프로젝트는 모두 그 안에만 든다
// (그 칸은 그 호스트 모델로 감싸 그린다. 옮기기·끌어 넣기·이름 고치기는 막는다).
//
// 카드 = 왼쪽 상태 칸(16px) + 제목 줄(13px) + 브랜치 줄(11px) + 에이전트 줄(터미널마다 하나).
// 고른 카드는 전경색을 옅게 덮고 1px 테두리를 둔다 (styles.css 의 [data-card-active]).

import {
  ArrowCircleUpIcon,
  ArrowUpIcon,
  BellIcon,
  DesktopIcon,
  BellSimpleRingingIcon,
  CaretDownIcon,
  ChatCircleDotsIcon,
  DotsThreeIcon,
  DownloadSimpleIcon,
  FolderPlusIcon,
  ClipboardTextIcon,
  GearSixIcon,
  GitForkIcon,
  MagnifyingGlassIcon,
  PlusIcon,
  PushPinIcon,
  TicketIcon,
  SquaresFourIcon,
  StackPlusIcon,
  TerminalWindowIcon,
  WarningCircleIcon,
} from "@phosphor-icons/react";
import { useEffect, useMemo, useReducer, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";

import {
  type AgentInfo,
  DEFAULT_GROUP,
  isWorktreeWorkspace,
  type RemoteHost,
  type RepoGroup,
  type RepoInfo,
  type SessionId,
  type SessionInfo,
  type Tab,
  type WorkspaceId,
  type WorktreeGroup,
  type WorktreeInfo,
} from "@thuminal/term-core";

import { Button } from "./components/ui/button";
import { AgentIcon } from "./agent-icons";
import { agentsText, agentStatus, backgroundOf, needsYou, type Status, STATUS_LABEL, statusOf, taskLabels, waitsForAgents } from "./agent-status";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuShortcut,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
  ContextMenuTrigger,
} from "./components/ui/context-menu";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "./components/ui/dropdown-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "./components/ui/tooltip";
import { beginDrag, useDrag } from "./dnd";
import { agentLabel, sameName } from "./agent-title";
import { NoticeButton } from "./NoticeLog";
import { GroupSection } from "./GroupSection";
import { groupKey, NEW_GROUP_NAME, normalizeGroups } from "./groups";
import { sessionsOf } from "./layout";
import { descendantsOf, lineageCounts, lineageKey, loadCollapsed, toggleCollapsed, worktreeForest } from "./lineage";
import { cn } from "./lib/utils";
import { IS_MAC, keyLabel, primaryMod } from "./platform";
import { RepoMark } from "./repo-icon";
import { SessionPorts, WorktreePorts } from "./ports-ui";
import { ResourceButton } from "./ResourceManager";
import { useDaemonSupports } from "./file-features";
import { TICKETS_PROTOCOL_MINOR } from "@thuminal/term-core";

import { TransferButton } from "./transfer/Transfers";
import { closeTickets, openTickets, useTicketBoard } from "./tickets/board";
import { type AppModel, type AppState, canOpenScreen, canUpdateHost, FLOATING_WORKSPACE, HOST_STATE_LABEL, ModelContext, OTHER_WORKSPACE, teammatesOf, useApp, useModel, worktreeTitle } from "./store";
import { shortcutLabel } from "./shortcuts";
import { arrangeWorktrees, effectiveGroup, groupColorVar, groupFoldKey } from "./worktree-groups";

function copy(text: string) {
  void navigator.clipboard.writeText(text).catch(() => undefined);
}

/** 30초마다 다시 그린다 (상대 시간, 출력 중 표시) */
function useNow(ms = 30_000) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), ms);
    return () => window.clearInterval(t);
  }, [ms]);
  return now;
}

function ago(t: number, now: number): string {
  const s = Math.max(0, (now - t) / 1000);
  if (s < 60) return "방금";
  if (s < 3600) return `${Math.floor(s / 60)}분`;
  if (s < 86400) return `${Math.floor(s / 3600)}시간`;
  return `${Math.floor(s / 86400)}일`;
}

/** 칸에 보이는 세션에 그 세션들의 팀원을 더한다 (팀원은 칸이 없어 목록에 안 나오므로 상태 계산에만 쓴다) */
function withTeams(sessions: SessionInfo[], all: Record<number, SessionInfo>): SessionInfo[] {
  const mates = sessions.flatMap((s) => teammatesOf(all, s.id));
  return mates.length ? [...sessions, ...mates] : sessions;
}

export function StatusIndicator({ status, className }: { status: Status; className?: string }) {
  const s = status;
  return (
    <span className={cn("inline-flex size-3 shrink-0 items-center justify-center", className)} title={STATUS_LABEL[s]}>
      {s === "working" ? (
        <span className="thm-spinner block size-2 rounded-full border-2 border-agent-working border-t-transparent" />
      ) : s === "agents" ? (
        // 답은 왔고(가운데 초록) 서브에이전트가 이어서 일한다(도는 고리)
        <span className="relative flex size-2.5 items-center justify-center">
          <span className="thm-spinner absolute inset-0 rounded-full border-[1.5px] border-agent-working border-t-transparent" />
          <span className="block size-1 rounded-full bg-agent-done" />
        </span>
      ) : s === "background" ? (
        // 답은 끝났고(초록 점) 뒤에서 명령이 돈다(멈춘 고리). 움직이면 아직 답하는 중처럼 보인다
        <span className="flex size-2.5 items-center justify-center rounded-full border border-agent-done">
          <span className="block size-1.5 rounded-full bg-agent-done" />
        </span>
      ) : s === "attention" ? (
        <ChatCircleDotsIcon weight="fill" className="size-3 text-agent-attention" />
      ) : s === "error" || s === "failed" ? (
        <WarningCircleIcon weight="fill" className="size-3 text-agent-failed" />
      ) : (
        <span
          className={cn(
            "block size-2.5 rounded-full",
            s === "done" && "border border-agent-working bg-agent-done",
            s === "interrupted" && "border border-agent-failed bg-muted-foreground/60",
            // 밝은 테마의 흰 바탕에서도 보이게 테두리를 둔다
            (s === "ready" || s === "active") && "border border-muted-foreground bg-white",
            s === "inactive" && "bg-neutral-500/40",
          )}
        />
      )}
    </span>
  );
}

/** 뒤에서 도는 명령(개발 서버 등) 수. 상태 점은 답이 끝났는지만 말하고, 무엇이 남아 도는지는 이것이 말한다 */
export function BackgroundChip({ agent, className, text = false }: { agent: AgentInfo | null | undefined; className?: string; text?: boolean }) {
  const { commands } = backgroundOf(agent);
  if (!commands.length) return null;
  const what = taskLabels(commands);
  const title = `백그라운드 명령 ${commands.length}개 실행 중${what ? `\n${commands.flatMap((t) => (t.label ? [t.label] : [])).join("\n")}` : ""}`;
  return (
    <span className={cn("inline-flex min-w-0 shrink-0 items-center gap-0.5 tabular-nums", className)} title={title}>
      <TerminalWindowIcon className="size-3 shrink-0" />
      {text ? <span className="truncate">{`백그라운드 실행 ${commands.length}개${what ? ` · ${what}` : ""}`}</span> : commands.length}
    </span>
  );
}

/** 지금 작업 중인 저장소의 티켓 보드를 연다. 새 데몬이 아닐 때는 감춘다 */
function SidebarTicketsButton() {
  const model = useModel();
  const repos = useApp((s) => s.repos);
  const worktrees = useApp((s) => s.worktrees);
  const active = useApp((s) => s.active);
  const ok = useDaemonSupports(model.services.host, TICKETS_PROTOCOL_MINOR);
  const repo = worktrees.find((w) => w.path === active)?.repo ?? worktrees[0]?.repo ?? null;
  const target = repo ? repos.find((r) => r.id === repo) : null;
  const open = useTicketBoard((s) => s.open);
  if (ok !== true || !target) return null;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button variant="ghost" size="icon-sm" className={cn("size-7 text-muted-foreground", open && "bg-sidebar-accent text-foreground")} aria-label="티켓" aria-pressed={open} onClick={() => (open ? closeTickets() : openTickets(model, target))}>
          <TicketIcon className="size-4" />
        </Button>
      </TooltipTrigger>
      <TooltipContent>{open ? "티켓 닫기" : "티켓"}</TooltipContent>
    </Tooltip>
  );
}

export function Sidebar() {
  // 사이드바는 로컬(root) 모델로 그린다. 원격 칸만 그 호스트 모델로 감싼다
  const model = useModel();
  const repos = useApp((s) => s.repos);
  const worktrees = useApp((s) => s.worktrees);
  const savedGroups = useApp((s) => s.groups);
  const update = useApp((s) => s.update);
  const clipboard = useApp((s) => s.clipboard !== null);
  const groups = useMemo(() => normalizeGroups(savedGroups, repos), [savedGroups, repos]);
  const width = useApp((s) => s.sidebarWidth);
  const hasOther = useApp((s) => (s.layouts[OTHER_WORKSPACE]?.tabs.length ?? 0) > 0);
  // 접은 묶음(저장소, 고정, 기타)과 접은 하위 워크트리(`lineage:<경로>`). 다시 켜도 남는다
  const [collapsed, setCollapsed] = useState<Set<string>>(loadCollapsed);
  const pinned = worktrees.filter((w) => w.pinned);

  const toggle = (key: string) => setCollapsed(toggleCollapsed(collapsed, key));
  // 이름을 고치는 워크스페이스 (막 만든 것 포함)
  const [renamingGroup, setRenamingGroup] = useState<string | null>(null);
  const remoteHosts = useApp((s) => s.remoteHosts);
  const repoById = new Map(repos.map((r) => [r.id, r]));
  const unreadTabs = useUnreadTabs();
  const scrollRef = useRef<HTMLDivElement>(null);
  const [unreadHidden, setUnreadHidden] = useState(false);
  // 안 읽음 묶음이 스크롤 위로 완전히 사라졌으면 위로 가라는 화살표를 띄운다 (sticky 로 공간을 차지하지 않는다)
  const checkUnreadHidden = () => {
    const scroller = scrollRef.current;
    if (!scroller) {
      setUnreadHidden(false);
      return;
    }
    const section = scroller.querySelector<HTMLElement>("[data-unread-group]");
    if (!section) {
      setUnreadHidden(false);
      return;
    }
    setUnreadHidden(section.getBoundingClientRect().bottom <= scroller.getBoundingClientRect().top + 2);
  };
  useEffect(() => {
    checkUnreadHidden();
  }, [unreadTabs.length, collapsed, width, repos.length, remoteHosts.length, update]);
  const jumpToUnread = () => scrollRef.current?.scrollTo({ top: 0, behavior: "smooth" });

  /** 새 워크스페이스를 만들고(프로젝트 `move` 를 옮겨 넣고) 바로 이름을 고치게 한다 */
  const newGroup = async (move: string[] = []) => {
    const id = await model.createGroup(NEW_GROUP_NAME, move);
    if (!id) return;
    if (collapsed.has(groupKey(id))) toggle(groupKey(id));
    setRenamingGroup(id);
  };

  const projects = (g: RepoGroup) =>
    g.repos.flatMap((id, index) => {
      const r = repoById.get(id);
      return r ? [<ProjectGroup key={r.id} r={r} group={g.id} index={index} groups={groups} collapsed={collapsed} onToggle={toggle} onNewGroup={newGroup} />] : [];
    });

  return (
    <aside className="relative flex min-h-0 shrink-0 flex-col border-r border-sidebar-border bg-sidebar text-sidebar-foreground" style={{ width }}>
      {/* 창 단추(신호등) 자리를 비운 머리. 끌어서 창을 옮긴다. macOS 밖은 OS 제목 표시줄이 따로 있어 비우지 않는다 */}
      <div className={cn("flex h-10 shrink-0 items-center justify-end gap-0.5 pr-2", IS_MAC ? "pl-20" : "pl-2")} data-tauri-drag-region>
        <SidebarTicketsButton />
        <NoticeButton />
        <Tooltip>
          <TooltipTrigger asChild>
            <Button variant="ghost" size="icon-sm" className="size-7 text-muted-foreground" aria-label="워크트리로 가기" onClick={() => model.setDialog({ kind: "jump" })}>
              <MagnifyingGlassIcon className="size-4" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>워크트리로 가기 ({shortcutLabel("jump")})</TooltipContent>
        </Tooltip>
      </div>
      <div className="flex h-7 shrink-0 items-center gap-1 pr-2 pl-3">
        <span className="flex-1 text-2xs font-semibold uppercase tracking-wide text-muted-foreground">프로젝트</span>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button variant="ghost" size="icon-xs" className="text-muted-foreground" aria-label="워크스페이스 만들기" onClick={() => void newGroup()}>
              <StackPlusIcon className="size-3.5" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>워크스페이스 만들기</TooltipContent>
        </Tooltip>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button variant="ghost" size="icon-xs" className="text-muted-foreground" aria-label="프로젝트 추가" onClick={() => void model.addProject()}>
              <FolderPlusIcon className="size-3.5" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>프로젝트 추가</TooltipContent>
        </Tooltip>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button variant="ghost" size="icon-xs" className="text-muted-foreground" aria-label="Orca에서 가져오기" onClick={() => model.setDialog({ kind: "import-orca" })}>
              <DownloadSimpleIcon className="size-3.5" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>Orca에서 가져오기</TooltipContent>
        </Tooltip>
      </div>

      <div className="relative min-h-0 flex-1">
        <div ref={scrollRef} onScroll={checkUnreadHidden} className="h-full min-h-0 overflow-y-auto overflow-x-hidden pr-1 pb-2 pl-1 thm-scroll" data-host="">
        <UnreadGroup localName={groups.find((g) => g.id === DEFAULT_GROUP)?.name ?? ""} tabs={unreadTabs} />
        {pinned.length > 0 && (
          <Group label="고정" icon={<PushPinIcon className="size-3" />} collapsed={collapsed.has("@pinned")} onToggle={() => toggle("@pinned")}>
            {pinned.map((w) => (
              <WorktreeCard key={`pin:${w.path}`} w={w} />
            ))}
          </Group>
        )}
        {groups.map((g, gi) => (
              <GroupSection
                key={g.id}
                id={g.id}
                name={g.name}
                count={g.repos.filter((id) => repoById.has(id)).length}
                collapsed={collapsed.has(groupKey(g.id))}
                onToggle={() => toggle(groupKey(g.id))}
                renaming={renamingGroup === g.id}
                onStartRename={() => setRenamingGroup(g.id)}
                onRename={(name) => {
                  setRenamingGroup(null);
                  if (name !== null && name.trim() && name.trim() !== g.name) model.renameGroup(g.id, name);
                }}
                menu={
                  <>
                    <DropdownMenuItem onSelect={() => setRenamingGroup(g.id)}>이름 바꾸기</DropdownMenuItem>
                    <DropdownMenuItem disabled={gi === 0} onSelect={() => model.shiftGroup(g.id, -1)}>
                      위로 옮기기
                    </DropdownMenuItem>
                    <DropdownMenuItem disabled={gi === groups.length - 1} onSelect={() => model.shiftGroup(g.id, 1)}>
                      아래로 옮기기
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem variant="destructive" disabled={g.id === DEFAULT_GROUP} onSelect={() => model.deleteGroup(g.id)}>
                      {g.id === DEFAULT_GROUP ? "기본 워크스페이스는 지울 수 없어요" : "지우기 (프로젝트는 기본으로)"}
                    </DropdownMenuItem>
                  </>
                }
              >
                {projects(g)}
              </GroupSection>
            ))}
        {remoteHosts.map((h) => {
          const m = model.hostModel(h.id);
          return m ? (
            <ModelContext.Provider key={h.id} value={m}>
              <RemoteHostSection host={h} collapsed={collapsed} onToggle={toggle} />
            </ModelContext.Provider>
          ) : null;
        })}
        {(hasOther || repos.length === 0) && (
          <Group label="기타" icon={<TerminalWindowIcon className="size-3.5" />} collapsed={collapsed.has("@other")} onToggle={() => toggle("@other")}>
            <WorkspaceCard ws={OTHER_WORKSPACE} title="워크트리 밖 터미널" subtitle="홈 폴더 등" />
          </Group>
        )}
        {repos.length === 0 && (
          <button
            className="mx-2 mt-3 flex w-[calc(100%-1rem)] flex-col items-center gap-1 rounded-lg border border-dashed border-sidebar-border px-3 py-4 text-muted-foreground hover:bg-sidebar-accent"
            onClick={() => void model.addProject()}
          >
            <FolderPlusIcon className="size-5" />
            <span className="text-foreground">프로젝트 폴더 추가</span>
            <small className="text-2xs">git 저장소, 또는 저장소들이 든 폴더</small>
          </button>
        )}
        {repos.length === 0 && (
          <button className="mx-2 mt-2 w-[calc(100%-1rem)] rounded-md px-3 py-1.5 text-xs text-muted-foreground hover:bg-sidebar-accent hover:text-foreground" onClick={() => model.setDialog({ kind: "import-orca" })}>
            Orca에서 프로젝트와 claude 세션 가져오기
          </button>
        )}
        </div>
        {unreadHidden && (
          <button
            type="button"
            aria-label="위로 스크롤해 안 읽음 보기"
            title="안 읽은 알림으로 가기"
            className="absolute top-2 left-1/2 z-10 flex size-7 -translate-x-1/2 items-center justify-center rounded-full bg-orange-500 text-white shadow-[0_4px_12px_rgb(249_115_22/0.45)] ring-2 ring-sidebar transition-colors hover:bg-orange-600 focus-visible:outline-none focus-visible:ring-ring motion-safe:animate-bounce"
            onClick={jumpToUnread}
          >
            <ArrowUpIcon weight="bold" className="size-3.5" />
          </button>
        )}
      </div>

      <div className="flex h-9 shrink-0 items-center gap-0.5 border-t border-sidebar-border px-2">
        <Tooltip>
          <TooltipTrigger asChild>
            <Button variant="ghost" size="icon-sm" className="size-7 text-muted-foreground" aria-label="설정" onClick={() => model.setDialog({ kind: "settings" })}>
              <GearSixIcon className="size-4" />
            </Button>
          </TooltipTrigger>
          <TooltipContent>설정 ({shortcutLabel("settings")})</TooltipContent>
        </Tooltip>
        {clipboard && (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button variant="ghost" size="icon-sm" className="size-7 text-muted-foreground" aria-label="클립보드 기록" onClick={() => model.root.setDialog({ kind: "clipboard" })}>
                <ClipboardTextIcon className="size-4" />
              </Button>
            </TooltipTrigger>
            <TooltipContent>클립보드 기록 ({shortcutLabel("clipboard")})</TooltipContent>
          </Tooltip>
        )}
        <TransferButton />
        <ResourceButton />
        {update && (
          <Button variant="ghost" size="sm" className="ml-auto h-7 gap-1 px-2 text-xs text-primary" title={update.notes ?? undefined} onClick={() => model.confirmUpdate()}>
            <ArrowCircleUpIcon className="size-4" />
            업데이트 {update.version}
          </Button>
        )}
      </div>
      <SidebarResizer />
    </aside>
  );
}

/**
 * 원격 컴퓨터 하나의 고정 워크스페이스 (그 호스트 모델 안에서 그린다). 그 컴퓨터의 프로젝트를 그 컴퓨터 워크스페이스 차례대로
 * 모두 늘어놓는다. 접은 상태 키는 `<호스트>|` 를 붙여 내 컴퓨터 것(같은 저장소 id·경로일 수 있다)과 가른다
 */
function RemoteHostSection({ host, collapsed, onToggle }: { host: RemoteHost; collapsed: Set<string>; onToggle: (key: string) => void }) {
  const model = useModel();
  const repos = useApp((s) => s.repos);
  const savedGroups = useApp((s) => s.groups);
  const worktrees = useApp((s) => s.worktrees);
  const hasOther = useApp((s) => (s.layouts[OTHER_WORKSPACE]?.tabs.length ?? 0) > 0);
  const order = useMemo(() => normalizeGroups(savedGroups, repos).flatMap((g) => g.repos), [savedGroups, repos]);
  const prefix = `${host.id}|`;
  const mine = useMemo(() => new Set([...collapsed].filter((k) => k.startsWith(prefix)).map((k) => k.slice(prefix.length))), [collapsed, prefix]);
  const toggle = (k: string) => onToggle(prefix + k);
  const repoById = new Map(repos.map((r) => [r.id, r]));
  const pinned = worktrees.filter((w) => w.pinned);
  const key = groupKey(`host:${host.id}`);
  const updatable = useApp((s) => canUpdateHost(s, host));
  const wakeable = useApp((s) => host.state !== "connected" && !!host.node && s.wakeable.includes(host.node));
  // 이름은 그 컴퓨터 이름(그 컴퓨터의 기본 워크스페이스 이름)이라 바꾸면 그 컴퓨터와 거기 붙은 모든 화면이 같이 바뀐다
  const [renaming, setRenaming] = useState(false);
  const title = [host.address, host.daemonVersion && `thuminal ${host.daemonVersion}`, host.error, host.warning].filter(Boolean).join("\n");
  return (
    <div data-host={host.id}>
      <GroupSection
        id={`host:${host.id}`}
        name={host.name}
        // 워크트리 밖 터미널만 있어도 펼쳐 보이게 기타 칸을 하나로 센다
        count={order.length + (hasOther ? 1 : 0)}
        collapsed={collapsed.has(key)}
        onToggle={() => onToggle(key)}
        remote={{ state: host.state, title }}
        renaming={renaming}
        onStartRename={() => host.state === "connected" && setRenaming(true)}
        onRename={(name) => {
          setRenaming(false);
          if (name !== null && name.trim() && name.trim() !== host.name) model.renameGroup(DEFAULT_GROUP, name);
        }}
        empty={host.state === "connected" ? "이 컴퓨터에 등록한 프로젝트가 없어요" : `${HOST_STATE_LABEL[host.state]} · 연결되면 프로젝트가 보여요`}
        top={host.state === "connected" ? <FloatingRow /> : undefined}
        menu={
          <>
            {canOpenScreen(host) && (
              <>
                <DropdownMenuItem disabled={host.state !== "connected"} onSelect={() => void model.root.services.host.hosts?.openScreen?.(host.id).catch(model.fail)}>
                  원격 제어
                </DropdownMenuItem>
                <DropdownMenuSeparator />
              </>
            )}
            <DropdownMenuItem disabled={host.state !== "connected"} onSelect={() => setRenaming(true)}>
              이름 바꾸기
            </DropdownMenuItem>
            {wakeable && <DropdownMenuItem onSelect={() => void model.wake(host.node!, host.name)}>깨우기</DropdownMenuItem>}
            {updatable && <DropdownMenuItem onSelect={() => model.root.confirmHostUpdates([host.id])}>업데이트…</DropdownMenuItem>}
            <DropdownMenuItem onSelect={() => void model.root.services.host.hosts?.reconnect(host.id).catch(model.fail)}>다시 연결</DropdownMenuItem>
            <DropdownMenuItem onSelect={() => model.root.setDialog({ kind: "settings", section: "hosts" })}>원격 컴퓨터 설정…</DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={() => copy(host.address)}>주소 복사</DropdownMenuItem>
          </>
        }
      >
        {pinned.length > 0 && (
          <Group nested label="고정" icon={<PushPinIcon className="size-3" />} collapsed={mine.has("@pinned")} onToggle={() => toggle("@pinned")}>
            {pinned.map((w) => (
              <WorktreeCard key={`pin:${w.path}`} w={w} />
            ))}
          </Group>
        )}
        {order.map((id, index) => {
          const r = repoById.get(id);
          return r ? <ProjectGroup key={r.id} r={r} group="" index={index} groups={[]} collapsed={mine} onToggle={toggle} /> : null;
        })}
        {hasOther && (
          <Group nested label="기타" icon={<TerminalWindowIcon className="size-3.5" />} collapsed={mine.has("@other")} onToggle={() => toggle("@other")}>
            <WorkspaceCard ws={OTHER_WORKSPACE} title="워크트리 밖 터미널" subtitle="홈 폴더 등" />
          </Group>
        )}
      </GroupSection>
    </div>
  );
}

/** 모든 호스트의 안 읽은 탭 (늦게 온 차례). 어느 호스트 상태가 바뀌어도 목록이 달라질 때만 다시 그린다 */
function useUnreadTabs(): { m: AppModel; ws: WorkspaceId; tab: Tab; session: SessionId; at: number }[] {
  const root = useModel().root;
  const hosts = useApp((s) => s.remoteHosts);
  const [, bump] = useReducer((n: number) => n + 1, 0);
  const list = () =>
    root
      .models()
      .flatMap((m) => m.unreadTabs(m.get()).map((x) => ({ m, ...x })))
      .sort((a, b) => b.at - a.at);
  const key = (l: ReturnType<typeof list>) => l.map((p) => `${p.m.hostKey}|${p.ws}|${p.tab.id}|${p.session}`).join("\n");
  useEffect(() => {
    let last = key(list());
    const check = () => {
      const now = key(list());
      if (now !== last) (last = now), bump();
    };
    const offs = root.models().map((m) => m.store.subscribe(check));
    return () => offs.forEach((off) => off());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [root, hosts]);
  return list();
}

/** 안 읽음 묶음의 워크트리 카드. 기존 WorktreeCard 를 그대로 쓰고 안 읽은 탭의 세션만 그린다 */
function UnreadWorktreeCard({ ws, host }: { ws: WorkspaceId; host?: string }) {
  const worktrees = useApp((s) => s.worktrees);
  const w = worktrees.find((x) => x.path === ws);
  if (w) return <WorktreeCard w={w} host={host} unreadOnly />;
  const title = ws === FLOATING_WORKSPACE ? "플로팅 터미널" : ws === OTHER_WORKSPACE ? "워크트리 밖 터미널" : ws;
  return <WorkspaceCard ws={ws} title={title} subtitle="" host={host} unreadOnly />;
}

/** 안 읽은 탭을 맨 위에 모은다 (설정 · 알림 "안 읽음 묶음"). 프로젝트 목록과 같은 Group · WorktreeCard · AgentRow 를 그대로 쓴다 */
function UnreadGroup({ localName, tabs }: { localName: string; tabs: ReturnType<typeof useUnreadTabs> }) {
  const on = useApp((s) => s.notify.pinUnread);
  const hosts = useApp((s) => s.remoteHosts);
  if (!on || !tabs.length) return null;
  type Entry = { m: AppModel; ws: WorkspaceId; tab: Tab; session: SessionId; at: number; pkey: string; wkey: string };
  const entries: Entry[] = tabs.map((item) => {
    const state = item.m.get();
    const w = state.worktrees.find((x) => x.path === item.ws);
    return { ...item, pkey: `${item.m.hostKey}|${w ? `repo:${w.repo}` : `ws:${item.ws}`}`, wkey: `${item.m.hostKey}|${item.ws}` };
  });
  const projects: { key: string; m: AppModel; ws: WorkspaceId; host?: string; branches: { key: string; ws: WorkspaceId }[] }[] = [];
  for (const e of entries) {
    let p = projects.find((x) => x.key === e.pkey);
    if (!p) {
      // 원격 컴퓨터가 있으면 어느 컴퓨터 것인지 붙인다 (내 컴퓨터는 사이드바 머리와 같은 이름)
      const host = !hosts.length ? undefined : e.m.hostKey ? hosts.find((h) => h.id === e.m.hostKey)?.name : localName;
      p = { key: e.pkey, m: e.m, ws: e.ws, host, branches: [] };
      projects.push(p);
    }
    if (!p.branches.some((b) => b.key === e.wkey)) p.branches.push({ key: e.wkey, ws: e.ws });
  }
  // 다른 묶음과 갈리게 알림 색 테두리 · 바탕을 깔고 머리에 개수를 단다 (탭 수를 센다)
  return (
    <section data-unread-group="" className="mx-1 mt-1 mb-2 rounded-lg border border-agent-attention/50 bg-agent-attention/10">
      <div className="flex h-7 items-center gap-2 pr-2 pl-2 text-agent-attention">
        <BellIcon weight="fill" className="size-3.5 shrink-0" />
        <span className="min-w-0 flex-1 truncate text-[12px] font-semibold leading-4">안 읽음</span>
        <span className="flex h-4 min-w-4 items-center justify-center rounded-full bg-agent-attention px-1 text-[10px] leading-none font-semibold text-white tabular-nums">{tabs.length}</span>
      </div>
      <div className="flex flex-col pb-1.5">
        {projects.map((p) => {
          const state = p.m.get();
          const first = p.branches[0];
          const w = first ? state.worktrees.find((x) => x.path === first.ws) : undefined;
          const repo = w ? state.repos.find((r) => r.id === w.repo) : undefined;
          const special = p.ws === FLOATING_WORKSPACE ? "플로팅 터미널" : p.ws === OTHER_WORKSPACE ? "워크트리 밖 터미널" : p.ws.split(/[\\/]/).filter(Boolean).pop() || "워크트리";
          return (
            <ModelContext.Provider key={p.key} value={p.m}>
              <div data-host={p.m.hostKey}>
                <Group
                  static
                  nested
                  label={repo?.name ?? special}
                  title={repo?.path}
                  icon={
                    w && repo ? (
                      <RepoMark repo={w.repo} name={repo.name} />
                    ) : (
                      <span className="flex size-5 items-center justify-center text-muted-foreground">
                        {p.ws === FLOATING_WORKSPACE ? <SquaresFourIcon className="size-3.5" /> : <TerminalWindowIcon className="size-3.5" />}
                      </span>
                    )
                  }
                  count={p.branches.length}
                  collapsed={false}
                  onToggle={() => undefined}
                >
                  {p.branches.map((b) => (
                    <UnreadWorktreeCard key={b.key} ws={b.ws} host={p.host} />
                  ))}
                </Group>
              </div>
            </ModelContext.Provider>
          );
        })}
      </div>
    </section>
  );
}
/** 메인 워크트리를 맨 위로 */
const mainFirst = (list: WorktreeInfo[]) => [...list].sort((a, b) => Number(b.is_main) - Number(a.is_main));

/**
 * 프로젝트(저장소) 하나: 머리 줄 + 워크트리 카드. 머리를 끌어 다른 워크스페이스나 다른 프로젝트 위아래로 옮긴다.
 * `group`·`index` 는 든 워크스페이스와 그 안 자리 (끌어 놓기 자리로 쓴다)
 */
function ProjectGroup({
  r,
  group,
  index,
  groups,
  collapsed,
  onToggle,
  onNewGroup,
}: {
  r: RepoInfo;
  group: string;
  index: number;
  groups: RepoGroup[];
  collapsed: Set<string>;
  onToggle: (key: string) => void;
  /** 없으면(원격 컴퓨터) 워크스페이스로 옮기기 메뉴를 숨긴다 */
  onNewGroup?: (move: string[]) => void;
}) {
  const model = useModel();
  const ticketsOk = useDaemonSupports(model.services.host, TICKETS_PROTOCOL_MINOR);
  // 원격 컴퓨터 프로젝트는 그 컴퓨터 워크스페이스에 붙어 있다: 끌어 옮기기·Finder 를 막는다
  const remote = !!model.services.host.isRemote;
  const worktrees = useApp(useShallow((s: AppState) => s.worktrees.filter((w) => w.repo === r.id)));
  const creating = useApp(useShallow((s: AppState) => s.creating.filter((c) => c.repo === r.id)));
  const others = groups.filter((g) => g.id !== group);
  return (
    <Group
      nested
      label={r.name}
      title={r.path}
      icon={<RepoMark repo={r.id} name={r.name} />}
      count={worktrees.length}
      collapsed={collapsed.has(r.id)}
      onToggle={() => onToggle(r.id)}
      onNew={() => model.setDialog({ kind: "new-worktree", repo: r.id })}
      drag={remote ? undefined : { repo: r.id, group, index }}
      menu={
        <>
          <DropdownMenuItem onSelect={() => model.setDialog({ kind: "new-worktree", repo: r.id })}>새 워크트리…</DropdownMenuItem>
          {ticketsOk === true && <DropdownMenuItem onSelect={() => openTickets(model, r)}>티켓</DropdownMenuItem>}
          {onNewGroup && !remote && (
          <DropdownMenuSub>
            <DropdownMenuSubTrigger>워크스페이스로 옮기기</DropdownMenuSubTrigger>
            <DropdownMenuSubContent className="max-h-80 w-52 overflow-y-auto">
              {others.map((g) => (
                <DropdownMenuItem key={g.id} onSelect={() => model.moveProject(r.id, g.id)}>
                  <span className="truncate">{g.name}</span>
                </DropdownMenuItem>
              ))}
              {others.length > 0 && <DropdownMenuSeparator />}
              <DropdownMenuItem onSelect={() => onNewGroup([r.id])}>새 워크스페이스로…</DropdownMenuItem>
            </DropdownMenuSubContent>
          </DropdownMenuSub>
          )}
          <DropdownMenuSeparator />
          {!remote && <DropdownMenuItem onSelect={() => void model.services.host.reveal(r.path).catch(model.fail)}>Finder에서 보기</DropdownMenuItem>}
          <DropdownMenuItem onSelect={() => copy(r.path)}>경로 복사</DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => void model.removeProject(r.id)}>
            프로젝트 목록에서 빼기
          </DropdownMenuItem>
        </>
      }
    >
      <ProjectWorktrees groups={r.groups ?? []} all={worktrees} collapsed={collapsed} onToggle={onToggle} />
      {creating.map((c) => (
        <div key={c.branch} className="ml-1 flex gap-0.5 rounded-lg border border-transparent py-1.5 pr-1.5 opacity-70">
          <span className="flex size-4 items-center justify-center">
            <StatusIndicator status="working" />
          </span>
          <div className="min-w-0">
            <div className="truncate text-[13px] leading-5">{c.branch}</div>
            <div className="text-[11px] text-muted-foreground">만드는 중…</div>
          </div>
        </div>
      ))}
    </Group>
  );
}

/** 사이드바 오른쪽 경계를 끌어 폭을 바꾼다 */
function SidebarResizer() {
  const model = useModel();
  return (
    <div
      className="group absolute top-0 -right-1.5 z-10 flex h-full w-3 cursor-col-resize justify-center"
      onPointerDown={(e) => {
        const x0 = e.clientX;
        const w0 = model.get().sidebarWidth;
        const move = (ev: PointerEvent) => model.setSidebarWidth(w0 + ev.clientX - x0);
        const up = () => {
          window.removeEventListener("pointermove", move);
          window.removeEventListener("pointerup", up);
        };
        window.addEventListener("pointermove", move);
        window.addEventListener("pointerup", up);
      }}
    >
      <div className="h-full w-px transition-colors group-hover:bg-ring/50 group-active:bg-ring" />
    </div>
  );
}

/**
 * 사이드바 묶음 (저장소, 고정, 기타). 묶음 사이에 구분선을 두고, 안의 카드는 머리 줄보다 들여 그린다
 * (저장소 이름과 워크트리가 같은 단계로 보이지 않게)
 */
function Group({
  label,
  title,
  icon,
  count,
  collapsed,
  onToggle,
  onNew,
  menu,
  drag,
  nested,
  static: staticHeader,
  children,
}: {
  label: string;
  title?: string;
  icon: React.ReactNode;
  /** 머리 줄 오른쪽에 흐리게 보일 개수 (워크트리 수) */
  count?: number;
  collapsed: boolean;
  onToggle: () => void;
  onNew?: () => void;
  menu?: React.ReactNode;
  /** 프로젝트 머리면 끌어 옮길 수 있다: 저장소 id, 든 워크스페이스, 그 안 자리 */
  drag?: { repo: string; group: string; index: number };
  /** 워크스페이스 안에 든다: 스크롤하면 워크스페이스 머리 밑에 쌓여 붙는다 */
  nested?: boolean;
  /** 안 읽음 묶음처럼 접거나 끌지 않는 머리 (모양은 같은 프로젝트 머리로 둔다) */
  static?: boolean;
  children: React.ReactNode;
}) {
  const model = useModel();
  const [menuOpen, setMenuOpen] = useState(false);
  // 다른 프로젝트를 이 머리 위나 아래에 놓으려 하면 그쪽에 줄을 긋는다
  const line = useDrag((d) => (drag && d.target?.kind === "group" && d.target.line?.repo === drag.repo ? (d.target.line.after ? "after" : "before") : null));
  const dragging = useDrag((d) => !!drag && d.source?.kind === "project" && d.source.repo === drag.repo);
  return (
    <div className={cn("pt-2 pb-1 first:pt-1", dragging && "opacity-50")}>
      <div
        role={staticHeader ? undefined : "button"}
        tabIndex={staticHeader ? undefined : 0}
        title={title}
        data-drop-project={drag?.repo}
        data-group={drag?.group}
        data-index={drag?.index}
        className={cn(
          "group flex h-7 items-center gap-2 pr-1 pl-2",
          !staticHeader && "sticky z-[2] cursor-pointer bg-sidebar",
          !staticHeader && (nested ? "top-7" : "top-0"),
          line === "before" && "shadow-[inset_0_2px_0_var(--color-drop)]",
          line === "after" && "shadow-[inset_0_-2px_0_var(--color-drop)]",
        )}
        // 끌 수 있는 머리는 움직이지 않고 뗐을 때만 접고 편다 (beginDrag 가 부른다)
        onClick={staticHeader || drag ? undefined : onToggle}
        onPointerDown={staticHeader || !drag ? undefined : (e) => beginDrag(e, model, { kind: "project", repo: drag.repo, title: label }, onToggle)}
      >
        <span className="flex size-5 shrink-0 items-center justify-center text-muted-foreground">{icon}</span>
        <span className="min-w-0 flex-1 truncate text-[12px] font-semibold leading-4">{label}</span>
        {count !== undefined && (
          <span className={cn("pr-1.5 text-[11px] tabular-nums text-muted-foreground/70", !staticHeader && "group-hover:hidden", menuOpen && "hidden")}>{count}</span>
        )}
        {/* 올렸을 때만 자리를 차지한다 (안 보일 때도 자리를 잡으면 개수가 가운데로 밀린다) */}
        <span
          className={cn("hidden items-center gap-0.5 group-hover:flex", menuOpen && "flex", staticHeader && "!hidden")}
          onClick={(e) => e.stopPropagation()}
          onPointerDown={(e) => e.stopPropagation()}
        >
          {menu && (
            <DropdownMenu open={menuOpen} onOpenChange={setMenuOpen}>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="icon-xs" className="size-5 text-muted-foreground">
                  <DotsThreeIcon weight="bold" className="size-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="start" className="w-48">
                {menu}
              </DropdownMenuContent>
            </DropdownMenu>
          )}
          {onNew && (
            <Button variant="ghost" size="icon-xs" className="size-5 text-muted-foreground" title={`새 워크트리 (${shortcutLabel("newWorktree")})`} onClick={onNew}>
              <PlusIcon className="size-3.5" />
            </Button>
          )}
          <span className="flex size-5 items-center justify-center text-muted-foreground" onClick={onToggle}>
            <CaretDownIcon className={cn("size-3 transition-transform", collapsed && "-rotate-90")} />
          </span>
        </span>
      </div>
      {!collapsed && <div className="flex flex-col gap-1.5 pt-0.5 pl-3">{children}</div>}
    </div>
  );
}

/** 워크스페이스의 세션 (배치에 든 순서) */
function useWorkspaceSessions(ws: WorkspaceId): SessionInfo[] {
  return useApp(useShallow((s: AppState) => sessionsOf(s.layouts[ws]).flatMap((id) => (s.sessions[id] ? [s.sessions[id]] : []))));
}

/** 저장소 안 워크트리를 부모 → 자식으로 늘어놓는다 (`worktreeForest`) */
function WorktreeTree({ list, collapsed, onToggle }: { list: WorktreeInfo[]; collapsed: Set<string>; onToggle: (key: string) => void }) {
  const { roots, kids } = worktreeForest(list);
  return (
    <>
      {roots.map((w) => (
        <WorktreeBranch key={w.path} w={w} kids={kids} collapsed={collapsed} onToggle={onToggle} />
      ))}
    </>
  );
}

function WorktreeBranch({ w, kids, collapsed, onToggle }: { w: WorktreeInfo; kids: Map<string, WorktreeInfo[]>; collapsed: Set<string>; onToggle: (key: string) => void }) {
  const mine = kids.get(w.path) ?? [];
  const key = lineageKey(w.path);
  const open = !collapsed.has(key);
  return (
    <>
      <WorktreeCard w={w} />
      {mine.length > 0 && <LineageToggle paths={descendantsOf(w.path, kids).map((d) => d.path)} count={mine.length} open={open} onToggle={() => onToggle(key)} />}
      {mine.length > 0 && open && (
        // 하위 워크트리는 부모 밑에 세로 안내선과 함께 들여 그린다
        <div className="ml-3.5 flex flex-col gap-1.5 border-l border-sidebar-border pl-0.5">
          {mine.map((c) => (
            <WorktreeBranch key={c.path} w={c} kids={kids} collapsed={collapsed} onToggle={onToggle} />
          ))}
        </div>
      )}
    </>
  );
}

/** 부모 카드 밑 "⑂ 3개 하위 · 상태별 개수 ▾" 단추. 접어도 하위 워크트리의 에이전트 상태가 보인다 */
function LineageToggle({ paths, count, open, onToggle }: { paths: string[]; count: number; open: boolean; onToggle: () => void }) {
  const statuses = useApp(
    useShallow((s: AppState) => paths.map((p) => statusOf(withTeams(sessionsOf(s.layouts[p]).flatMap((id) => (s.sessions[id] ? [s.sessions[id]] : [])), s.sessions)))),
  );
  const counts = lineageCounts(statuses);
  return (
    <div className="mb-0.5 ml-6 flex">
      <button
        className="flex h-5 items-center gap-1 rounded-md border border-sidebar-border px-1.5 text-[10px] text-muted-foreground hover:bg-sidebar-accent hover:text-foreground"
        title={open ? "하위 워크트리 접기" : "하위 워크트리 펴기"}
        onClick={onToggle}
      >
        <GitForkIcon className="size-2.5" />
        <span className="tabular-nums">{count}</span>
        <span>개 하위</span>
        {counts.length > 0 && (
          <span className="flex items-center gap-1 border-l border-sidebar-border pl-1">
            {counts.map(([st, n]) => (
              <span key={st} className="flex items-center gap-0.5 tabular-nums">
                <StatusIndicator status={st} className="size-2.5" />
                {n}
              </span>
            ))}
          </span>
        )}
        <CaretDownIcon className={cn("size-2.5 transition-transform", !open && "-rotate-90")} />
      </button>
    </div>
  );
}

function WorktreeCard({ w, subtitle, host, unreadOnly }: { w: WorktreeInfo; subtitle?: string; host?: string; unreadOnly?: boolean }) {
  const model = useModel();
  const remote = !!model.services.host.isRemote;
  const ticketsOk = useDaemonSupports(model.services.host, TICKETS_PROTOCOL_MINOR);
  const repo = useApp((s) => s.repos.find((r) => r.id === w.repo));
  const [renaming, setRenaming] = useState(false);
  const title = worktreeTitle(w);
  const siblings = useApp(useShallow((s: AppState) => s.worktrees.filter((x) => x.repo === w.repo && x.path !== w.path)));
  // 부모로 삼을 수 있는 워크트리: 같은 저장소에서 자기와 자기 밑의 워크트리를 뺀 것
  const below = new Set<string>();
  const grow = (p: string) => siblings.filter((x) => x.parent === p && !below.has(x.path)).forEach((x) => (below.add(x.path), grow(x.path)));
  grow(w.path);
  const parentChoices = siblings.filter((x) => !below.has(x.path) && x.path !== w.parent);
  // 워크트리 그룹: 옛 데몬은 저장소에 groups 를 주지 않는다 (그때는 메뉴를 숨긴다)
  const repoGroups = useApp((s: AppState) => s.repos.find((r) => r.id === w.repo)?.groups);
  const groups = repoGroups ?? [];
  const mine = effectiveGroup(w, [w, ...siblings], groups);
  const mineGroup = groups.find((g) => g.id === mine);
  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div>
          <WorkspaceCard
            ws={w.path}
            title={title}
            // 이름과 브랜치가 사실상 같으면 한 번만 보인다
            subtitle={subtitle ?? (sameName(title, w.branch) ? "" : (w.branch ?? "(detached)"))}
            host={host}
            unreadOnly={unreadOnly}
            // 고정 칸에 간 워크트리는 든 그룹 색 점을 단다
            extra={w.pinned && mineGroup ? <span className="size-2 shrink-0 rounded-full" style={{ background: groupColorVar(mineGroup.color) }} title={`그룹: ${mineGroup.name}`} /> : undefined}
            badge={w.is_main ? "기본" : undefined}
            renaming={renaming}
            onRename={(name) => {
              setRenaming(false);
              if (name !== null) void model.renameWorktree(w, name);
            }}
            onStartRename={() => setRenaming(true)}
            renamePlaceholder={w.branch ?? ""}
            renameValue={w.name ?? ""}
            onKeyDown={(e) => {
              if (primaryMod(e) && e.shiftKey && e.key === "Backspace" && !w.is_main) model.setDialog({ kind: "delete-worktree", worktree: w });
            }}
          />
        </div>
      </ContextMenuTrigger>
      <ContextMenuContent className="w-56">
        <ContextMenuItem onSelect={() => setRenaming(true)}>이름 바꾸기</ContextMenuItem>
        <ContextMenuItem onSelect={() => void model.togglePin(w)}>{w.pinned ? "고정 풀기" : "맨 위에 고정"}</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={() => model.setDialog({ kind: "new-worktree", repo: w.repo, parent: w.path })}>하위 워크트리 만들기…</ContextMenuItem>
        <ContextMenuSub>
          <ContextMenuSubTrigger disabled={parentChoices.length === 0}>부모 정하기</ContextMenuSubTrigger>
          <ContextMenuSubContent className="max-h-80 w-56 overflow-y-auto">
            {parentChoices.map((p) => (
              <ContextMenuItem key={p.path} onSelect={() => void model.setWorktreeParent(w, p.path)}>
                <span className="truncate">{worktreeTitle(p)}</span>
              </ContextMenuItem>
            ))}
          </ContextMenuSubContent>
        </ContextMenuSub>
        <ContextMenuItem disabled={!w.parent} onSelect={() => void model.setWorktreeParent(w, null)}>
          부모에서 떼기
        </ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem
          onSelect={() => {
            model.select(w.path);
            void model.newTab(w.path);
          }}
        >
          새 터미널
        </ContextMenuItem>
        <ContextMenuItem
          onSelect={() => {
            model.select(w.path);
            void model.newTab(w.path, "claude");
          }}
        >
          claude 실행
        </ContextMenuItem>
        {ticketsOk === true && repo && (
          <ContextMenuItem onSelect={() => openTickets(model, repo)}>이 프로젝트 티켓</ContextMenuItem>
        )}
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={() => copy(title)}>이름 복사</ContextMenuItem>
        <ContextMenuItem onSelect={() => copy(w.path)}>경로 복사</ContextMenuItem>
        <ContextMenuItem disabled={!w.branch} onSelect={() => copy(w.branch ?? "")}>
          브랜치 이름 복사
        </ContextMenuItem>
        {!remote && <ContextMenuItem onSelect={() => void model.services.host.reveal(w.path).catch(model.fail)}>Finder에서 보기</ContextMenuItem>}
        <ContextMenuSeparator />
        <ContextMenuItem variant="destructive" disabled={w.is_main} onSelect={() => model.setDialog({ kind: "delete-worktree", worktree: w })}>
          워크트리 지우기…
          <ContextMenuShortcut>{keyLabel("⌘⇧⌫")}</ContextMenuShortcut>
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );
}

function WorkspaceCard({
  ws,
  title,
  subtitle,
  badge,
  renaming,
  onRename,
  onStartRename,
  renamePlaceholder,
  renameValue,
  onKeyDown,
  extra,
  host,
  unreadOnly,
}: {
  ws: WorkspaceId;
  /** 제목 줄 끝에 붙일 것 (고정 칸 카드의 그룹 색 점) */
  extra?: React.ReactNode;
  /** 둘째 줄 앞에 붙일 컴퓨터 이름 ("안 읽음" 묶음에서 어느 컴퓨터 것인지) */
  host?: string;
  /** 안 읽은 탭의 세션만 그린다 (안 읽음 묶음에서 쓴다) */
  unreadOnly?: boolean;
  title: string;
  subtitle: string;
  badge?: string;
  renaming?: boolean;
  onRename?: (name: string | null) => void;
  onStartRename?: () => void;
  renamePlaceholder?: string;
  renameValue?: string;
  onKeyDown?: (e: React.KeyboardEvent) => void;
}) {
  const model = useModel();
  const now = useNow();
  const active = useApp((s) => s.active === ws && s.activeHost === model.hostKey);
  const unreadTabs = useApp((s) => model.unreadTabCount(ws, s));
  const unread = unreadTabs > 0;
  const workspaceSessions = useWorkspaceSessions(ws);
  const unreadSessions = useApp(useShallow((st: AppState) => model.unreadTabSessions(ws, st)));
  const sessions = unreadOnly ? workspaceSessions.filter((s) => unreadSessions.includes(s.id)) : workspaceSessions;
  const all = useApp((s) => s.sessions);
  const dropHere = useDrag((d) => d.target?.kind === "workspace" && d.target.workspace === ws);
  const status = statusOf(withTeams(sessions, all));
  const agents = sessions.filter((s) => s.agent);
  // 에이전트 없는 터미널은 안 읽은 것만 보는 목록에서만 줄로 보인다 (줄이 "새 알림" 표시라 늘 그리면 모두 새 알림이 된다)
  const plain = unreadOnly ? sessions.filter((s) => !s.agent) : [];
  const card = useRef<HTMLDivElement>(null);
  // 고른 워크트리가 목록 밖에 있으면 (알림 누르기 · ⌘1~9 로 옮겨 갔다) 보이는 데까지 스크롤한다
  useEffect(() => {
    if (active) card.current?.scrollIntoView({ block: "nearest" });
  }, [active]);

  return (
    <div
      ref={card}
      data-drop-workspace={ws}
      data-card-active={active || undefined}
      tabIndex={0}
      title={isWorktreeWorkspace(ws) ? ws : undefined}
      className={cn(
        // scroll-mt: 위에 붙는 묶음 · 프로젝트 머리(각 h-7)에 가리지 않게
        "relative ml-1 flex scroll-mt-16 cursor-pointer flex-col rounded-lg border border-transparent pt-1.25 pr-1.5 pb-1.5 pl-0.5 outline-none transition-[background-color,border-color] duration-200 select-none",
        !active && "thm-card-hover",
        dropHere && "border-drop/60 bg-drop/15",
      )}
      onClick={() => {
        // 안 읽음 묶음에서 카드를 누르면 워크스페이스만 고르지 않고 안 읽은 탭으로 바로 간다
        if (unreadOnly) {
          const unreadTab = model
            .unreadTabs()
            .filter((x) => x.ws === ws)
            .sort((a, b) => b.at - a.at)[0];
          if (unreadTab) {
            model.revealSession(unreadTab.session);
            return;
          }
        }
        model.select(ws);
      }}
      onKeyDown={onKeyDown}
    >
      <div className="flex w-full min-w-0 items-start gap-0.5">
        <div className="flex shrink-0 items-start justify-center pt-[2px]">
          <Tooltip>
            <TooltipTrigger asChild>
              {unread ? (
                <button
                  className="flex size-4 items-center justify-center rounded text-amber-500 hover:bg-accent/80"
                  aria-label={`안 읽은 탭 ${unreadTabs}개 모두 읽음`}
                  onClick={(e) => {
                    e.stopPropagation();
                    model.markRead(ws);
                  }}
                >
                  {/* 묻거나 오류로 끝난 것은 종에 가려지면 새 답과 구별되지 않는다 */}
                  {needsYou(status) ? <StatusIndicator status={status} /> : <BellSimpleRingingIcon weight="fill" className="size-[13px]" />}
                </button>
              ) : (
                <span className="flex size-4 items-center justify-center rounded">
                  <StatusIndicator status={status} />
                </span>
              )}
            </TooltipTrigger>
            <TooltipContent side="right">{unread ? `${needsYou(status) ? `${STATUS_LABEL[status]} · ` : ""}안 읽은 탭 ${unreadTabs}개 · 눌러서 모두 읽음` : STATUS_LABEL[status]}</TooltipContent>
          </Tooltip>
        </div>
        {/* overflow-hidden 을 두지 않는다: 에이전트 줄은 왼쪽으로 내밀어 그려 상태 아이콘이 반쪽으로 잘린다. 줄임은 줄마다 truncate 가 한다 */}
        <div className="flex min-w-0 flex-1 flex-col gap-1.5">
          <div className="flex min-w-0 items-center gap-1.5">
            {renaming ? (
              <input
                autoFocus
                className="h-5 min-w-0 flex-1 rounded border bg-background px-1 text-[13px] outline-none focus:border-ring"
                defaultValue={renameValue}
                placeholder={renamePlaceholder}
                onClick={(e) => e.stopPropagation()}
                onKeyDown={(e) => {
                  e.stopPropagation();
                  if (e.key === "Enter") onRename?.(e.currentTarget.value);
                  else if (e.key === "Escape") onRename?.(null);
                }}
                onBlur={() => onRename?.(null)}
              />
            ) : (
              <span
                className={cn("block min-w-0 truncate text-[13px] leading-5", unread ? "font-semibold text-foreground" : "font-normal text-foreground")}
                onDoubleClick={(e) => {
                  if (!onStartRename) return;
                  e.stopPropagation();
                  onStartRename();
                }}
              >
                {title}
              </span>
            )}
            {badge && (
              <span className="inline-flex h-4 shrink-0 items-center rounded border border-foreground/20 bg-foreground/[0.06] px-1.5 text-[10px] leading-none font-medium text-foreground/70">
                {badge}
              </span>
            )}
            {extra}
          </div>
          <div className="flex min-w-0 items-center gap-1.5 empty:hidden">
            {host && (
              <span className="inline-flex h-4 max-w-[60%] shrink-0 items-center gap-1 rounded border border-foreground/20 bg-foreground/[0.06] px-1.5 text-[10px] leading-none font-medium text-foreground/70" title={host}>
                <DesktopIcon className="size-2.5 shrink-0" />
                <span className="truncate">{host}</span>
              </span>
            )}
            {subtitle && <span className="min-w-0 truncate text-[11px] leading-4 text-muted-foreground">{subtitle}</span>}
            {isWorktreeWorkspace(ws) && <WorktreePorts worktree={ws} />}
          </div>
          {(agents.length > 0 || plain.length > 0) && (
            <div className="-ml-2 flex w-[calc(100%+0.5rem)] flex-col gap-0.5">
              {agents.map((s) => (
                <AgentRow key={s.id} s={s} now={now} mates={teammatesOf(all, s.id)} />
              ))}
              {plain.map((s) => (
                <UnreadPlainRow key={s.id} s={s} now={now} />
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * 에이전트 한 줄: 상태, 에이전트, 작업 이름 - 지금 도구 또는 마지막 답, 모델, 지난 시간.
 * 작업 이름은 터미널 제목(claude 가 정한 주제)이고, 제목이 기본값("Claude Code")뿐이면 마지막 프롬프트를 쓴다
 */
function AgentRow({ s, now, mates = [] }: { s: SessionInfo; now: number; mates?: SessionInfo[] }) {
  const model = useModel();
  const unread = useApp((st) => model.sessionUnread(s.id, st));
  const agent = s.agent!;
  const lead = agentLabel(s) || agent.kind;
  // 팀원이 일하거나 묻고 있으면 리더 줄도 그렇게 보인다 (리더는 팀원을 기다리며 idle 인 때가 많다)
  const status = mates.length ? statusOf([s, ...mates]) : agentStatus(agent);
  const mate = mates.find((m) => m.agent && (m.agent.state === "working" || m.agent.state === "needs_attention"));
  const mateName = mate ? mate.labels["team.name"] || agentLabel(mate) || `팀원 ${mate.id}` : null;
  const trail =
    agent.state === "working"
      ? agent.tool_name
      : mate?.agent?.state === "working"
        ? `${mateName} 작업 중${mate.agent.tool_name ? ` · ${mate.agent.tool_name}` : ""}`
        : mate?.agent?.state === "needs_attention"
          ? `${mateName} 확인 기다리는 중`
          : waitsForAgents(agent)
            ? agentsText(agent)
            : agent.state === "idle"
              ? agent.last_assistant_message
              : null;
  const when = agent.turn_ended_at ?? agent.updated_at;
  return (
    <div
      className="thm-agent-row flex h-6 min-w-0 cursor-pointer items-center gap-1 rounded-sm px-1 text-[11px] leading-4 text-muted-foreground"
      title={[agent.prompt, agent.last_assistant_message].filter(Boolean).join("\n\n") || undefined}
      onClick={(e) => {
        e.stopPropagation();
        model.revealSession(s.id);
      }}
    >
      <SessionPorts sessions={[s.id]}>
        {unread && !needsYou(status) ? (
          <span className="flex shrink-0 items-center text-amber-500" title="새 알림">
            <BellSimpleRingingIcon weight="fill" className="size-3" />
          </span>
        ) : (
          <StatusIndicator status={status} className="size-2.5" />
        )}
        <AgentIcon kind={agent.kind} className="size-[13px]" />
      </SessionPorts>
      <span className="min-w-0 flex-1 truncate">
        <span className="text-muted-foreground/90">{lead}</span>
        {trail && <span className="text-muted-foreground/60"> - {trail}</span>}
      </span>
      <BackgroundChip agent={agent} className="text-[10px] text-muted-foreground/70" />
      {agent.model && <span className="max-w-20 shrink-0 truncate font-mono text-[10px] text-muted-foreground/70">{agent.model.replace(/^claude-/, "")}</span>}
      <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground/60">{ago(when, now)}</span>
    </div>
  );
}

/** 안 읽음 묶음에서 에이전트가 없는 탭(벨만 울린 터미널 등)을 에이전트 줄과 같은 모양으로 그린다 */
function UnreadPlainRow({ s, now }: { s: SessionInfo; now: number }) {
  const model = useModel();
  const when = s.last_output_at || s.created_at;
  return (
    <div
      className="thm-agent-row flex h-6 min-w-0 cursor-pointer items-center gap-1 rounded-sm px-1 text-[11px] leading-4 text-muted-foreground"
      title={s.title}
      onClick={(e) => {
        e.stopPropagation();
        model.revealSession(s.id);
      }}
    >
      <SessionPorts sessions={[s.id]}>
        <span className="flex shrink-0 items-center text-amber-500" title="새 알림">
          <BellSimpleRingingIcon weight="fill" className="size-3" />
        </span>
        <TerminalWindowIcon className="size-3.5 shrink-0" />
      </SessionPorts>
      <span className="min-w-0 flex-1 truncate text-muted-foreground/90">{s.title || `세션 ${s.id}`}</span>
      <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground/60">{ago(when, now)}</span>
    </div>
  );
}

/**
 * 프로젝트 칸의 워크트리: main → 워크트리 그룹들 → 그룹 밖 워크트리 (`arrangeWorktrees`). 고정한 워크트리는 고정 칸에 있어 뺀다.
 * 그룹 안과 그룹 밖은 저마다 부모 → 자식으로 늘어놓는다 (하위 워크트리는 맨 위 부모의 그룹에 든다)
 */
function ProjectWorktrees({ groups, all, collapsed, onToggle }: { groups: WorktreeGroup[]; all: WorktreeInfo[]; collapsed: Set<string>; onToggle: (key: string) => void }) {
  const { main, groups: blocks, loose } = arrangeWorktrees(mainFirst(all.filter((w) => !w.pinned)), all, groups);
  return (
    <>
      <WorktreeTree list={main} collapsed={collapsed} onToggle={onToggle} />
      {blocks.map(({ group, members }) => (
        <WorktreeGroupSection key={group.id} group={group} members={members} collapsed={collapsed} onToggle={onToggle} />
      ))}
      <WorktreeTree list={loose} collapsed={collapsed} onToggle={onToggle} />
    </>
  );
}

/**
 * 워크트리 그룹 하나: 크롬 탭 그룹처럼 그룹 색 이름표 머리 + 같은 색 세로줄을 단 카드들. 머리를 누르면 접고 편다.
 * 접으면 머리 한 줄에 안 워크트리 상태를 개수로 붙인다 (하위 워크트리 단추와 같은 계산)
 */
function WorktreeGroupSection({
  group,
  members,
  collapsed,
  onToggle,
}: {
  group: WorktreeGroup;
  members: WorktreeInfo[];
  collapsed: Set<string>;
  onToggle: (key: string) => void;
}) {
  const key = groupFoldKey(group.id);
  const folded = collapsed.has(key);
  const color = groupColorVar(group.color);
  const statuses = useApp(
    useShallow((s: AppState) => members.map((m) => statusOf(withTeams(sessionsOf(s.layouts[m.path]).flatMap((id) => (s.sessions[id] ? [s.sessions[id]] : [])), s.sessions)))),
  );
  const counts = folded ? lineageCounts(statuses) : [];
  return (
    <div className="flex flex-col gap-1">
      <div
        role="button"
        tabIndex={0}
        aria-expanded={!folded}
        title={folded ? "그룹 펴기" : "그룹 접기"}
        className="group/wtg flex h-6 cursor-pointer items-center gap-1.5 rounded-md pr-1 pl-0.5 outline-none focus-visible:ring-1 focus-visible:ring-ring"
        onClick={() => onToggle(key)}
        onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), onToggle(key))}
      >
        <span
          className="inline-flex h-[18px] min-w-0 items-center truncate rounded-md px-1.5 text-[11px] leading-none font-semibold text-[var(--wtg-ink)]"
          style={{ background: color }}
        >
          {group.name}
        </span>
        <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground/70">{members.length}</span>
        {counts.length > 0 && (
          <span className="flex h-[18px] shrink-0 items-center gap-1.5 rounded-md border border-sidebar-border px-1.5 text-[10px] text-muted-foreground">
            {counts.map(([st, n]) => (
              <span key={st} className="flex items-center gap-0.5 tabular-nums">
                <StatusIndicator status={st} className="size-2.5" />
                {n}
              </span>
            ))}
          </span>
        )}
        <span className="ml-auto flex shrink-0 items-center gap-0.5">
          <span className="flex size-5 items-center justify-center text-muted-foreground" onClick={() => onToggle(key)}>
            <CaretDownIcon className={cn("size-3 transition-transform", folded && "-rotate-90")} />
          </span>
        </span>
      </div>
      {!folded && (
        <div className="ml-1 flex flex-col gap-1.5 border-l-2 pl-0.5" style={{ borderColor: color }}>
          <WorktreeTree list={members} collapsed={collapsed} onToggle={onToggle} />
        </div>
      )}
    </div>
  );
}

/**
 * 플로팅 카드 (그 호스트 모델 안에서 그린다). 원격 컴퓨터 칸 머리 바로 밑과 "안 읽음" 묶음에 쓴다. 워크트리 카드와 같은 모양이고,
 * [열기] 를 누르면 그 컴퓨터의 플로팅 워크스페이스를 이 창의 플로팅 패널에 띄운다 (띄워 두었으면 [닫기])
 */
function FloatingRow({ host }: { host?: string }) {
  const model = useModel();
  const sessions = useWorkspaceSessions(FLOATING_WORKSPACE);
  const running = sessions.filter((x) => x.state.state === "running").length;
  const shown = useApp((s) => s.floating.open && s.floating.host === model.hostKey);
  const unread = useApp((s) => !shown && model.unread(FLOATING_WORKSPACE, { ...s, active: "" }));
  return (
    <div className="px-1 pb-1">
      <div
        data-card-active={shown || undefined}
        className={cn("relative ml-1 flex items-start gap-0.5 rounded-lg border border-transparent pt-1.25 pr-1.5 pb-1.5 pl-0.5 select-none", !shown && "thm-card-hover")}
      >
        {/* 플로팅 패널 단추와 같은 아이콘. 새 출력이 있으면 그 단추처럼 주황 점을 단다 */}
        <div className="relative flex size-4 shrink-0 items-center justify-center pt-[2px] text-muted-foreground">
          <SquaresFourIcon className="size-3.5" />
          {unread && <span className="absolute -top-0.5 -right-0.5 size-1.5 rounded-full bg-amber-500" />}
        </div>
        <div className="flex min-w-0 flex-1 flex-col gap-1.5">
          <span className="block truncate text-[13px] leading-5 text-foreground">플로팅 터미널</span>
          <span className="truncate text-[11px] leading-4 text-muted-foreground">
            {host ? `${host} · ` : ""}
            {running ? `${running}개 실행 중` : "실행 중인 터미널 없음"}
          </span>
        </div>
        <Button variant="outline" size="xs" className="mt-0.5 h-6 shrink-0 px-2 text-[11px]" onClick={() => void model.openFloating(true)}>
          {shown ? "닫기" : "열기"}
        </Button>
      </div>
    </div>
  );
}
