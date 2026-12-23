// 티켓: 저장소마다 보드 하나. 처음에는 오른쪽 사이드바 자리에 상태별 목록으로 열어 터미널을 가리지 않는다.
// [크게 보기] 를 누르면 메인 면을 덮는 보드(세 상태 열 · 목록 · 상세)가 된다.

import { ArrowLeftIcon, ArrowsInSimpleIcon, ArrowsOutSimpleIcon, ArrowSquareOutIcon, CaretLeftIcon, CaretRightIcon, PlusIcon, TerminalWindowIcon, TrashIcon, XIcon } from "@phosphor-icons/react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";

import type { SessionInfo, Ticket, TicketDetail, WorktreeInfo } from "@thuminal/term-core";

import { Button } from "../components/ui/button";
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuTrigger } from "../components/ui/context-menu";
import { Input } from "../components/ui/input";
import MarkdownPreview from "../markdown";
import { RightResizer } from "../RightPanel";
import { useModel, type AppModel } from "../store";
import { cn } from "../lib/utils";
import {
  clearTicket,
  clearTicketError,
  closeTickets,
  commentTicket,
  createTicket,
  deleteTicket,
  linkWorktree,
  moveTicket,
  registerDetailFlusher,
  selectTicket,
  setTicketsWide,
  setTicketView,
  switchRepo,
  unlinkWorktree,
  updateTicket,
  useTicketBoard,
} from "./board";

const STATUSES = ["할 일", "진행 중", "완료"];
const KINDS = ["작업", "결함", "스토리"];
const PRIORITIES = ["높음", "보통", "낮음"];
type Sort = "new" | "priority" | "due";
/** 오른쪽 자리에 둘 때 가장 좁은 폭. 폭은 오른쪽 사이드바와 같이 쓴다 */
const DOCK_MIN = 320;

function shortTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 10);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}.${two(d.getMonth() + 1)}.${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

/** 마감일을 카드에 보일 짧은 꼴로. 올해면 월/일만 */
function shortDay(due: string): string {
  const [y, m, d] = due.split("-");
  if (!d) return due;
  return Number(y) === new Date().getFullYear() ? `${Number(m)}/${Number(d)}` : `${y}/${Number(m)}/${Number(d)}`;
}

/** 보드 차례: 최신 번호 · 중요도 · 마감일(빠른 날 먼저, 없는 것 뒤) */
function sortTickets(list: Ticket[], sort: Sort): Ticket[] {
  const prio: Record<string, number> = { 높음: 0, 보통: 1, 낮음: 2 };
  const byNumber = (a: Ticket, b: Ticket) => b.number - a.number;
  return [...list].sort((a, b) => {
    if (sort === "priority") return (prio[a.priority ?? ""] ?? 3) - (prio[b.priority ?? ""] ?? 3) || byNumber(a, b);
    if (sort === "due") {
      if (a.due && b.due) return a.due.localeCompare(b.due) || byNumber(a, b);
      if (a.due) return -1;
      if (b.due) return 1;
      return byNumber(a, b);
    }
    return byNumber(a, b);
  });
}

function branchOf(w: WorktreeInfo | undefined, path: string): string {
  return w ? (w.name || w.branch || path) : path;
}

function agentAt(sessions: SessionInfo[], path: string): { state: string; label: string } | null {
  const found = sessions.filter((s) => s.labels?.worktree === path && s.agent);
  if (found.length === 0) return null;
  const s = found.reduce((a, b) => (a.agent!.updated_at >= b.agent!.updated_at ? a : b));
  const state = s.agent!.state;
  const label: Record<string, string> = {
    working: "작업 중",
    thinking: "생각 중",
    tool: "도구 쓰는 중",
    waiting: "응답 대기",
    idle: "기다리는 중",
    done: "끝남",
    error: "오류",
    interrupted: "멈춤",
  };
  return { state, label: label[state] ?? state };
}

function AgentDot({ sessions, path }: { sessions: SessionInfo[]; path: string }) {
  const a = agentAt(sessions, path);
  if (!a) return null;
  const tone =
    a.state === "done" || a.state === "idle"
      ? "bg-agent-done"
      : a.state === "error" || a.state === "interrupted"
        ? "bg-destructive"
        : "bg-agent-working";
  return <span className={cn("inline-block size-1.5 shrink-0 rounded-full", tone)} title={a.label} />;
}

/** 지금 포인터 아래에 있는 보드 열의 상태 이름. 없으면 null */
function columnAt(x: number, y: number): string | null {
  for (const el of document.elementsFromPoint(x, y)) {
    if (el instanceof HTMLElement) {
      const col = el.closest<HTMLElement>("[data-ticket-column]");
      if (col?.dataset.ticketColumn) return col.dataset.ticketColumn;
    }
  }
  return null;
}

/** 보드에 얹을 세션/워크트리 정보. 지금 보드 호스트 모델에서 읽는다 */
function useHostModel(root: AppModel, hostKey: string) {
  const hm = root.hostModel(hostKey) ?? root;
  const worktrees = useStore(hm.store, (s) => s.worktrees);
  const sessionMap = useStore(hm.store, (s) => s.sessions);
  const repos = useStore(hm.store, (s) => s.repos);
  const sessions = useMemo(() => Object.values(sessionMap), [sessionMap]);
  return { hm, worktrees, sessions, repos };
}

/** 티켓을 지울지 묻는다. Tauri 웹뷰의 `confirm()` 은 답을 기다리지 않아 쓰지 않는다 */
function askDelete(hm: AppModel, t: { key: string; title: string }) {
  hm.setDialog({ kind: "confirm", title: `${t.key} 티켓을 지울까요?`, body: t.title, action: "지우기", run: () => void deleteTicket(t.key) });
}

export function TicketsScreen() {
  const root = useModel();
  const { open, wide, hostKey, repo, board, detail, loading, error, view } = useTicketBoard();
  const { hm, worktrees, sessions, repos } = useHostModel(root, hostKey);
  const [search, setSearch] = useState("");
  const [priority, setPriority] = useState("전체");
  const [linked, setLinked] = useState<"all" | "linked" | "none">("all");
  const [listStatus, setListStatus] = useState("전체");
  const [creating, setCreating] = useState<string | null>(null);
  const [sort, setSort] = useState<Sort>("new");
  // 보드 카드 끌어 옮기기. Tauri 웹뷰에서는 HTML5 drag 이벤트가 막히므로 pointer 이벤트로 직접 한다
  const [drag, setDrag] = useState<{ key: string; title: string; x: number; y: number; over: string | null } | null>(null);
  const suppressOpen = useRef(false);
  const scrollRef = useRef<HTMLDivElement>(null);
  const scrollTop = useRef(0);
  const dock = useRef<HTMLElement>(null);
  const width = useStore(root.store, (s) => s.rightWidth);
  // 오른쪽 사이드바와 한 자리를 쓴다: 티켓이 열린 채 사이드바를 부르면(⌘L 등) 티켓을 닫고 사이드바를 보인다
  const panel = useStore(root.store, (s) => s.panel);
  const panelRef = useRef(panel);
  useEffect(() => {
    const changed = panelRef.current !== panel;
    panelRef.current = panel;
    if (!changed || !open) return;
    closeTickets();
    if (!panel) root.toggleRight();
  }, [panel, open, root]);
  // 큰 보드에서 다른 워크트리를 고르면 오른쪽 자리로 비켜 그 워크트리 화면을 보인다
  const active = useStore(hm.store, (s) => s.active);
  const activeRef = useRef(active);
  useEffect(() => {
    if (open && wide && activeRef.current !== active) setTicketsWide(false);
    activeRef.current = active;
  }, [active, open, wide]);
  // 다시 열거나 상세에서 목록으로 돌아오면 보던 자리로 간다 (검색 · 필터는 컴포넌트가 살아 있어 그대로 남는다)
  useEffect(() => {
    if (!open) return;
    const raf = requestAnimationFrame(() => {
      if (scrollRef.current) scrollRef.current.scrollTop = scrollTop.current;
    });
    return () => cancelAnimationFrame(raf);
  }, [open, wide, !detail]);
  // Esc 는 상세 → 보드 순서로 닫는다 (입력 칸 안에서는 입력기가 쓰게 둔다). 오른쪽 자리에 있을 때는 그 안에 포커스가 있을 때만 받는다
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      const el = e.target as HTMLElement | null;
      if (el?.closest("input, textarea, select, [role='menu'], [role='dialog']")) return;
      if (!wide && !dock.current?.contains(el)) return;
      e.preventDefault();
      if (detail) clearTicket();
      else closeTickets();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, wide, detail]);

  if (!open || !repo) return null;

  const tickets = sortTickets(
    (board?.tickets ?? []).filter((t) => {
      const q = search.trim().toLowerCase();
      if (q && !t.key.toLowerCase().includes(q) && !t.title.toLowerCase().includes(q)) return false;
      if (priority !== "전체" && (t.priority ?? "없음") !== priority) return false;
      if (linked === "linked" && t.worktrees.length === 0) return false;
      if (linked === "none" && t.worktrees.length > 0) return false;
      return true;
    }),
    sort,
  );

  const move = (key: string, status: string) => {
    const t = board?.tickets.find((x) => x.key === key);
    if (t && t.status !== status) void moveTicket(t, status);
  };

  const beginDrag = (e: React.PointerEvent, t: Ticket) => {
    // 손가락으로 미는 것은 목록을 굴리는 것이다. 터치로는 길게 눌러 뜨는 메뉴에서 옮긴다
    if (e.button !== 0 || e.pointerType === "touch") return;
    const x0 = e.clientX;
    const y0 = e.clientY;
    let started = false;
    const onMove = (ev: PointerEvent) => {
      if (!started) {
        if (Math.hypot(ev.clientX - x0, ev.clientY - y0) < 5) return;
        started = true;
        document.body.style.cursor = "grabbing";
      }
      setDrag({ key: t.key, title: t.title, x: ev.clientX, y: ev.clientY, over: columnAt(ev.clientX, ev.clientY) });
    };
    const finish = (ev: PointerEvent | KeyboardEvent) => {
      window.removeEventListener("pointermove", onMove, true);
      window.removeEventListener("pointerup", finish, true);
      window.removeEventListener("pointercancel", finish, true);
      window.removeEventListener("keydown", onKey, true);
      document.body.style.cursor = "";
      if (started) {
        suppressOpen.current = true;
        window.setTimeout(() => {
          suppressOpen.current = false;
        }, 0);
        if (ev.type === "pointerup") {
          const over = columnAt((ev as PointerEvent).clientX, (ev as PointerEvent).clientY);
          if (over && over !== t.status) move(t.key, over);
        }
        setDrag(null);
      }
    };
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape") return;
      ev.preventDefault();
      ev.stopPropagation();
      finish(ev);
    };
    window.addEventListener("pointermove", onMove, true);
    window.addEventListener("pointerup", finish, true);
    window.addEventListener("pointercancel", finish, true);
    window.addEventListener("keydown", onKey, true);
  };

  const select = "h-7 min-w-0 rounded-md border bg-background px-2 text-xs";
  const repoPicker =
    repos.length > 1 ? (
      <select
        className={cn(select, "max-w-56")}
        aria-label="프로젝트"
        value={repo.id}
        onChange={(e) => {
          const r = repos.find((x) => x.id === e.target.value);
          if (r) switchRepo(hm, r);
        }}
      >
        {repos.map((r) => (
          <option key={r.id} value={r.id}>
            {r.name}
          </option>
        ))}
      </select>
    ) : (
      <span className="min-w-0 truncate text-xs text-muted-foreground">{repo.name}</span>
    );
  const filters = (
    <>
      <Input className={cn("h-7 text-xs", wide ? "w-44" : "min-w-36 flex-1")} placeholder="키·제목 검색" value={search} onChange={(e) => setSearch(e.target.value)} />
      <select className={select} aria-label="중요도" value={priority} onChange={(e) => setPriority(e.target.value)}>
        <option value="전체">중요도 전체</option>
        <option>높음</option>
        <option>보통</option>
        <option>낮음</option>
        <option>없음</option>
      </select>
      <select className={select} aria-label="워크트리 연결" value={linked} onChange={(e) => setLinked(e.target.value as typeof linked)}>
        <option value="all">워크트리 전체</option>
        <option value="linked">연결됨</option>
        <option value="none">연결 없음</option>
      </select>
      <select className={select} value={sort} onChange={(e) => setSort(e.target.value as Sort)} aria-label="카드 차례" title="카드 차례">
        <option value="new">최신순</option>
        <option value="priority">중요도순</option>
        <option value="due">마감일순</option>
      </select>
    </>
  );
  const errorBand = error && (
    <div className="flex shrink-0 items-center gap-2 border-b bg-destructive/10 px-3 py-1.5 text-xs text-destructive">
      <span className="min-w-0 flex-1">{error}</span>
      <Button variant="ghost" size="icon-xs" aria-label="닫기" onClick={clearTicketError}>
        <XIcon className="size-3" />
      </Button>
    </div>
  );
  const cards = (status: string) =>
    tickets
      .filter((t) => t.status === status)
      .map((t) => (
        <TicketCard
          key={t.key}
          t={t}
          worktrees={worktrees}
          sessions={sessions}
          dragging={drag?.key === t.key}
          onOpen={() => {
            if (suppressOpen.current) return;
            selectTicket(t.key);
          }}
          onDragStart={(e) => beginDrag(e, t)}
          onMove={(next) => move(t.key, next)}
          onDelete={() => askDelete(hm, t)}
        />
      ));
  /** 상태 이름 · 개수 · 만들기 단추 */
  const statusHead = (status: string, className?: string) => (
    <div className={cn("flex shrink-0 items-center gap-2 px-2.5 py-2 text-xs font-semibold whitespace-nowrap", className)}>
      <span>{status}</span>
      <span className="text-muted-foreground">{tickets.filter((t) => t.status === status).length}</span>
      <div className="flex-1" />
      <Button variant="ghost" size="icon-xs" aria-label={`${status} 티켓 만들기`} onClick={() => setCreating(creating === status ? null : status)}>
        <PlusIcon className="size-3.5" />
      </Button>
    </div>
  );
  const inlineCreate = (status: string) =>
    creating === status && (
      <InlineCreate
        onCancel={() => setCreating(null)}
        onCreate={async (title) => {
          setCreating(null);
          await createTicket(status, title);
        }}
      />
    );
  const overColumn = (status: string) => drag && drag.over === status && "border-drop/60 bg-drop/10 ring-1 ring-drop/50";
  const ghost = drag && (
    <div
      className="pointer-events-none fixed z-[60] max-w-72 truncate rounded-md border bg-card px-2.5 py-2 text-[13px] shadow-lg"
      style={{ left: drag.x + 10, top: drag.y + 10 }}
    >
      {drag.title}
    </div>
  );
  const sheet = detail && (
    <TicketDetailPanel key={detail.ticket.key} docked={!wide} detail={detail} hm={hm} repoId={repo.id} repoPath={repo.path} worktrees={worktrees} sessions={sessions} />
  );

  if (!wide) {
    return (
      <aside
        ref={dock}
        className="relative flex min-h-0 shrink-0 flex-col border-l bg-background text-foreground"
        style={{ width: Math.max(DOCK_MIN, width) }}
        data-host={hostKey}
      >
        <RightResizer />
        <header className="flex h-10 shrink-0 items-center gap-2 border-b pr-1.5 pl-3">
          <span className="shrink-0 text-xs font-semibold">티켓</span>
          {repoPicker}
          <div className="flex-1" />
          <Button variant="ghost" size="icon-xs" aria-label="크게 보기" title="크게 보기" onClick={() => setTicketsWide(true)}>
            <ArrowsOutSimpleIcon className="size-3.5" />
          </Button>
          <Button variant="ghost" size="icon-xs" aria-label="닫기" title="닫기" onClick={closeTickets}>
            <XIcon className="size-3.5" />
          </Button>
        </header>
        {errorBand}
        {sheet || (
          <>
            <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b px-2.5 py-2">{filters}</div>
            <div
              ref={scrollRef}
              className="min-h-0 flex-1 overflow-y-auto pb-3 thm-scroll"
              onScroll={(e) => {
                scrollTop.current = e.currentTarget.scrollTop;
              }}
            >
              {loading && !board ? (
                <p className="p-3 text-xs text-muted-foreground">불러오는 중…</p>
              ) : (
                STATUSES.map((status) => (
                  <section key={status} data-ticket-column={status} className={cn("rounded-md border border-transparent transition-colors", overColumn(status))}>
                    {statusHead(status, "sticky top-0 z-[1] bg-background")}
                    {inlineCreate(status)}
                    <div className="flex min-h-2 flex-col gap-1.5 px-2.5 pb-1">{cards(status)}</div>
                  </section>
                ))
              )}
            </div>
          </>
        )}
        {ghost}
      </aside>
    );
  }

  return (
    <div data-browser-cover className="absolute inset-0 z-30 flex min-w-0 flex-col bg-background text-foreground shadow-xl" data-host={hostKey}>
      <header className="flex min-h-12 shrink-0 flex-wrap items-center gap-2 border-b px-3 py-2 whitespace-nowrap">
        <span className="text-sm font-semibold">티켓</span>
        {repoPicker}
        <div className="ml-2 flex rounded-md border p-0.5 text-xs">
          {(["board", "list"] as const).map((v) => (
            <button
              key={v}
              className={cn("rounded px-2 py-0.5", view === v ? "bg-muted font-medium" : "text-muted-foreground")}
              onClick={() => setTicketView(v)}
            >
              {v === "board" ? "보드" : "목록"}
            </button>
          ))}
        </div>
        {filters}
        {view === "list" && (
          <select className="h-7 rounded-md border bg-background px-2 text-xs" value={listStatus} onChange={(e) => setListStatus(e.target.value)}>
            <option>전체</option>
            {STATUSES.map((s) => (
              <option key={s}>{s}</option>
            ))}
          </select>
        )}
        <div className="flex-1" />
        {view === "list" && (
          <Button
            size="sm"
            className="h-7 gap-1 text-xs"
            onClick={() => {
              setTicketView("board");
              setCreating("할 일");
            }}
          >
            <PlusIcon className="size-3.5" />
            새 티켓
          </Button>
        )}
        <Button variant="ghost" size="icon-sm" aria-label="오른쪽에 작게 보기" title="오른쪽에 작게 보기" onClick={() => setTicketsWide(false)}>
          <ArrowsInSimpleIcon className="size-4" />
        </Button>
        <Button variant="ghost" size="icon-sm" aria-label="닫기" title="닫기" onClick={closeTickets}>
          <XIcon className="size-4" />
        </Button>
      </header>

      {errorBand}

      <div className="relative flex min-h-0 flex-1">
        <div
          ref={scrollRef}
          className="min-w-0 flex-1 overflow-auto p-3"
          onScroll={(e) => {
            scrollTop.current = e.currentTarget.scrollTop;
          }}
        >
          {loading && !board ? (
            <p className="text-sm text-muted-foreground">불러오는 중…</p>
          ) : view === "board" ? (
            <div className="grid h-full min-h-0 grid-cols-[repeat(3,minmax(180px,1fr))] gap-3">
              {STATUSES.map((status) => (
                <section
                  key={status}
                  data-ticket-column={status}
                  className={cn(
                    "flex min-h-0 flex-col rounded-lg border bg-muted/20 transition-colors",
                    overColumn(status),
                  )}
                >
                  {statusHead(status)}
                  {inlineCreate(status)}
                  <div className="min-h-0 flex-1 space-y-2 overflow-y-auto px-2 pb-2">{cards(status)}</div>
                </section>
              ))}
            </div>
          ) : (
            <div className="overflow-hidden rounded-lg border">
              <div className="grid grid-cols-[90px_80px_1fr_70px_80px_90px] gap-2 border-b bg-muted/40 px-3 py-1.5 text-2xs font-semibold text-muted-foreground">
                <span>키</span>
                <span>상태</span>
                <span>제목</span>
                <span>종류</span>
                <span>중요도</span>
                <span>마감일</span>
              </div>
              {tickets
                .filter((t) => listStatus === "전체" || t.status === listStatus)
                .map((t) => (
                  <button key={t.key} className="grid w-full grid-cols-[90px_80px_1fr_70px_80px_90px] items-center gap-2 border-b px-3 py-1.5 text-left text-xs last:border-0 hover:bg-muted/40" onClick={() => selectTicket(t.key)}>
                    <span className="font-mono text-muted-foreground">{t.key}</span>
                    <span>{t.status}</span>
                    <span className="flex min-w-0 items-center gap-1.5">
                      <span className="truncate">{t.title}</span>
                      {t.worktrees.length > 0 && <span className="text-2xs text-muted-foreground">워크트리 {t.worktrees.length}</span>}
                    </span>
                    <span>{t.kind}</span>
                    <span>{t.priority ?? ""}</span>
                    <span>{t.due ?? ""}</span>
                  </button>
                ))}
              {tickets.length === 0 && <p className="px-3 py-6 text-center text-xs text-muted-foreground">티켓이 없어요. 보드에서 + 를 눌러 만들어 보세요.</p>}
            </div>
          )}
        </div>

        {sheet}
      </div>
      {ghost}
    </div>
  );
}

