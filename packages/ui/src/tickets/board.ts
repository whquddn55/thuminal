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
  hostKey: string;
  repo: RepoInfo | null;
  board: TicketBoard | null;
  detail: TicketDetail | null;
  loading: boolean;
  error: string | null;
  view: View;
}

const initial: BoardState = { open: false, hostKey: "", repo: null, board: null, detail: null, loading: false, error: null, view: loadView() };

export const useTicketBoard = create<BoardState>(() => initial);

let host: HostApi | null = null;
let loadSeq = 0;

const set = useTicketBoard.setState;
const get = useTicketBoard.getState;

export function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

function applyDetail(detail: TicketDetail) {
  const { board, detail: cur } = get();
  if (cur?.ticket.key === detail.ticket.key) set({ detail });
  if (!board) return;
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
  try {
    const detail = (await host.ticket({ op: "ticket", key })) as TicketDetail;
    set({ detail });
  } catch (e) {
    if (showError) set({ error: errText(e) });
  }
}

export function openTickets(model: AppModel, repo: RepoInfo) {
  host = model.services.host;
  loadSeq++;
  set({ open: true, hostKey: model.hostKey, repo, board: null, detail: null, loading: true, error: null });
  void reload();
}

export function closeTickets() {
  loadSeq++;
  set({ open: false, detail: null, error: null });
}

export function switchRepo(model: AppModel, repo: RepoInfo) {
  host = model.services.host;
  const { view } = get();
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
  set({ detail: null, error: null });
  void loadDetail(key);
}

export function clearTicket() {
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

export function createTicket(status: string, title: string) {
  const { repo } = get();
  if (!repo || !title.trim()) return Promise.resolve(null);
  return mutate({ op: "create", repo: repo.id, repo_path: repo.path, title, status }).then((d) => {
    if (d) set({ detail: d });
    return d;
  });
}

export function updateTicket(t: TicketDetail["ticket"], patch: { title: string; body: string; kind: string; priority: string | null; due: string | null }) {
  return mutate({ op: "update", key: t.key, ...patch, expect_updated_at: t.updated_at });
}

export function moveTicket(t: TicketDetail["ticket"], status: string) {
  return mutate({ op: "move", key: t.key, status, expect_updated_at: t.updated_at });
}

export function commentTicket(key: string, body: string) {
  return mutate({ op: "comment", key, body });
}

export function linkWorktree(key: string, path: string, repo: string) {
  return mutate({ op: "link_worktree", key, path, repo });
}

export function unlinkWorktree(key: string, path: string) {
  return mutate({ op: "unlink_worktree", key, path });
}

export async function deleteTicket(key: string) {
  if (!host) return false;
  try {
    await host.ticket({ op: "delete", key });
    const { board, detail } = get();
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
