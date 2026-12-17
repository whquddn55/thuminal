// 티켓 보드: 저장소마다 하나. 보드/목록, 세 상태 열, 오른쪽 상세 시트.

import { ArrowSquareOutIcon, PlusIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useMemo, useState } from "react";
import { useStore } from "zustand";

import type { SessionInfo, Ticket, TicketDetail, WorktreeInfo } from "@thuminal/term-core";

import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import MarkdownPreview from "../markdown";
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
  selectTicket,
  setTicketView,
  switchRepo,
  unlinkWorktree,
  updateTicket,
  useTicketBoard,
} from "./board";

const STATUSES = ["할 일", "진행 중", "완료"];
const KINDS = ["작업", "결함", "스토리"];
const PRIORITIES = ["높음", "보통", "낮음"];

function shortTime(iso: string): string {
  return iso.slice(0, 10);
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

/** 보드에 얹을 세션/워크트리 정보. 지금 보드 호스트 모델에서 읽는다 */
function useHostModel(root: AppModel, hostKey: string) {
  const hm = root.hostModel(hostKey) ?? root;
  const worktrees = useStore(hm.store, (s) => s.worktrees);
  const sessionMap = useStore(hm.store, (s) => s.sessions);
  const repos = useStore(hm.store, (s) => s.repos);
  const sessions = useMemo(() => Object.values(sessionMap), [sessionMap]);
  return { hm, worktrees, sessions, repos };
}

export function TicketsScreen() {
  const root = useModel();
  const { open, hostKey, repo, board, detail, loading, error, view } = useTicketBoard();
  const { hm, worktrees, sessions, repos } = useHostModel(root, hostKey);
  const [search, setSearch] = useState("");
  const [priority, setPriority] = useState("전체");
  const [linked, setLinked] = useState<"all" | "linked" | "none">("all");
  const [listStatus, setListStatus] = useState("전체");
  const [creating, setCreating] = useState<string | null>(null);

  if (!open || !repo) return null;

  const tickets = (board?.tickets ?? []).filter((t) => {
    const q = search.trim().toLowerCase();
    if (q && !t.key.toLowerCase().includes(q) && !t.title.toLowerCase().includes(q)) return false;
    if (priority !== "전체" && (t.priority ?? "없음") !== priority) return false;
    if (linked === "linked" && t.worktrees.length === 0) return false;
    if (linked === "none" && t.worktrees.length > 0) return false;
    return true;
  });

  const move = (key: string, status: string) => {
    const t = board?.tickets.find((x) => x.key === key);
    if (t && t.status !== status) void moveTicket(t, status);
  };

  return (
    <div className="fixed inset-0 z-50 flex flex-col bg-background text-foreground" data-host={hostKey}>
      <header className="flex h-12 shrink-0 items-center gap-2 border-b px-3">
        <span className="text-sm font-semibold">티켓</span>
        {repos.length > 1 && (
          <select
            className="h-7 max-w-56 rounded-md border bg-background px-2 text-xs"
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
        )}
        <span className="text-xs text-muted-foreground">{board?.project ? board.project.key : repo.name}</span>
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
        <Input className="h-7 w-44 text-xs" placeholder="키·제목 검색" value={search} onChange={(e) => setSearch(e.target.value)} />
        <select className="h-7 rounded-md border bg-background px-2 text-xs" value={priority} onChange={(e) => setPriority(e.target.value)}>
          <option>전체</option>
          <option>높음</option>
          <option>보통</option>
          <option>낮음</option>
          <option>없음</option>
        </select>
        <select className="h-7 rounded-md border bg-background px-2 text-xs" value={linked} onChange={(e) => setLinked(e.target.value as typeof linked)}>
          <option value="all">워크트리 전체</option>
          <option value="linked">연결됨</option>
          <option value="none">연결 없음</option>
        </select>
        {view === "list" && (
          <select className="h-7 rounded-md border bg-background px-2 text-xs" value={listStatus} onChange={(e) => setListStatus(e.target.value)}>
            <option>전체</option>
            {STATUSES.map((s) => (
              <option key={s}>{s}</option>
            ))}
          </select>
        )}
        <div className="flex-1" />
        <Button variant="ghost" size="icon-sm" aria-label="닫기" onClick={closeTickets}>
          <XIcon className="size-4" />
        </Button>
      </header>

      {error && (
        <div className="flex shrink-0 items-center gap-2 border-b bg-destructive/10 px-3 py-1.5 text-xs text-destructive">
          <span className="min-w-0 flex-1">{error}</span>
          <Button variant="ghost" size="icon-xs" onClick={clearTicketError}>
            <XIcon className="size-3" />
          </Button>
        </div>
      )}

      <div className="relative flex min-h-0 flex-1">
        <div className="min-w-0 flex-1 overflow-auto p-3">
          {loading && !board ? (
            <p className="text-sm text-muted-foreground">불러오는 중…</p>
          ) : view === "board" ? (
            <div className="grid h-full min-h-0 grid-cols-3 gap-3">
              {STATUSES.map((status) => (
                <section
                  key={status}
                  className="flex min-h-0 flex-col rounded-lg border bg-muted/20"
                  onDragOver={(e) => e.preventDefault()}
                  onDrop={(e) => {
                    e.preventDefault();
                    const key = e.dataTransfer.getData("text/ticket");
                    if (key) move(key, status);
                  }}
                >
                  <div className="flex shrink-0 items-center gap-2 px-2.5 py-2 text-xs font-semibold">
                    <span>{status}</span>
                    <span className="text-muted-foreground">{tickets.filter((t) => t.status === status).length}</span>
                    <div className="flex-1" />
                    <Button variant="ghost" size="icon-xs" aria-label={`${status} 티켓 만들기`} onClick={() => setCreating(creating === status ? null : status)}>
                      <PlusIcon className="size-3.5" />
                    </Button>
                  </div>
                  {creating === status && (
                    <InlineCreate
                      onCancel={() => setCreating(null)}
                      onCreate={async (title) => {
                        setCreating(null);
                        await createTicket(status, title);
                      }}
                    />
                  )}
                  <div className="min-h-0 flex-1 space-y-2 overflow-y-auto px-2 pb-2">
                    {tickets
                      .filter((t) => t.status === status)
                      .map((t) => (
                        <TicketCard key={t.key} t={t} worktrees={worktrees} sessions={sessions} onOpen={() => selectTicket(t.key)} onDragStart={(e) => e.dataTransfer.setData("text/ticket", t.key)} />
                      ))}
                  </div>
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

        {detail && <TicketDetailPanel detail={detail} hm={hm} repoId={repo.id} repoPath={repo.path} worktrees={worktrees} sessions={sessions} />}
      </div>
    </div>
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
  onOpen,
  onDragStart,
}: {
  t: Ticket;
  worktrees: WorktreeInfo[];
  sessions: SessionInfo[];
  onOpen: () => void;
  onDragStart: (e: React.DragEvent) => void;
}) {
  return (
    <article
      draggable
      onDragStart={onDragStart}
      onClick={onOpen}
      className="cursor-pointer rounded-md border bg-background p-2.5 shadow-xs hover:border-ring/50"
    >
      <div className="flex items-center gap-1.5 text-2xs text-muted-foreground">
        <span className="font-mono">{t.key}</span>
        <span>·</span>
        <span>{t.kind}</span>
        {t.priority && (
          <>
            <span>·</span>
            <span>{t.priority}</span>
          </>
        )}
        {t.due && (
          <>
            <span>·</span>
            <span>{t.due}</span>
          </>
        )}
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
  );
}

function TicketDetailPanel({
  detail,
  hm,
  repoId,
  repoPath,
  worktrees,
  sessions,
}: {
  detail: TicketDetail;
  hm: AppModel;
  repoId: string;
  repoPath: string;
  worktrees: WorktreeInfo[];
  sessions: SessionInfo[];
}) {
  const t = detail.ticket;
  const [title, setTitle] = useState(t.title);
  const [body, setBody] = useState(t.body);
  const [kind, setKind] = useState(t.kind);
  const [priority, setPriority] = useState(t.priority ?? "");
  const [due, setDue] = useState(t.due ?? "");
  const [comment, setComment] = useState("");
  const [pick, setPick] = useState("");
  const [editing, setEditing] = useState(false);

  useEffect(() => {
    setTitle(t.title);
    setBody(t.body);
    setKind(t.kind);
    setPriority(t.priority ?? "");
    setDue(t.due ?? "");
    setPick("");
    setEditing(false);
  }, [t.key, t.updated_at, t.title, t.body, t.kind, t.priority, t.due]);

  const linked = new Set(t.worktrees.map((w) => w.path));
  const choices = worktrees.filter((w) => w.repo === repoId && !linked.has(w.path));
  const dirty = title !== t.title || body !== t.body || kind !== t.kind || (priority || null) !== t.priority || (due || null) !== t.due;

  return (
    <aside className="flex w-[440px] max-w-[55%] shrink-0 flex-col border-l bg-background">
      <div className="flex h-11 shrink-0 items-center gap-2 border-b px-3">
        <span className="font-mono text-xs text-muted-foreground">{t.key}</span>
        <select
          className="h-7 rounded-md border bg-background px-2 text-xs"
          value={t.status}
          onChange={(e) => void moveTicket(t, e.target.value)}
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
          onClick={async () => {
            if (window.confirm(`${t.key} 티켓을 지울까요?`)) await deleteTicket(t.key);
          }}
        >
          <XIcon className="size-4" />
        </Button>
        <Button variant="ghost" size="icon-sm" aria-label="닫기" onClick={clearTicket}>
          <XIcon className="size-4" />
        </Button>
      </div>

      <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-3 text-sm">
        <Input value={title} onChange={(e) => setTitle(e.target.value)} className="text-sm font-semibold" />
        <div className="flex flex-wrap gap-2 text-xs">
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
          {dirty && (
            <Button
              size="sm"
              className="h-7 text-xs"
              onClick={async () => {
                const out = await updateTicket(t, { title, body, kind, priority: priority || null, due: due || null });
                if (out) setEditing(false);
              }}
            >
              저장
            </Button>
          )}
        </div>

        {editing ? (
          <textarea
            className="min-h-32 w-full resize-y rounded-md border bg-background p-2 text-sm outline-none focus-visible:border-ring"
            value={body}
            onChange={(e) => setBody(e.target.value)}
            placeholder="본문 (Markdown)"
          />
        ) : (
          <div className="min-h-16 cursor-text rounded-md border border-transparent p-1 hover:border-border" onClick={() => setEditing(true)}>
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
          <h3 className="mb-1 text-xs font-semibold text-muted-foreground">워크트리</h3>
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
                    <Button
                      variant="ghost"
                      size="icon-xs"
                      aria-label="워크트리 열기"
                      onClick={() => {
                        closeTickets();
                        hm.select(w.path);
                      }}
                    >
                      <ArrowSquareOutIcon className="size-3.5" />
                    </Button>
                  ) : (
                    <span className="text-2xs text-muted-foreground">없는 워크트리</span>
                  )}
                  <Button variant="ghost" size="icon-xs" aria-label="연결 풀기" onClick={() => void unlinkWorktree(t.key, w.path)}>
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
              <Button size="sm" className="h-7 text-xs" disabled={!pick} onClick={() => void linkWorktree(t.key, pick, repoId)}>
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
                    {i.from && i.to ? ` ${i.from} → ${i.to}` : i.to ? `: ${i.to} 연결` : " 연결 해제"}
                  </span>
                ))}
              </div>
            ))}
            {detail.changes.length === 0 && <span>아직 바뀐 것이 없어요.</span>}
          </div>
        </section>
      </div>
    </aside>
  );
}