/** 티켓 제목 칸. 길면 자르지 않고 줄을 늘려 다 보인다. 제목은 한 줄 글이라 Enter 는 입력을 끝낸다 */
function TitleBox({ value, onChange, onBlur }: { value: string; onChange: (v: string) => void; onBlur: () => void }) {
  const ref = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const fit = () => {
      el.style.height = "auto";
      el.style.height = `${el.scrollHeight + 2}px`;
    };
    fit();
    // 칸 폭이 바뀌면 줄 수도 바뀐다 (높이만 바뀐 알림은 넘긴다)
    let width = el.clientWidth;
    const obs = new ResizeObserver(() => {
      if (el.clientWidth === width) return;
      width = el.clientWidth;
      fit();
    });
    obs.observe(el);
    return () => obs.disconnect();
  }, [value]);
  return (
    <textarea
      ref={ref}
      rows={1}
      aria-label="제목"
      className="block w-full resize-none overflow-hidden rounded-md border bg-transparent px-2.5 py-1.5 text-sm font-semibold outline-none focus-visible:border-ring"
      value={value}
      onChange={(e) => onChange(e.target.value.replace(/\s*\n\s*/g, " "))}
      onKeyDown={(e) => {
        if (e.key !== "Enter" || e.nativeEvent.isComposing || e.keyCode === 229) return;
        e.preventDefault();
        e.currentTarget.blur();
      }}
      onBlur={onBlur}
    />
  );
}

