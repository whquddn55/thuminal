// 티켓 보드 화면 상태. AppModel(zustand) 밖에 두고 보드를 열 때와 TicketsChanged 가 왔을 때만 읽는다.

import { create } from "zustand";

import type { HostApi, RepoInfo, TicketBoard, TicketDetail, TicketOp } from "@thuminal/term-core";

import type { AppModel } from "../store";

type View = "board" | "list";
const VIEW_KEY = "thuminal.tickets.view";

function loadView(): View {
  try {
    return localStorage.getItem(VIEW_KEY) === "list" ? "list" : "board";
  } catch {
    return "board";
  }
}

interface BoardState {
  open: boolean;
  /** 메인 면을 덮는 큰 보드로 보는 중. 아니면 오른쪽 사이드바 자리에 목록으로 둔다 */
  wide: boolean;
  hostKey: string;
  repo: RepoInfo | null;
  board: TicketBoard | null;
  detail: TicketDetail | null;
  loading: boolean;
  error: string | null;
  view: View;
}

const initial: BoardState = { open: false, wide: false, hostKey: "", repo: null, board: null, detail: null, loading: false, error: null, view: loadView() };

export const useTicketBoard = create<BoardState>(() => initial);

let host: HostApi | null = null;
let loadSeq = 0;
let detailSeq = 0;
/** 지금 열린 티켓 상세가 쓰다 만 고침을 저장하는 함수. 상세가 열리면 등록하고 닫히면 뺀다 */
let flushDetail: (() => Promise<boolean>) | null = null;

/** 상세 패널이 자기 자동 저장 함수를 등록한다. 돌려준 함수로 등록을 푼다 */
export function registerDetailFlusher(fn: () => Promise<boolean>) {
  flushDetail = fn;
  return () => {
    if (flushDetail === fn) flushDetail = null;
  };
}

async function flushPending(): Promise<boolean> {
  if (!flushDetail) return true;
  try {
    return await flushDetail();
  } catch {
    return false;
  }
}

const set = useTicketBoard.setState;
const get = useTicketBoard.getState;

export function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

function applyDetail(detail: TicketDetail) {
  const { board, detail: cur } = get();
  if (cur?.ticket.key === detail.ticket.key) set({ detail });
  if (!board) return;
  // 다른 저장소 보드로 바뀐 뒤 늦게 온 옛 티켓 응답은 보드에 섞지 않는다
  if (board.project && board.project.repo !== detail.ticket.repo) return;
  const i = board.tickets.findIndex((t) => t.key === detail.ticket.key);
  const tickets = i >= 0 ? board.tickets.map((t) => (t.key === detail.ticket.key ? detail.ticket : t)) : [detail.ticket, ...board.tickets];
  set({ board: { ...board, tickets } });
}

async function reload() {
  const { repo } = get();
  if (!host || !repo) return;
  const seq = ++loadSeq;
  set({ loading: true });
  try {
    const board = (await host.ticket({ op: "board", repo: repo.id, repo_path: repo.path })) as TicketBoard;
    if (seq !== loadSeq) return;
    set({ board, loading: false, error: null });
    if (get().detail) await loadDetail(get().detail!.ticket.key, false);
  } catch (e) {
    if (seq === loadSeq) set({ loading: false, error: errText(e) });
  }
}

async function loadDetail(key: string, showError = true) {
  if (!host) return;
  const seq = ++detailSeq;
  try {
    const detail = (await host.ticket({ op: "ticket", key })) as TicketDetail;
    if (seq === detailSeq) set({ detail });
  } catch (e) {
    if (showError && seq === detailSeq) set({ error: errText(e) });
  }
}

export function openTickets(model: AppModel, repo: RepoInfo) {
  void flushDetail?.();
  host = model.services.host;
  loadSeq++;
  detailSeq++;
  set({ open: true, wide: false, hostKey: model.hostKey, repo, board: null, detail: null, loading: true, error: null });
  void reload();
}

export function closeTickets() {
  void flushDetail?.();
  loadSeq++;
  detailSeq++;
  set({ open: false, detail: null, error: null });
}