function InlineCreate({ onCreate, onCancel }: { onCreate: (title: string) => void; onCancel: () => void }) {
  const [title, setTitle] = useState("");
  return (
    <form
      className="flex shrink-0 gap-1 px-2 pb-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (title.trim()) onCreate(title);
      }}
    >
      <Input autoFocus className="h-7 text-xs" placeholder="제목" value={title} onChange={(e) => setTitle(e.target.value)} onKeyDown={(e) => e.key === "Escape" && onCancel()} />
      <Button type="submit" size="sm" className="h-7 px-2 text-xs" disabled={!title.trim()}>
        만들기
      </Button>
    </form>
  );
}

function TicketCard({
  t,
  worktrees,
  sessions,
  dragging,
  onOpen,
  onDragStart,
  onMove,
  onDelete,
}: {
  t: Ticket;
  worktrees: WorktreeInfo[];
  sessions: SessionInfo[];
  dragging?: boolean;
  onOpen: () => void;
  onDragStart: (e: React.PointerEvent) => void;
  onMove: (status: string) => void;
  onDelete: () => void;
}) {
  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <article
          tabIndex={0}
          onPointerDown={onDragStart}
          onClick={onOpen}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              onOpen();
            }
          }}
          className={cn(
            "cursor-pointer rounded-md border bg-background p-2.5 shadow-xs outline-none select-none hover:border-ring/50 focus-visible:ring-1 focus-visible:ring-ring",
            dragging && "opacity-40",
          )}
        >
          <div className="flex flex-wrap items-center gap-x-1.5 text-2xs whitespace-nowrap text-muted-foreground">
            <span className="shrink-0 font-mono">{t.key}</span>
            <span>{[t.kind, t.priority, t.due && shortDay(t.due)].filter(Boolean).join(" · ")}</span>
          </div>
          <div className="mt-1 text-[13px] leading-5">{t.title}</div>
          {t.worktrees.map((w) => {
            const info = worktrees.find((x) => x.path === w.path);
            return (
              <div key={w.path} className="mt-1.5 flex items-center gap-1.5 text-2xs text-muted-foreground">
                <AgentDot sessions={sessions} path={w.path} />
                <span className="truncate">{branchOf(info, w.path)}</span>
              </div>
            );
          })}
          {t.comment_count > 0 && <div className="mt-1 text-2xs text-muted-foreground">댓글 {t.comment_count}</div>}
        </article>
      </ContextMenuTrigger>
      <ContextMenuContent className="w-44">
        <ContextMenuItem onSelect={onOpen}>티켓 열기</ContextMenuItem>
        <ContextMenuSeparator />
        {STATUSES.map((status) => (
          <ContextMenuItem key={status} disabled={t.status === status} onSelect={() => onMove(status)}>
            {status}로 옮기기
          </ContextMenuItem>
        ))}
        <ContextMenuSeparator />
        <ContextMenuItem variant="destructive" onSelect={onDelete}>
          티켓 지우기…
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );
}

/** 티켓 하나. docked 면 오른쪽 자리를 목록 대신 채우고(뒤로 단추), 아니면 큰 보드 옆에 선다 */
function TicketDetailPanel({
  docked,
  detail,
  hm,
  repoId,
  repoPath,
  worktrees,
  sessions,
}: {
  docked: boolean;
  detail: TicketDetail;
  hm: AppModel;
  repoId: string;
  repoPath: string;
  worktrees: WorktreeInfo[];
  sessions: SessionInfo[];
}) {
  const t = detail.ticket;
  const boardTickets = useTicketBoard((s) => s.board?.tickets) ?? [];
  const [title, setTitle] = useState(t.title);
  const [body, setBody] = useState(t.body);
  const [kind, setKind] = useState(t.kind);
  const [status, setStatus] = useState(t.status);
  const [priority, setPriority] = useState(t.priority ?? "");
  const [due, setDue] = useState(t.due ?? "");
  const [comment, setComment] = useState("");
  const [pick, setPick] = useState("");
  const [editing, setEditing] = useState(false);
  const pendingStatus = useRef<string | null>(null);

  // 최신 입력값과 티켓을 들고 있는 ref. 보드에서 상태를 옮기거나 상세를 닫기 전에 여기서 먼저 저장한다
  const latest = useRef({ t, title, body, kind, priority, due });
  latest.current = { t, title, body, kind, priority, due };
  const queue = useRef<Promise<boolean>>(Promise.resolve(true));
  const flush = useCallback((): Promise<boolean> => {
    const run = async (): Promise<boolean> => {
      for (let n = 0; n < 4; n++) {
        const cur = latest.current;
        const patch = { title: cur.title.trim(), body: cur.body.trimEnd(), kind: cur.kind, priority: cur.priority || null, due: cur.due || null };
        const tk = cur.t;
        if (patch.title === tk.title && patch.body === tk.body && patch.kind === tk.kind && patch.priority === tk.priority && patch.due === tk.due) return true;
        const out = await updateTicket(tk, patch);
        if (!out) return false;
        latest.current = { ...latest.current, t: out.ticket };
      }
      return true;
    };
    const next = queue.current.then(run, run);
    queue.current = next.catch(() => false);
    return next;
  }, []);

  useEffect(() => registerDetailFlusher(flush), [flush]);

  // 다른 창에서 바뀌었거나 저장 응답이 왔을 때, 쓰고 있는 고침이 없으면 화면 값을 맞춘다
  useEffect(() => {
    const cur = latest.current;
    const pending =
      cur.title.trim() !== t.title ||
      cur.body.trimEnd() !== t.body ||
      cur.kind !== t.kind ||
      (cur.priority || null) !== t.priority ||
      (cur.due || null) !== t.due;
    if (pending || pendingStatus.current) return;
    setTitle(t.title);
    setBody(t.body);
    setKind(t.kind);
    setPriority(t.priority ?? "");
    setDue(t.due ?? "");
    setStatus(t.status);
  }, [t.updated_at, t.title, t.body, t.kind, t.priority, t.due, t.status]);

  const dirty = title.trim() !== t.title || body.trimEnd() !== t.body || kind !== t.kind || (priority || null) !== t.priority || (due || null) !== t.due;
  // 고치면 잠깐 뒤에 자동 저장한다. 닫기 · 다른 티켓 고르기 · 상태 바꾸기는 그 전에 flush 로 바로 저장한다
  useEffect(() => {
    if (!dirty) return;
    const timer = window.setTimeout(() => void flush(), 900);
    return () => window.clearTimeout(timer);
  }, [dirty, title, body, kind, priority, due, flush]);

  const linked = new Set(t.worktrees.map((w) => w.path));
  const choices = worktrees.filter((w) => w.repo === repoId && !linked.has(w.path));
  const idx = boardTickets.findIndex((x) => x.key === t.key);
  const go = (delta: number) => {
    const next = boardTickets[idx + delta];
    if (next) selectTicket(next.key);
  };
  const runClaude = (path: string) => {
    setTicketsWide(false);
    hm.select(path);
    void hm.newTab(path, "claude");
  };

  return (
    <div className={cn("flex flex-col bg-background", docked ? "min-h-0 flex-1" : "w-[clamp(330px,36vw,520px)] max-w-[62%] shrink-0 border-l")}>
      <div className={cn("flex h-11 shrink-0 items-center gap-1 border-b", docked ? "px-1.5" : "px-3")}>
        {docked && (
          <Button variant="ghost" size="icon-sm" aria-label="목록으로" title="목록으로" onClick={clearTicket}>
            <ArrowLeftIcon className="size-4" />
          </Button>
        )}
        <span className="truncate font-mono text-xs text-muted-foreground">{t.key}</span>
        <Button variant="ghost" size="icon-xs" aria-label="이전 티켓" title="이전 티켓" disabled={idx <= 0} onClick={() => go(-1)}>
          <CaretLeftIcon className="size-3.5" />
        </Button>
        <Button variant="ghost" size="icon-xs" aria-label="다음 티켓" title="다음 티켓" disabled={idx < 0 || idx >= boardTickets.length - 1} onClick={() => go(1)}>
          <CaretRightIcon className="size-3.5" />
        </Button>
        <select
          className="h-7 rounded-md border bg-background px-2 text-xs"
          value={status}
          onChange={(e) => {
            const next = e.target.value;
            if (next === status) return;
            pendingStatus.current = next;
            setStatus(next);
            // moveTicket 이 쓰다 만 고침을 먼저 저장한 뒤 보드의 최신 시각으로 옮긴다
            void moveTicket(latest.current.t, next).then((out) => {
              pendingStatus.current = null;
              setStatus(out ? out.ticket.status : latest.current.t.status);
            });
          }}
        >
          {STATUSES.map((s) => (
            <option key={s}>{s}</option>
          ))}
        </select>
        <div className="flex-1" />
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="삭제"
          onClick={() => askDelete(hm, t)}
        >
          <TrashIcon className="size-4" />
        </Button>
        {!docked && (
          <Button variant="ghost" size="icon-sm" aria-label="닫기" onClick={clearTicket}>
            <XIcon className="size-4" />
          </Button>
        )}
      </div>

      <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-3 text-sm">
        <TitleBox value={title} onChange={setTitle} onBlur={() => dirty && void flush()} />
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <select className="h-7 rounded-md border bg-background px-2" value={kind} onChange={(e) => setKind(e.target.value)}>
            {KINDS.map((k) => (
              <option key={k}>{k}</option>
            ))}
          </select>
          <select className="h-7 rounded-md border bg-background px-2" value={priority} onChange={(e) => setPriority(e.target.value)}>
            <option value="">중요도 없음</option>
            {PRIORITIES.map((p) => (
              <option key={p}>{p}</option>
            ))}
          </select>
          <Input type="date" className="h-7 w-36 text-xs" value={due} onChange={(e) => setDue(e.target.value)} />
          <span className="ml-auto self-center text-2xs text-muted-foreground/80" aria-live="polite">
            {dirty ? "저장 중…" : "자동 저장"}
          </span>
        </div>

        {editing ? (
          <textarea
            className="min-h-32 w-full resize-y rounded-md border bg-background p-2 text-sm outline-none focus-visible:border-ring"
            value={body}
            onChange={(e) => setBody(e.target.value)}
            onBlur={() => dirty && void flush()}
            placeholder="본문 (Markdown)"
          />
        ) : (
          <div className="thm-chat-md min-h-16 cursor-text rounded-md border border-transparent p-1 hover:border-border" onClick={() => setEditing(true)}>
            {t.body ? (
              <MarkdownPreview
                host={hm.services.host}
                worktree={t.worktrees[0]?.path ?? repoPath}
                file=""
                text={t.body}
                scroller={() => null}
                openFile={() => undefined}
                openUrl={(url) => void hm.services.host.openUrl?.(url)}
                notice={() => undefined}
              />
            ) : (
              <span className="text-xs text-muted-foreground">본문을 눌러 적어 보세요.</span>
            )}
          </div>
        )}

        <section>
          <div className="mb-1 flex items-center justify-between gap-2">
            <h3 className="text-xs font-semibold text-muted-foreground">워크트리</h3>
            <Button
              variant="ghost"
              size="xs"
              className="h-6 gap-1 px-1.5 text-xs text-muted-foreground"
              title="이 티켓에 연결할 새 워크트리를 만들어요"
              onClick={() => {
                void flush();
                hm.setDialog({ kind: "new-worktree", repo: repoId, ticketKey: t.key, ticketTitle: t.title });
              }}
            >
              <PlusIcon className="size-3" />
              새 워크트리
            </Button>
          </div>
          <div className="space-y-1">
            {t.worktrees.map((w) => {
              const info = worktrees.find((x) => x.path === w.path);
              return (
                <div key={w.path} className="flex items-center gap-2 rounded-md border px-2 py-1.5 text-xs">
                  <AgentDot sessions={sessions} path={w.path} />
                  <div className="min-w-0 flex-1">
                    <div className="truncate">{branchOf(info, w.path)}</div>
                    <div className="truncate text-2xs text-muted-foreground">{w.path}</div>
                  </div>
                  {info ? (
                    <>
                      <Button
                        variant="ghost"
                        size="icon-xs"
                        aria-label="이 워크트리에서 claude 실행"
                        title="이 워크트리에서 claude 실행"
                        onClick={() => runClaude(w.path)}
                      >
                        <TerminalWindowIcon className="size-3.5" />
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-xs"
                        aria-label="워크트리 열기"
                        title="워크트리 열기"
                        onClick={() => {
                          setTicketsWide(false);
                          hm.select(w.path);
                        }}
                      >
                        <ArrowSquareOutIcon className="size-3.5" />
                      </Button>
                    </>
                  ) : (
                    <span className="text-2xs text-muted-foreground">없는 워크트리</span>
                  )}
                  <Button variant="ghost" size="icon-xs" aria-label="연결 풀기" title="연결 풀기" onClick={() => void unlinkWorktree(t.key, w.path)}>
                    <XIcon className="size-3" />
                  </Button>
                </div>
              );
            })}
          </div>
          {choices.length > 0 && (
            <div className="mt-1.5 flex gap-1">
              <select className="h-7 min-w-0 flex-1 rounded-md border bg-background px-2 text-xs" value={pick} onChange={(e) => setPick(e.target.value)}>
                <option value="">워크트리 고르기</option>
                {choices.map((w) => (
                  <option key={w.path} value={w.path}>
                    {branchOf(w, w.path)}
                  </option>
                ))}
              </select>
              <Button
                size="sm"
                className="h-7 text-xs"
                disabled={!pick}
                onClick={() =>
                  void linkWorktree(t.key, pick, repoId).then((out) => {
                    if (out) setPick("");
                  })
                }
              >
                연결
              </Button>
            </div>
          )}
        </section>

        <section>
          <h3 className="mb-1 text-xs font-semibold text-muted-foreground">댓글</h3>
          <div className="space-y-2">
            {detail.comments.map((c) => (
              <div key={c.id} className="rounded-md bg-muted/40 px-2 py-1.5 text-xs">
                <div className="mb-0.5 text-2xs text-muted-foreground">
                  {c.author} · {shortTime(c.created_at)}
                </div>
                <div className="whitespace-pre-wrap">{c.body}</div>
              </div>
            ))}
            <form
              className="flex gap-1"
              onSubmit={async (e) => {
                e.preventDefault();
                if (!comment.trim()) return;
                const out = await commentTicket(t.key, comment);
                if (out) setComment("");
              }}
            >
              <textarea
                className="min-h-9 min-w-0 flex-1 resize-y rounded-md border bg-background px-2 py-1 text-xs outline-none focus-visible:border-ring"
                placeholder="댓글"
                value={comment}
                onChange={(e) => setComment(e.target.value)}
              />
              <Button type="submit" size="sm" className="h-7 self-end text-xs" disabled={!comment.trim()}>
                남기기
              </Button>
            </form>
          </div>
        </section>

        <section>
          <h3 className="mb-1 text-xs font-semibold text-muted-foreground">이력</h3>
          <div className="space-y-1 text-2xs text-muted-foreground">
            {detail.changes.map((c) => (
              <div key={c.id}>
                <span>{shortTime(c.created_at)}</span>{" "}
                {c.items.map((i, idx) => (
                  <span key={idx}>
                    {idx > 0 && ", "}
                    <span className="text-foreground">{i.label}</span>
                    {i.field === "body" ? " 바뀜" : i.from && i.to ? ` ${i.from} → ${i.to}` : i.to ? `: ${i.to} 연결` : " 연결 해제"}
                  </span>
                ))}
              </div>
            ))}
            {detail.changes.length === 0 && <span>아직 바뀐 것이 없어요.</span>}
          </div>
        </section>
      </div>
    </div>
  );
}