/** 큰 보드로 펴거나 오른쪽 자리로 되돌린다. 보던 티켓은 그대로 둔다 */
export function setTicketsWide(wide: boolean) {
  set({ wide });
}

export function switchRepo(model: AppModel, repo: RepoInfo) {
  void flushDetail?.();
  host = model.services.host;
  const { view } = get();
  loadSeq++;
  detailSeq++;
  set({ hostKey: model.hostKey, repo, board: null, detail: null, loading: true, error: null, view });
  void reload();
}

export function setTicketView(view: View) {
  try {
    localStorage.setItem(VIEW_KEY, view);
  } catch {
    // 저장하지 못해도 화면은 바뀐다
  }
  set({ view });
}

export function selectTicket(key: string) {
  void flushDetail?.();
  // 보던 상세는 새것이 올 때까지 둔다 (비우면 오른쪽 자리에서 목록이 깜빡인다)
  set({ error: null });
  void loadDetail(key);
}

export function clearTicket() {
  void flushDetail?.();
  detailSeq++;
  set({ detail: null });
}

export function clearTicketError() {
  set({ error: null });
}

/** 다른 창에서 바뀌었다. 열린 보드가 이 저장소 것이면 다시 읽는다 */
export function ticketsChanged(hostKey: string, repo: string) {
  const s = get();
  if (s.open && s.hostKey === hostKey && s.repo?.id === repo) void reload();
}

async function mutate(op: TicketOp) {
  if (!host) return null;
  try {
    const out = (await host.ticket(op)) as TicketDetail | null;
    if (out) applyDetail(out);
    set({ error: null });
    return out;
  } catch (e) {
    set({ error: errText(e) });
    // 다른 곳에서 먼저 고쳤을 수 있다. 최신 것을 다시 읽는다
    if (String(e).includes("먼저 고친") || errText(e).includes("먼저 고친")) void reload();
    return null;
  }
}

export async function createTicket(status: string, title: string) {
  const { repo } = get();
  if (!repo || !title.trim()) return null;
  if (!(await flushPending())) return null;
  const d = await mutate({ op: "create", repo: repo.id, repo_path: repo.path, title, status });
  if (d) {
    detailSeq++;
    set({ detail: d });
  }
  return d;
}

export function updateTicket(t: TicketDetail["ticket"], patch: { title: string; body: string; kind: string; priority: string | null; due: string | null }) {
  return mutate({ op: "update", key: t.key, ...patch, expect_updated_at: t.updated_at });
}

export async function moveTicket(t: TicketDetail["ticket"], status: string) {
  if (!(await flushPending())) return null;
  // 상세의 자동 저장이 먼저 끝났으면 보드의 최신 시각으로 옮긴다
  const cur = get().board?.tickets.find((x) => x.key === t.key) ?? t;
  if (cur.status === status) return null;
  return mutate({ op: "move", key: cur.key, status, expect_updated_at: cur.updated_at });
}

export async function commentTicket(key: string, body: string) {
  if (!(await flushPending())) return null;
  return mutate({ op: "comment", key, body });
}

export async function linkWorktree(key: string, path: string, repo: string) {
  if (!(await flushPending())) return null;
  return mutate({ op: "link_worktree", key, path, repo });
}

export async function unlinkWorktree(key: string, path: string) {
  if (!(await flushPending())) return null;
  return mutate({ op: "unlink_worktree", key, path });
}

export async function deleteTicket(key: string) {
  if (!host) return false;
  try {
    // 자동 저장이 날아가는 중이면 먼저 끝낸다 (끝난 뒤 삭제 응답이 되살리지 않게)
    await flushPending();
    await host.ticket({ op: "delete", key });
    const { board, detail } = get();
    detailSeq++;
    set({
      board: board ? { ...board, tickets: board.tickets.filter((t) => t.key !== key) } : board,
      detail: detail?.ticket.key === key ? null : detail,
      error: null,
    });
    return true;
  } catch (e) {
    set({ error: errText(e) });
    return false;
  }
}
