// 에이전트 칸의 대화 보기: 터미널 원본 대신 대화 기록을 메시지 · 도구 줄로 그린다.
//
// - 모양은 AI 채팅 웹 화면을 따른다: 사용자 글은 오른쪽 말풍선, 답과 도구 줄은 왼쪽.
// - 내용은 데몬이 claude 대화 기록을 정규화해 준 조각이다 (`chat-state.ts`). 글자 하나씩 흘러나오지는 않고,
//   claude 가 조각(답 한 덩이, 도구 호출 하나)을 끝낼 때마다 한 줄씩 늘어난다.
// - 입력은 그 세션의 터미널로 그대로 간다 (claude 는 같은 TUI 로 돌고 있다). 그래서 [원본] 으로 바꾸면 같은 대화가 보인다.
// - 터미널을 그리지 않으므로 이 화면은 세션 크기(열 · 줄)를 건드리지 않는다. 폰과 데스크톱이 같은 세션을 같이 봐도 된다.
// - claude 가 묻는 창(AskUserQuestion)은 기록의 도구 입력으로 카드를 그리고 단추로 답한다.
// - 입력창의 `/model 값` · `/effort 값` 은 그대로 보낸다 (값을 붙이면 claude 가 고르는 창을 띄우지 않고 기본값으로도 저장한다. Orca 와 같다).
//   상태 줄 드롭다운은 claude 빠른 모델 고르기 창(⌥P)으로 그 세션에만 적용한다 (`model-picker.ts`).
//   claude 가 터미널 화면에만 띄우는 창(/resume, /config …)은 [원본] 에서 다룬다. 화면 글을 읽어 옮기지 않는다.

import { ArrowDownIcon, ArrowUpIcon, CaretRightIcon, CheckIcon, CopyIcon, FileIcon, ImageIcon, PaperclipIcon, StopIcon, TerminalWindowIcon, XIcon } from "@phosphor-icons/react";
import { Fragment, lazy, memo, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";

import { type AgentInfo, type ChatStatus, type HostApi, isWorktreeWorkspace, KEYS_PROTOCOL_MINOR, type KeyStep, PASTE_FILE_PROTOCOL_MINOR, type PendingRequest, type SessionId, type WorkspaceId } from "@thuminal/term-core";

import { agentsText, agentStatus, backgroundOf, taskLabels } from "../agent-status";
import { appBridge } from "../app-bridge";
import { Button } from "../components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger } from "../components/ui/dropdown-menu";
import { PhotoLightbox } from "../ImagePanel";
import { matchFiles } from "../file-match";
import { findLinks, type LinkTarget } from "../links";
import { cn } from "../lib/utils";
import { primaryMod, usesTouchKeyboard } from "../platform";
import { BackgroundChip, StatusIndicator } from "../Sidebar";
import { useApp, useModel } from "../store";
import { toBase64 } from "../terminal-controller";
import { type ChatDraft, chatFeed, type ChatFeed, chatViewStore, draftKey, useDraftSync, flatText as flat, loadDraft, type PendingSend, saveDraft, useAgentSessions, useChat, useClaudeCommands, useClaudeModels } from "./chat-state";
import { claudeCommands, commandTags, currentModelChoice, effortChoices, modelLabel, needsArg, profileModelChoices, SEED_EFFORTS, SEED_MODELS, type SlashChoice, type SlashCommand, type SlashItem, slashContext, tokenLabel, unknownCommand } from "./slash";
import { applySessionPick } from "./model-picker";
import { type Changes, usePicks } from "./picks";
import { ansiPieces, isPermissionMenu, parseTuiMenu, permissionLabel, rewindKeys, sameAsBox, type TuiMenu } from "./tui-menu";
import { type Answer, answerKeys, answersInput, buildTimeline, dropAbandoned, duration, permissionDetail, type Question, questionsOf, questionsOfInput, type Row, rowsTokens, type ToolCall, toolSummary, turnParts, tuiInputBox } from "./timeline";

const Markdown = lazy(() => import("../markdown"));

/** 키를 이어 보낼 때 사이 틈 (claude 묻는 창이 다음 화면을 그릴 시간) */
const KEY_GAP_MS = 180;

/** 칸을 오가거나 원본으로 바뀌었다 돌아와도 읽던 자리를 지킨다 (세션마다 대화 피드 하나) */
const scrollMemory = new WeakMap<ChatFeed, { top: number; atBottom: boolean }>();

export interface ChatActions {
  openFile: (file: string, line?: number) => void;
  openUrl: (url: string, inApp: boolean) => void;
  notice: (text: string) => void;
}

/** 지난 때를 `방금` · `12분 전` · `3시간 전` · `5일 전` 으로 */
function agoLabel(at: number): string {
  const m = Math.max(0, Math.round((Date.now() - at) / 60000));
  if (m < 1) return "방금";
  if (m < 60) return `${m}분 전`;
  if (m < 1440) return `${Math.floor(m / 60)}시간 전`;
  return `${Math.floor(m / 1440)}일 전`;
}

type FlowItem = { kind: "user"; row: Row } | { kind: "turn"; id: string; rows: Row[] } | { kind: "notice"; row: Row };

/** 대화 조각을 사용자 말과 한 차례(답 · 도구 호출) 카드로 묶는다. 안내 줄은 카드 밖에 둔다 */
function groupFlow(rows: Row[]): FlowItem[] {
  const out: FlowItem[] = [];
  let turn: Row[] = [];
  const flush = () => {
    if (!turn.length) return;
    out.push({ kind: "turn", id: `turn:${turn[0].id}`, rows: turn });
    turn = [];
  };
  for (const row of rows) {
    if (row.kind === "user") {
      flush();
      out.push({ kind: "user", row });
    } else if (row.kind === "notice") {
      flush();
      out.push({ kind: "notice", row });
    } else turn.push(row);
  }
  flush();
  return out;
}

/** 멈춘 뒤 claude 가 글을 입력창에 되돌려 놓았는지 보는 때 (앞 확인부터 잰 ms) */
const RESTORE_CHECKS_MS = [350, 500, 800];

/** 화면 한 점에 있는 글자의 링크 (주소 · 경로)와 그 글자 범위. 그 글자가 든 덩이(문단 · 코드 · 칸)의 글 전체에서 찾는다 */
function linkHit(x: number, y: number): { target: LinkTarget; range: Range } | null {
  const doc = document as Document & {
    caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node; offset: number } | null;
    caretRangeFromPoint?: (x: number, y: number) => Range | null;
  };
  const pos = doc.caretPositionFromPoint?.(x, y);
  const range = pos ? null : doc.caretRangeFromPoint?.(x, y);
  const node = pos?.offsetNode ?? range?.startContainer;
  const offset = pos?.offset ?? range?.startOffset ?? 0;
  if (!node || node.nodeType !== Node.TEXT_NODE) return null;
  const block = node.parentElement?.closest("pre, code, p, li, td, th, h1, h2, h3, h4, h5, h6, blockquote, div");
  if (!block) return null;
  const before = document.createRange();
  before.setStart(block, 0);
  before.setEnd(node, offset);
  const at = before.toString().length;
  const hit = findLinks(block.textContent ?? "").find((l) => l.start <= at && at < l.end);
  if (!hit) return null;
  // 덩이 글자 자리를 글자 마디 자리로 바꿔 범위를 만든다
  const out = document.createRange();
  const walk = document.createTreeWalker(block, NodeFilter.SHOW_TEXT);
  let seen = 0;
  for (let t = walk.nextNode() as Text | null; t; t = walk.nextNode() as Text | null) {
    const len = t.data.length;
    if (seen <= hit.start && hit.start <= seen + len) out.setStart(t, hit.start - seen);
    if (seen <= hit.end && hit.end <= seen + len) {
      out.setEnd(t, hit.end - seen);
      break;
    }
    seen += len;
  }
  return { target: hit.target, range: out };
}

/** 누른 자리가 정말 그 글자 위인지 (글 옆 빈 곳을 눌러도 가장 가까운 글자가 잡힌다). 손끝 폭만큼 넉넉히 본다 */
function onText(range: Range, x: number, y: number): boolean {
  return [...range.getClientRects()].some((r) => x >= r.left - 8 && x <= r.right + 8 && y >= r.top - 8 && y <= r.bottom + 8);
}

type HighlightRegistry = { set: (name: string, h: unknown) => void; delete: (name: string) => void };
/** ⌘ 를 누르고 올린 링크에 밑줄 (CSS Custom Highlight). 없는 브라우저면 아무것도 하지 않는다 */
function showLinkHover(range: Range | null) {
  const reg = (globalThis.CSS as unknown as { highlights?: HighlightRegistry } | undefined)?.highlights;
  const Hl = (globalThis as unknown as { Highlight?: new (r: Range) => unknown }).Highlight;
  if (!reg || !Hl) return;
  if (range) reg.set("thm-link", new Hl(range));
  else reg.delete("thm-link");
}

/** 메시지 uuid (구조화 세션에서 대기 · 취소를 짝짓는다) */
function newUuid(): string {
  const c = globalThis.crypto;
  if (c && typeof c.randomUUID === "function") return c.randomUUID();
  const h = () => Math.random().toString(16).slice(2, 10).padEnd(8, "0");
  return `${h()}-${h().slice(0, 4)}-4${h().slice(0, 3)}-8${h().slice(0, 3)}-${h()}${h().slice(0, 4)}`;
}

/** 세션에 키 · 글을 보내는 것들. 구조화 세션은 TUI 키 대신 claude 제어 요청 · chat_send 로 보낸다 */
function useSender(host: HostApi, hostKey: string, session: SessionId, feed: ChatFeed, structured: boolean) {
  return useMemo(() => {
    let reclaims = 0;
    // 마지막으로 보낸 슬래시 명령. 요약(`/compact`) 중에 멈추면 claude 가 이 명령을 자기 입력창에 되돌려 놓는다
    let lastCommand: string | null = null;
    // 대화 보기는 터미널에 붙지 않는다. 붙은 세션에만 닿는 `input` 대신 요청(`send_text`)으로 넣는다
    const raw = (text: string) => host.sendText(session, text);
    // 틈을 두고 차례로 넣는다. 화면이 하나씩 보내면 보내고 바로 나갔을 때 반만 들어가므로 데몬에 통째로 맡긴다 (옛 데몬에만 하나씩)
    const run = async (steps: KeyStep[], askedAt?: number) => {
      if (host.sendKeys && (chatViewStore.getState().minor[hostKey] ?? 0) >= KEYS_PROTOCOL_MINOR) return host.sendKeys(session, steps, askedAt);
      for (const s of steps) {
        await raw(s.text);
        if (s.wait_ms) await new Promise((r) => setTimeout(r, s.wait_ms));
      }
    };
    /** `askedAt` 을 주면 그때부터 묻던 것을 아직 묻고 있을 때만 넣는다 (두 번 누른 답이 다음 창이나 새 메시지로 가지 않게) */
    const keys = (list: string[], askedAt?: number) => run(list.map((text, i) => ({ text, wait_ms: i < list.length - 1 ? KEY_GAP_MS : 0 })), askedAt);
    const control = (c: Parameters<HostApi["chatControl"]>[1]) => host.chatControl(session, c);
    return {
      raw,
      keys,
      /**
       * 입력창에 글을 넣고 Enter. 여러 줄이나 긴 글은 붙여넣기로 감싸 한 번에 넣는다.
       * 구조화 세션은 `priority` 로 지금 턴에 끼어들기(`now`, steer) · 줄 세우기(`later`, queue)를 고른다
       */
      prompt: async (text: string, images: ChatDraft["images"] = [], priority: "now" | "next" | "later" = "now") => {
        // 슬래시 명령은 기록에 사용자 글로 남지 않는다
        lastCommand = text.startsWith("/") ? text.trim() : null;
        if (structured) {
          const uuid = newUuid();
          if (!text.startsWith("/")) feed.addPending(text, images, uuid);
          else for (const i of images) URL.revokeObjectURL(i.url);
          await host.chatSend(session, { text, images: images.map((i) => i.path), uuid, priority });
          return;
        }
        if (!text.startsWith("/")) feed.addPending(text, images);
        else for (const i of images) URL.revokeObjectURL(i.url);
        // 그림은 파일 경로를 붙여 넣으면 claude 가 그 자리에 `[Image #N]` 을 넣는다 (터미널에 그림을 붙여 넣을 때와 같다).
        // 입력창 글의 `[Image #N]` 자리마다 그 그림을 붙여 넣는다. 글에 자리가 없는 그림은 맨 앞에 붙인다
        const byNo = new Map(images.flatMap((i) => (i.n ? [[i.n, i] as const] : [])));
        const parts = text.split(/(\[Image #\d+\])/);
        const placed = new Set(parts.flatMap((p) => /^\[Image #(\d+)\]$/.exec(p)?.[1] ?? []).map(Number).filter((n) => byNo.has(n)));
        const lead = images.filter((i) => !i.n || !placed.has(i.n));
        const steps: KeyStep[] = [];
        const type = (text: string, wait_ms = 0) => void steps.push({ text, wait_ms });
        const pasteImages = (list: ChatDraft["images"]) => type(`\x1b[200~${list.map((i) => i.path).join(" ")}\x1b[201~`, 600);
        if (lead.length) {
          pasteImages(lead);
          if (!text.trim()) {
            type("\r");
            return run(steps);
          }
          type(" ");
        }
        // 셸 모드: claude 는 빈 입력창에 `!` 를 쳐야 셸 모드로 바뀐다 (붙여 넣은 `!` 는 글자다). `!` 를 먼저 치고 나머지를 넣는다
        const shell = text.startsWith("!") && !images.length;
        if (shell) {
          type("!", 120);
          parts[0] = parts[0].slice(1);
        }
        for (const part of parts) {
          const no = /^\[Image #(\d+)\]$/.exec(part)?.[1];
          const img = no ? byNo.get(Number(no)) : undefined;
          if (img) {
            pasteImages([img]);
            continue;
          }
          if (!part) continue;
          const typed = !part.includes("\n") && part.length <= 400;
          // 붙여 넣은 글을 claude 가 받아 그릴 시간을 준다 (Orca 도 붙여넣기 뒤 0.5초 기다린다)
          if (typed) type(part, 80);
          else type(`\x1b[200~${part}\x1b[201~`, 500);
        }
        // claude 는 `\` 로 끝난 입력에서 Enter 를 줄바꿈으로 읽는다 (보내지 않는다). 빈칸 하나를 붙이면 보내고, claude 가 끝 빈칸은 뗀다
        if (/\\$/.test(text)) type(" ");
        type("\r");
        await run(steps);
      },
      interrupt: () =>
        structured ? control({ op: "interrupt", cancel_queued: false }).then(() => undefined) : raw("\x1b"),
      /**
       * 되감기에서 대화를 되돌리면 claude 는 그 글을 자기 입력창에 되돌려 놓는다. 그 글이 기록의 사용자 글이면
       * claude 입력창은 비우고(⌃C) 그 글을 돌려준다 (대화 보기 입력창에 넣는다). 그 글부터 뒤는 화면에서 감춘다
       */
      reclaimRewound: async (): Promise<string | null> => {
        if (structured) return null;
        for (const wait of RESTORE_CHECKS_MS) {
          await new Promise((r) => setTimeout(r, wait));
          const box = tuiInputBox(await host.readScreen(session, false).catch(() => ""));
          const want = box ? flat(box) : "";
          if (!want) continue;
          const hit = [...feed.get().items].reverse().find((i) => i.type === "user" && flat(i.text) === want);
          if (hit?.type !== "user") continue;
          await raw("\x03");
          feed.hideFrom(hit.id);
          return hit.text;
        }
        return null;
      },
      /**
       * 일하는 claude 를 멈춘다. 막 보낸 글을 답이 나오기 전에 멈추면 claude 는 그 글을 자기 입력창에 되돌려 놓는다.
       * 그대로 두면 다음에 보내는 글이 그 뒤에 붙으므로, claude 입력창은 비우고(⌃C) 그 글을 돌려준다 (대화 보기 입력창에 넣는다).
       * 화면의 입력창 글이 우리가 보낸 글과 같을 때만 한다 (claude 가 흐리게 보이는 제안 글 · 터미널에서 직접 친 글은 건드리지 않는다)
       */
      interruptAndReclaim: async (): Promise<ChatDraft | null> => {
        if (structured) {
          // 줄 서 있던 것들은 interrupt 의 cancel_queued 로 취소하고 입력창으로 거두어 돌려준다
          const pend = [...feed.get().pending];
          const taken = pend.map((p) => feed.takePending(p.id) ?? p);
          await control({ op: "interrupt", cancel_queued: true }).catch(() => undefined);
          if (!taken.length) return null;
          return { text: taken.map((p) => p.text).filter(Boolean).join("\n"), images: taken.flatMap((p) => p.images) };
        }
        // 잇달아 멈추면 맨 나중 것만 입력창을 비운다 (⌃C 가 두 번 가면 claude 가 끝난다)
        const mine = ++reclaims;
        await raw("\x1b");
        for (const wait of RESTORE_CHECKS_MS) {
          await new Promise((r) => setTimeout(r, wait));
          const box = tuiInputBox(await host.readScreen(session, false).catch(() => ""));
          if (mine !== reclaims) return null;
          if (!box) continue;
          const want = flat(box);
          const withImage = /\[Image #\d+\]/.test(box);
          if (!want && !withImage) continue;
          // 멈춘 요약 명령: 인자 없이 보냈으면 claude 가 흐린 인자 안내(`<optional custom summarization instructions>`)를 뒤에 붙여 보인다
          const cmd = lastCommand && flat(lastCommand);
          if (cmd && (want === cmd || want.startsWith(`${cmd}<`))) {
            const back = lastCommand!;
            lastCommand = null;
            await raw("\x03");
            return { text: back, images: [] };
          }
          const snap = feed.get();
          // 줄 서 있던 글 여럿은 한 덩어리로 돌아온다. 끝에서부터 이어 붙여 같은 것을 찾는다
          const tail = <T,>(list: T[], text: (x: T) => string): T[] | null => {
            for (let k = 1; k <= list.length; k++) {
              const run = list.slice(-k);
              if (flat(run.map(text).join("")) === want) return run;
            }
            return null;
          };
          const pending = tail(snap.pending, (p) => p.text);
          // 그림만 보낸 글은 글이 비어 있어 그림 표시로 가린다
          if (pending && !want && !pending.some((p) => p.images.length)) continue;
          const sent = pending ? null : want ? tail(snap.items.flatMap((i) => (i.type === "user" ? [i.text] : [])).slice(-4), (t) => t) : null;
          if (!pending && !sent) continue;
          await raw("\x03");
          const taken = (pending ?? []).map((p) => feed.takePending(p.id) ?? p);
          const texts = (pending ? taken.map((p) => p.text) : sent!).filter(Boolean);
          // claude 대화에서는 빠진 글이다. 말풍선으로 남기지 않는다
          feed.retract(texts);
          return { text: texts.join("\n"), images: taken.flatMap((p) => p.images) };
        }
        return null;
      },
    };
  }, [host, hostKey, session, feed, structured]);
}

/** 묻는 도구 이름인지: AskUserQuestion · RequestUserInput (데몬 `is_question_tool` 과 같다) */
function isAskTool(name?: string | null): boolean {
  const n = (name ?? "").toLowerCase().replace(/[^a-z0-9]/g, "");
  return n === "askuserquestion" || n === "requestuserinput";
}

/** claude 권한 모드 이름을 화면의 모드 id 로 (`manual` 은 `default` 와 같다) */
function normalizeMode(m?: string | null): ModeId | null {
  if (!m) return null;
  const id = m === "manual" ? "default" : m;
  return MODES.find((x) => x.id === id)?.id ?? null;
}

const asObj = (v: unknown): Record<string, unknown> => (v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {});

export function ChatView({
  ws,
  session,
  keyboard,
  onActivate,
  onTerminal,
  compact,
  rewindRef,
}: {
  ws: WorkspaceId;
  session: SessionId;
  /** 이 칸이 키보드를 받는다 (입력창에 포커스를 둔다) */
  keyboard: boolean;
  /** 눌러서 이 칸을 고를 때 */
  onActivate?: () => void;
  /** 원본(터미널)으로 바꾼다 */
  onTerminal: () => void;
  /** 폰 화면: 글자와 누를 자리를 키운다 */
  compact?: boolean;
  /** 되감기를 여는 함수를 넣어 준다 (Esc 키가 없는 폰 메뉴가 부른다) */
  rewindRef?: React.RefObject<(() => void) | null>;
}) {
  const model = useModel();
  const host = model.services.host;
  const feed = chatFeed(host, model.hostKey, session);
  const snap = useChat(feed);
  const touch = usesTouchKeyboard();
  const sessionInfo = useApp((s) => s.sessions[session]);
  const agent = sessionInfo?.agent ?? null;
  /** claude 구조화 채팅 세션인지 (터미널 TUI 대신 stream-json 으로 돈다). claude 가 아닌 에이전트(agy)는 기존 대화 화면이다 */
  const structured = !!sessionInfo?.structured;
  const send = useSender(host, model.hostKey, session, feed, structured);
  // 쓰다 만 글은 세션마다 따로 둔다 (칸이 사라졌다 돌아와도 남는다)
  const draft = draftKey(model.hostKey, session, useApp((s) => s.sessions[session]?.created_at ?? 0));
  const timeline = useMemo(() => buildTimeline(snap.hidden.size ? dropAbandoned(snap.items).filter((i) => !snap.hidden.has(i.id)) : snap.items), [snap.items, snap.hidden]);
  const flow = useMemo(() => groupFlow(timeline.rows), [timeline.rows]);
  // 지금 하는 차례: 마지막 사용자 글이 기록에 들어온 때(경과)와 그 뒤의 출력 토큰 합(tok/s)
  const live = useMemo(() => {
    const rows = timeline.rows;
    let at = 0;
    let start = -1;
    for (let i = rows.length - 1; i >= 0; i--) {
      const r = rows[i];
      if (r.kind === "user") {
        start = i;
        at = r.at;
        break;
      }
    }
    return { at, tokens: rowsTokens(start >= 0 ? rows.slice(start + 1) : rows) };
  }, [timeline.rows]);
  // resume · /clear · 데몬 재연결로 대화 기록이 바뀌면 처음부터 다시 읽는다 (같은 세션 번호로 다른 기록을 볼 때가 있다)
  const agentIdentity = `${agent?.session_id ?? ""}|${agent?.transcript ?? ""}`;
  const knownIdentity = useRef<string | null>(null);
  useEffect(() => {
    if (knownIdentity.current !== null && knownIdentity.current !== agentIdentity) feed.reset();
    knownIdentity.current = agentIdentity;
  }, [agentIdentity, feed]);

  const actions = useMemo<ChatActions>(
    () => ({
      openFile: (file, line) => model.openDoc(line ? { kind: "file", file, line: String(line) } : { kind: "file", file }, ws),
      openUrl: (url, inApp) => {
        if (inApp && host.browser) void model.newBrowserTab(ws, url).catch(model.fail);
        else if (host.openUrl) void host.openUrl(url).catch(model.fail);
        else window.open(url, "_blank", "noopener");
      },
      notice: model.notice,
    }),
    [model, host, ws],
  );

  // 맨 아래를 보고 있으면 새 줄을 따라 내려간다. 위로 올려 읽는 중이면 그대로 두고 [맨 아래로] 를 띄운다
  const scroller = useRef<HTMLDivElement>(null);
  const [atBottom, setAtBottom] = useState(() => scrollMemory.get(feed)?.atBottom ?? true);
  const stick = useRef(scrollMemory.get(feed)?.atBottom ?? true);
  const toBottom = useCallback(() => {
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
    stick.current = true;
    setAtBottom(true);
    scrollMemory.set(feed, { top: el?.scrollTop ?? 0, atBottom: true });
  }, [feed]);
  // 다시 마운트되면 앞서 읽던 자리로 돌아간다 (맨 아래를 보고 있었으면 아래 효과가 따라 내려간다)
  useLayoutEffect(() => {
    const el = scroller.current;
    const saved = scrollMemory.get(feed);
    if (el && saved && !saved.atBottom) el.scrollTop = saved.top;
  }, [feed]);
  const state = agent?.state;
  useLayoutEffect(() => {
    if (stick.current) toBottom();
  }, [timeline, snap.pending, state, toBottom]);
  // 답 안의 그림 · 코드가 늦게 자리 잡아도 따라 내려간다
  // 화면 키보드가 올라와 틀이 줄어도 마찬가지다
  useEffect(() => {
    const el = scroller.current;
    if (!el?.firstElementChild) return;
    const obs = new ResizeObserver(() => stick.current && toBottom());
    obs.observe(el);
    obs.observe(el.firstElementChild);
    return () => obs.disconnect();
  }, [toBottom]);
  // 사용자가 직접 굴렸을 때만 따라 내려가기를 푼다 (내용이 늘거나 틀이 줄어 생긴 스크롤 이벤트에 풀리지 않게)
  const gesture = useRef(0);
  const touched = () => {
    gesture.current = Date.now();
  };

  // 목록에 없는 슬래시 명령을 방금 보냈다 (claude 가 터미널 화면에 창을 띄웠을 수 있다고 알리는 줄). 대화가 늘거나 턴이 시작되면 지운다
  const [slash, setSlash] = useState<string | null>(null);
  useEffect(() => setSlash(null), [snap.items, state]);
  // 권한 모드는 claude 가 턴 사이에 어디에도 알리지 않아, 터미널 화면의 모드 줄 한 줄에서만 읽는다 (보이는 것은 thuminal 이 그린다).
  // 구조화 세션은 init · 제어 응답으로 받은 `agent.permission_mode` 를 쓰고 `set_permission_mode` 제어 요청으로 바꾼다
  const [mode, setMode] = usePermissionMode(host, session, state, structured, agent?.permission_mode ?? null);
  // 프로파일 세션은 공급자에서 불러 둔 프로파일 모델 목록을 쓴다 (기본 claude 에 물어 Anthropic 모델을 받지 않는다)
  const profiles = useApp((s) => s.claudeProfiles);
  const profile = agent?.profile ? profiles.find((p) => p.name === agent.profile) : undefined;
  const profileModels = useMemo(() => (profile ? profileModelChoices(profile.models, profile.model) : null), [profile]);
  // 모델 · 생각 강도 목록은 claude 에게서 받는다 (Orca 와 같다). 받기 전 · 못 받았을 때는 손으로 적어 둔 것
  const listed = useClaudeModels(host, model.hostKey, !profile);
  // 지난 대화 목록은 입력창에 `/` 를 칠 때마다 다시 읽는다
  const [slashTick, setSlashTick] = useState(0);
  const past = useAgentSessions(host, model.hostKey, session, slashTick);
  const skills = useClaudeCommands(host, model.hostKey, session);
  // agy(Antigravity CLI)는 claude 의 슬래시 명령 · 모델 · 강도 · 권한 모드 · 되감기를 쓰지 않는다. 대화와 입력만 보인다
  const agy = agent?.kind === "agy";
  const { models, efforts, commands } = useMemo(() => {
    const models: SlashChoice[] = profileModels ?? (listed.length ? listed.map((m) => ({ value: m.value, desc: m.value === "default" && m.description ? m.description.split(" · ")[0] : m.label })) : SEED_MODELS);
    // 지금 모델이 받는 강도만 보인다
    const now = snap.status.model ?? agent?.model ?? "";
    const cur = listed.find((m) => m.resolved === now || m.label === now || m.value === now);
    const efforts = cur?.efforts?.length ? effortChoices(cur.efforts) : SEED_EFFORTS;
    const sessions: SlashChoice[] = past.map((s) => ({ value: s.id, label: s.title, desc: agoLabel(s.modified) }));
    const extra: SlashCommand[] = skills.map((c) => ({ name: c.name, desc: c.description ?? "", ...commandTags(c), where: c.path || undefined }));
    return { models, efforts, commands: agy ? [] : claudeCommands(models, efforts, sessions, extra) };
  }, [profileModels, listed, past, skills, snap.status.model, agent?.model, agy]);

  // 상태 줄에 보일 모델 · 강도 (claude 가 알린 값)와 지금 바꾸는 중인 것
  const shownModel = agent?.usage?.model_name ?? snap.status.model ?? agent?.model ?? null;
  const shown = {
    model: shownModel && modelLabel(shownModel),
    effort: agent?.usage?.effort ?? snap.status.effort ?? null,
    mode: MODES.find((m) => m.id === mode)?.label ?? null,
  };
  const [changes, picks] = usePicks(draft, shown);
  const report = (p: Promise<string | null>) => void p.then((why) => why && model.notice(why));
  const pickModel = (command: "model" | "effort", c: SlashChoice) => {
    const label = command === "effort" ? c.value : c.desc || modelLabel(c.value);
    report(
      picks.pick(command, label, () =>
        structured
          ? host.chatControl(session, command === "model" ? { op: "set_model", model: c.value } : { op: "set_effort", effort: c.value }).then(() => null)
          : applySessionPick(host, session, command === "model" ? { model: { value: c.value, label: c.desc || undefined } } : { effort: c.value }),
      ),
    );
  };
  const pickMode = (target: ModeId) =>
    report(picks.pick("mode", MODES.find((m) => m.id === target)!.label, () => setMode(target).then((ok) => (ok ? null : "이 세션에서는 그 권한 모드로 바꿀 수 없어요"))));

  const waiting = state === "needs_attention";
  const working = state === "working";
  // `/compact` 는 끝날 때까지 기록에 아무것도 남지 않아 훅이 알린 것으로 보인다
  const compacting = agent?.compacting_since ?? null;
  // 구조화 세션이 답을 기다리는 제어 요청 (권한 · 질문 · 계획 승인 · 다이얼로그)
  const pendingAsk = structured ? (snap.pendingRequests.find((p) => isAskTool(p.tool_name)) ?? null) : null;
  const pendingPlan = structured ? (snap.pendingRequests.find((p) => p.tool_name === "ExitPlanMode") ?? null) : null;
  const pendingOther = structured ? (snap.pendingRequests.find((p) => p !== pendingAsk && p !== pendingPlan) ?? null) : null;
  const questions = structured ? (pendingAsk ? questionsOfInput(pendingAsk.input) : null) : waiting && timeline.open ? questionsOf(timeline.open) : null;
  // claude 화면에 뜬 고르기 창 (권한 묻기 · 계획 승인 · 되감기). 기다리는 동안과 되감는 동안만 읽는다
  const [rewinding, setRewinding] = useState(false);
  // 구조화 세션의 되감기 · 복제 고르기 카드
  const [rewindOpen, setRewindOpen] = useState(false);
  const menuShown = useRef(false);
  const tuiMenu = useTuiMenu(host, session, !structured && ((waiting && !questions) || rewinding));
  useEffect(() => {
    if (tuiMenu) menuShown.current = true;
    if (!rewinding || tuiMenu) return;
    // 되감기 창이 닫혔다 (골랐거나 Esc). 다시 그리는 사이 한 번 못 읽을 수 있어 조금 기다렸다 닫는다
    const t = window.setTimeout(() => setRewinding(false), menuShown.current ? 1500 : 3500);
    return () => window.clearTimeout(t);
  }, [rewinding, tuiMenu]);
  const insertRef = useRef<((text: string) => void) | null>(null);
  const pickMenu = (i: number) => {
    if (!tuiMenu) return;
    const opt = tuiMenu.options[i];
    if (tuiMenu.kind === "rewind") return void send.keys(rewindKeys(tuiMenu, i));
    void send.keys([opt.key ?? String(i + 1)], rewinding ? undefined : agent?.updated_at).then(() => {
      // 대화를 되돌리면 claude 가 그 글을 입력창에 되돌려 놓는다
      if (rewinding && /restore/i.test(opt.label)) void send.reclaimRewound().then((t) => t && insertRef.current?.(t));
    });
  };
  const startRewind = () => {
    if (structured) {
      setRewindOpen(true);
      return;
    }
    menuShown.current = false;
    setRewinding(true);
    void (async () => {
      // claude 입력창에 흐린 제안 글이 떠 있으면 첫 Esc 는 그것을 지운다. 목록이 안 떴으면 한 번 더 누른다
      // (목록이 늦게 그려지는데 다시 누르면 Esc 가 목록을 닫으므로 1.5초까지 기다려 본 뒤에만 다시 누른다)
      for (let i = 0; i < 2; i++) {
        await send.keys(["\x1b", "\x1b"]);
        for (let t = 0; t < 6; t++) {
          await new Promise((r) => setTimeout(r, 250));
          const m = parseTuiMenu(await host.readScreen(session, false).catch(() => ""));
          if (m?.kind === "rewind") return;
        }
      }
    })();
  };
  if (rewindRef) rewindRef.current = agy ? null : startRewind;
  // 쓴 글 기록 (입력창 ↑ ↓). 기록의 사용자 글, 오래된 것부터
  const history = useMemo(() => {
    const out: string[] = [];
    for (const i of snap.items) if (i.type === "user" && i.text.trim() && out[out.length - 1] !== i.text) out.push(i.text);
    return out.slice(-100);
  }, [snap.items]);
  // 구조화 세션 되감기 카드에 보일 사용자 글 (최근 것부터). `!명령` 은 claude 에 보내지 않아 되돌릴 지점이 아니다
  const rewindItems = useMemo(
    () =>
      snap.items
        .flatMap((i) => (i.type === "user" && !snap.hidden.has(i.id) && i.text.trim() && !i.text.startsWith("!") ? [{ id: i.id, text: i.text }] : []))
        .slice(-30)
        .reverse(),
    [snap.items, snap.hidden],
  );
  const chatZoom = useApp((s) => s.zoom.chat ?? 0);
  const listFiles = useMemo(() => (isWorktreeWorkspace(ws) ? () => host.files.all(ws).then((r) => r.files) : null), [host, ws]);
  // 훅이 기록보다 먼저 온다. 묻는 도구가 기록에 나타날 틈을 주고, 그래도 없을 때만 "원본에서 확인" 카드를 띄운다
  const [settled, setSettled] = useState(false);
  useEffect(() => {
    setSettled(false);
    if (!waiting || questions) return;
    const t = window.setTimeout(() => setSettled(true), 1500);
    return () => window.clearTimeout(t);
  }, [waiting, !!questions]);

  return (
    <div
      data-chat-view
      data-chat-compact={compact || undefined}
      className={cn("absolute inset-0 z-[7] flex flex-col bg-background text-foreground", compact ? "text-[15px]" : "text-[13px]")}
      // ⌘+ ⌘- 로 대화 글자 크기 (입력창에 포커스가 있을 때)
      style={chatZoom ? { zoom: 1 + chatZoom / 10 } : undefined}
      onPointerDown={onActivate}
      // 입력창에 글자를 치는 것은 대화 목록을 굴린 것이 아니다. 방금 휠을 굴렸어도 그 뒤 WebKit 이 민 스크롤을 사용자 것으로 보지 않게 한다
      onKeyDownCapture={(e) => {
        if (!scroller.current?.contains(e.target as Node)) gesture.current = 0;
      }}
    >
      <div
        ref={scroller}
        className="min-h-0 flex-1 overflow-y-auto overscroll-contain thm-scroll"
        // 글 속 주소 · 경로는 터미널처럼 ⌘+클릭으로 thuminal 안에서 연다 (⌘⇧ 는 기본 앱). 마크다운 링크는 자기가 연다
        onClick={(e) => {
          // 손가락에는 ⌘ 이 없다. 글자를 고르는 중이 아니고 링크 글자 위를 눌렀으면 바로 연다
          const tap = touch && !primaryMod(e);
          if (e.defaultPrevented || (!tap && !primaryMod(e))) return;
          if (tap && ((e.target as Element).closest("button, a, summary, input, textarea") || !window.getSelection()?.isCollapsed)) return;
          const hit = linkHit(e.clientX, e.clientY);
          if (!hit || (tap && !onText(hit.range, e.clientX, e.clientY))) return;
          e.preventDefault();
          showLinkHover(null);
          model.openTextLink(session, hit.target, e.shiftKey ? "system" : "app");
        }}
        // ⌘ 를 누르고 올리면 링크에 밑줄을 긋고 손가락 모양을 보인다 (터미널과 같다)
        onMouseMove={(e) => {
          const hit = primaryMod(e) ? linkHit(e.clientX, e.clientY) : null;
          showLinkHover(hit?.range ?? null);
          e.currentTarget.style.cursor = hit ? "pointer" : "";
        }}
        onMouseLeave={(e) => {
          showLinkHover(null);
          e.currentTarget.style.cursor = "";
        }}
        onWheel={touched}
        onTouchMove={touched}
        onPointerDown={touched}
        onKeyDown={touched}
        onScroll={(e) => {
          const el = e.currentTarget;
          const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
          const bottom = gap < 40;
          if (Date.now() - gesture.current > 1500) {
            // 사용자가 굴린 것이 아니다. WebKit 은 입력창에 글자를 칠 때 커서를 보이려고 대화 목록까지 위로 굴린다 (앱 코드가 부르지 않는다.
            // Chrome 은 하지 않는다). 따라 내려가던 중이면 조금 밀려도 맨 아래로 되돌린다 (40px 안이라고 두면 마지막 줄이 입력창 위에서 잘린다)
            if (stick.current) {
              if (gap > 1) toBottom();
              return;
            }
            if (!bottom) return;
          }
          stick.current = bottom;
          if (bottom !== atBottom) setAtBottom(bottom);
          scrollMemory.set(feed, { top: el.scrollTop, atBottom: bottom });
        }}
      >
        <div className={cn("mx-auto flex w-full max-w-3xl flex-col gap-4 select-text", compact ? "px-3 py-3" : "px-5 py-4")}>
          {snap.more && (
            <button className="self-center rounded-md px-2 py-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground" onClick={() => feed.loadAll()}>
              이전 대화
            </button>
          )}
          {snap.loaded && !timeline.rows.length && !snap.pending.length && (
            <p className="py-10 text-center text-muted-foreground">{snap.error ? `대화 기록을 읽지 못했어요: ${snap.error}` : "아직 대화가 없어요."}</p>
          )}
          {flow.map((item) =>
            item.kind === "turn" ? (
              <TurnCard key={item.id} rows={item.rows} host={host} session={session} ws={ws} actions={actions} scroller={scroller} live={working || waiting} openId={timeline.open?.id ?? null} />
            ) : (
              <RowView key={item.row.id} row={item.row} host={host} session={session} ws={ws} actions={actions} scroller={scroller} live={working || waiting} openId={timeline.open?.id ?? null} />
            ),
          )}
          {snap.pending.map((p) => (
            <PendingRow
              key={p.id}
              p={p}
              working={working || !!compacting}
              onDrop={() => {
                feed.dropPending(p.id);
                // 구조화 세션에서 줄 서 있는 메시지를 지우면 claude 에도 취소를 알린다
                if (structured && p.uuid) void host.chatControl(session, { op: "cancel_message", message_uuid: p.uuid }).catch(() => undefined);
              }}
              host={host}
              session={session}
            />
          ))}
          {(working || waiting || compacting) && (
            <WorkingRow
              since={compacting ?? (live.at || snap.pending[snap.pending.length - 1]?.at || agent?.updated_at || 0)}
              tokens={compacting ? 0 : live.tokens}
              label={compacting ? "컴팩트 중" : waiting ? "응답 대기" : "작업 중"}
            />
          )}
          {/* 답은 끝났지만 서브에이전트가 끝나면 저절로 이어서 답한다. 개발 서버 같은 명령은 아래 상태 줄에만 보인다 */}
          {agent && agentStatus(agent) === "agents" && !compacting && (
            <p className="flex items-center gap-2 text-muted-foreground" title={taskLabels(backgroundOf(agent).agents) || undefined}>
              <StatusIndicator status="agents" />
              <span className="min-w-0 truncate">{agentsText(agent)}</span>
            </p>
          )}
          {state === "failed" && (
            <p className="text-agent-failed">{structured ? "턴이 오류로 끝났어요." : "턴이 오류로 끝났어요. 원본에서 내용을 확인해 주세요."}</p>
          )}
        </div>
      </div>
      {/* 묻는 카드가 길거나 폰 키보드가 떠도 입력창이 화면 밖으로 밀리지 않게, 카드만 줄여 굴린다 */}
      <div className={cn("relative mx-auto flex max-h-[85%] w-full max-w-3xl shrink-0 flex-col", compact ? "px-2 pb-2" : "px-4 pb-3")}>
        {!atBottom && (
          <button
            className={cn(
              "absolute right-4 bottom-full z-[1] mb-2 flex items-center justify-center rounded-full border bg-popover text-popover-foreground shadow-md hover:bg-accent",
              compact ? "size-10" : "size-7",
            )}
            title="맨 아래로"
            aria-label="맨 아래로"
            onClick={toBottom}
          >
            <ArrowDownIcon className={compact ? "size-4.5" : "size-3.5"} />
          </button>
        )}
        <div className="min-h-0 overflow-y-auto thm-scroll">
          {structured ? (
            rewindOpen ? (
              <StructuredRewindCard
                items={rewindItems}
                host={host}
                session={session}
                onClose={() => setRewindOpen(false)}
                onError={model.fail}
              />
            ) : pendingAsk && questions ? (
              <AskCard
                key={pendingAsk.id}
                questions={questions}
                onAnswer={(answers) =>
                  void host
                    .chatAnswer(session, {
                      request_id: pendingAsk.id,
                      behavior: "allow",
                      updated_input: { ...asObj(pendingAsk.input), answers: answersInput(questions, answers) },
                    })
                    .catch(model.fail)
                }
                onCancel={() =>
                  void host.chatAnswer(session, { request_id: pendingAsk.id, behavior: "deny", message: "사용자가 취소했어요" }).catch(model.fail)
                }
                onTerminal={onTerminal}
              />
            ) : pendingPlan ? (
              <StructuredPlanCard
                request={pendingPlan}
                host={host}
                session={session}
                ws={ws}
                scroller={scroller}
                actions={actions}
                onTerminal={onTerminal}
                onError={model.fail}
              />
            ) : pendingOther ? (
              <StructuredPermissionCard request={pendingOther} host={host} session={session} onTerminal={onTerminal} onError={model.fail} />
            ) : null
          ) : tuiMenu && !questions ? (
            <TuiMenuCard
              menu={tuiMenu}
              tool={waiting ? timeline.open : null}
              plan={
                waiting && timeline.open?.name === "ExitPlanMode" && str(timeline.open.input.plan) ? (
                  <Suspense fallback={<div className="whitespace-pre-wrap">{str(timeline.open.input.plan)}</div>}>
                    <Markdown host={host} worktree={ws} file="" text={str(timeline.open.input.plan)} scroller={() => scroller.current} openFile={actions.openFile} openUrl={actions.openUrl} notice={actions.notice} terminalLinks />
                  </Suspense>
                ) : null
              }
              onPick={pickMenu}
              onCancel={() => void send.interrupt()}
              onTerminal={onTerminal}
            />
          ) : (
            waiting &&
            (questions ? (
              <AskCard key={timeline.open!.id} questions={questions} onAnswer={(answers) => void send.keys(answerKeys(questions, answers), agent?.updated_at)} onCancel={() => void send.interrupt()} onTerminal={onTerminal} />
            ) : !settled ? null : (
              <WaitCard tool={timeline.open} agent={agent!} onAllow={() => void send.keys(["1"], agent?.updated_at)} onDeny={() => void send.interrupt()} onTerminal={onTerminal} />
            ))
          )}
        </div>
        {slash && (
          <div className="mb-1.5 flex shrink-0 items-center gap-2 px-1 text-xs text-muted-foreground">
            <span className="min-w-0 flex-1 truncate">
              <span className="font-mono">{slash}</span> 명령을 보냈어요. {agy ? "agy" : "claude"} 화면에 창이 떴을 수 있어요.
            </span>
            <button className="shrink-0 rounded px-1.5 py-0.5 text-foreground hover:bg-accent" onClick={onTerminal}>
              원본
            </button>
            <button className="flex size-4 shrink-0 items-center justify-center rounded hover:bg-foreground/10" title="닫기" onClick={() => setSlash(null)}>
              <XIcon className="size-3" />
            </button>
          </div>
        )}
        <Composer
          key={draft}
          draft={draft}
          host={host}
          keyboard={structured ? keyboard && !rewindOpen && !pendingAsk && !pendingPlan && !pendingOther : keyboard && !questions}
          working={working || !!compacting}
          compact={compact}
          onSend={(t, images, steer) => {
            toBottom();
            const busy = working || waiting || !!compacting;
            void send.prompt(t, images, structured && (steer || !busy) ? "now" : structured ? "later" : "now").catch(model.fail);
            // 목록에 없는 명령(/resume, /config …)은 claude 가 터미널 화면에 창을 띄우기도 한다. 기록에 남지 않으므로
            // 보기는 그대로 두고 원본으로 가는 길만 알린다 (Orca 도 이런 명령은 터미널에 맡긴다).
            // 구조화 세션은 claude 가 stream-json 에서도 명령을 처리하므로 알리지 않는다
            setSlash(structured ? null : unknownCommand(t, commands));
          }}
          onInterrupt={() => send.interruptAndReclaim().catch(() => null)}
          onError={model.fail}
          onSlash={() => setSlashTick((n) => n + 1)}
          history={history}
          imageBase={(agent?.image_count ?? 0) + (agent?.draft_images ?? 0)}
          sync={{ hostKey: model.hostKey, session }}
          listFiles={listFiles}
          onRewind={agy ? () => undefined : startRewind}
          insertRef={insertRef}
          commands={commands}
          footer={
            !agy ? (
              <StatusLine
                compact={compact}
                status={snap.status}
                agent={agent}
                shown={shown}
                changes={changes}
                models={models}
                efforts={efforts}
                // 구조화 세션은 일하는 중에도 바꿀 수 있다 (claude 가 다음 요청부터 쓴다). 터미널 claude 는 일하는 중에 창을 띄우지 못한다
                locked={!structured && (working || waiting)}
                later={structured && working}
                mode={mode}
                onMode={pickMode}
                onPick={pickModel}
              />
            ) : null
          }
        />
      </div>
    </div>
  );
}

const RowView = memo(function RowView({
  row,
  host,
  session,
  ws,
  actions,
  scroller,
  live,
  openId,
}: {
  row: Row;
  host: HostApi;
  session: SessionId;
  ws: WorkspaceId;
  actions: ChatActions;
  scroller: React.RefObject<HTMLDivElement | null>;
  /** 에이전트가 일하거나 묻는 중 (결과 없는 도구를 도는 중으로 그린다) */
  live: boolean;
  openId: string | null;
}) {
  switch (row.kind) {
    case "user":
      // 셸 모드로 친 명령
      if (row.text.startsWith("!") && !row.images.length)
        return (
          <div className="max-w-[78%] self-end rounded-2xl rounded-br-md border border-primary/15 bg-primary/10 px-3.5 py-2 font-mono text-xs break-words whitespace-pre-wrap">
            <span className="mr-1.5 text-agent-attention">!</span>
            {row.text.slice(1)}
          </div>
        );
      return (
        <div className="max-w-[78%] self-end rounded-2xl rounded-br-md border border-primary/15 bg-primary/10 px-3.5 py-2.5 break-words whitespace-pre-wrap">
          {row.images.length > 0 && (
            <div className="mb-1.5 flex flex-wrap justify-end gap-1.5">
              {row.images.map((id) => (
                <ChatImage key={id} host={host} session={session} id={id} />
              ))}
            </div>
          )}
          {row.text}
        </div>
      );
    case "assistant":
      return (
        <div className="thm-chat-md min-w-0">
          <Suspense fallback={<div className="whitespace-pre-wrap">{row.text}</div>}>
            <Markdown host={host} worktree={ws} file="" text={row.text} scroller={() => scroller.current} openFile={actions.openFile} openUrl={actions.openUrl} notice={actions.notice} terminalLinks />
          </Suspense>
        </div>
      );
    case "thinking":
      return (
        <details className="text-muted-foreground">
          <summary className="cursor-default text-xs">생각</summary>
          <div className="mt-1 border-l pl-3 whitespace-pre-wrap">{row.text}</div>
        </details>
      );
    case "tools":
      return (
        <div className="flex flex-col">
          {row.tools.map((t) => (
            <ToolRow key={t.id} tool={t} ws={ws} running={live && !t.result && t.id === openId} session={session} actions={actions} scroller={scroller} />
          ))}
        </div>
      );
    case "notice":
      return <NoticeRow type={row.type} text={row.text} />;
  }
});

/**
 * 한 차례: 답 메시지를 보이고, 생각과 도구 호출은 연달은 것끼리 한 줄 요약으로 접어 둔다.
 * 펼치면 그 묶음의 생각과 도구 호출을 차례대로 보인다 (답 메시지가 가장 중요한 정보이고 생각 · 도구는 필요할 때만 본다).
 * 답과 생각 · 도구는 받은 차례 그대로 둔다 (`(생각·도구)1 → 말1 → (생각·도구)2 → 말2`)
 */
function TurnCard({
  rows,
  host,
  session,
  ws,
  actions,
  scroller,
  live,
  openId,
}: {
  rows: Row[];
  host: HostApi;
  session: SessionId;
  ws: WorkspaceId;
  actions: ChatActions;
  scroller: React.RefObject<HTMLDivElement | null>;
  live: boolean;
  openId: string | null;
}) {
  const assistants = rows.filter((r): r is Extract<Row, { kind: "assistant" }> => r.kind === "assistant");
  const lastText = assistants.length ? assistants[assistants.length - 1].text.trim() : "";
  const tokens = rowsTokens(rows);
  const timed = [...assistants].reverse().find((r) => r.turnMs !== undefined);
  const ms = timed?.turnMs;
  const showTime = ms !== undefined && ms >= 1000;
  const speed = showTime && tokens > 0 ? Math.round(tokens / (ms / 1000)) : undefined;
  const parts = turnParts(rows);
  return (
    <div data-chat-turn className="flex min-w-0 flex-col gap-2">
      {parts.map((part) =>
        part.kind === "activity" ? (
          <ActivityBlock
            key={`act:${part.rows[0].id}`}
            rows={part.rows}
            ws={ws}
            session={session}
            actions={actions}
            scroller={scroller}
            live={live}
            openId={openId}
          />
        ) : (
          <RowView key={part.row.id} row={part.row} host={host} session={session} ws={ws} actions={actions} scroller={scroller} live={live} openId={openId} />
        ),
      )}
      {(lastText || showTime) && <TurnFoot text={lastText} durationMs={showTime ? ms : undefined} speed={speed} />}
    </div>
  );
}

/** 한 차례 아래의 복사 단추와 턴에 걸린 시간 · 출력 속도 */
function TurnFoot({ text, durationMs, speed }: { text: string; durationMs?: number; speed?: number }) {
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return;
    const t = window.setTimeout(() => setDone(false), 1200);
    return () => window.clearTimeout(t);
  }, [done]);
  const copy = () => {
    if (!text) return;
    const app = appBridge();
    if (app?.copyText) {
      app.copyText(text);
      setDone(true);
      return;
    }
    void navigator.clipboard?.writeText(text).then(
      () => setDone(true),
      () => undefined,
    );
  };
  const meta = [durationMs !== undefined ? duration(durationMs) : "", speed !== undefined ? `${speed} tok/s` : ""].filter(Boolean).join(" · ");
  return (
    <div className="flex min-h-5 items-center justify-between text-[11px] text-muted-foreground">
      {text ? (
        <button className="-ml-1 flex items-center gap-1 rounded-md px-1 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground" title="답 복사" onClick={copy}>
          {done ? <CheckIcon className="size-3 text-agent-done" /> : <CopyIcon className="size-3" />}
          {done ? "복사됨" : "복사"}
        </button>
      ) : (
        <span />
      )}
      {meta && (
        <span className="tabular-nums text-muted-foreground/75" title="턴에 걸린 시간 · 출력 속도">
          {meta}
        </span>
      )}
    </div>
  );
}

/** 도구 이름을 겹친 것은 수와 함께 한 줄로 (`Read · Read · Grep` → `Read 2 · Grep`) */
function toolNames(tools: ToolCall[]): string {
  const counts = new Map<string, number>();
  for (const t of tools) {
    const name = t.name || "도구";
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  return [...counts].map(([name, n]) => (n > 1 ? `${name} ${n}` : name)).join(" · ");
}

/**
 * 한 차례의 생각과 도구 호출을 요약 한 줄로 접어 둔다. 누르면 생각 본문과 도구 호출을 차례대로 펼친다.
 * 도는 도구가 있으면 요약 줄에 돌아가는 표시와 그 도구에 걸린 시간을 보인다
 */
function ActivityBlock({
  rows,
  ws,
  session,
  actions,
  scroller,
  live,
  openId,
}: {
  rows: Row[];
  ws: WorkspaceId;
  session: SessionId;
  actions: ChatActions;
  scroller: React.RefObject<HTMLDivElement | null>;
  live: boolean;
  openId: string | null;
}) {
  const [open, setOpen] = useState(false);
  const thinking = rows.filter((r) => r.kind === "thinking").length;
  const tools = rows.flatMap((r) => (r.kind === "tools" ? r.tools : []));
  const running = tools.find((t) => live && !t.result && t.id === openId) ?? null;
  const failed = tools.find((t) => t.result?.isError) ?? null;
  const denied = tools.some((t) => t.denied);
  const parts = [thinking ? `생각 ${thinking}` : "", tools.length ? `도구 ${tools.length}개` : ""].filter(Boolean).join(" · ");
  return (
    <div className="flex min-w-0 flex-col">
      <button
        className="-ml-1 flex h-6 w-fit max-w-full items-center gap-1.5 rounded-md px-1 text-left text-[11px] text-muted-foreground hover:bg-accent/50 hover:text-foreground"
        title={open ? "생각 · 도구 접기" : "생각 · 도구 펼치기"}
        onClick={() => setOpen((v) => !v)}
      >
        <CaretRightIcon className={cn("size-3 shrink-0 opacity-60 transition-transform", open && "rotate-90")} />
        <span className="flex size-3 shrink-0 items-center justify-center">
          {running ? (
            <span className="thm-spinner block size-2 rounded-full border-2 border-agent-working border-t-transparent" />
          ) : failed ? (
            <XIcon className="size-3 text-agent-failed" />
          ) : denied ? (
            <XIcon className="size-3 text-muted-foreground" />
          ) : (
            <CheckIcon className="size-3 text-muted-foreground/60" />
          )}
        </span>
        <span className="shrink-0">{parts}</span>
        {tools.length > 0 && <span className="min-w-0 max-w-64 flex-1 truncate font-mono text-[11px] text-muted-foreground/70">{toolNames(tools)}</span>}
        {denied && <span className="shrink-0">거절함</span>}
        {running && <Elapsed since={running.at} />}
      </button>
      {!open && failed?.result && (
        <p className="truncate pl-4 font-mono text-xs text-agent-failed">{failed.result.text.split("\n").find((l) => l.trim()) ?? "실패"}</p>
      )}
      {open && (
        <div className="mt-1 mb-1 ml-3 flex flex-col gap-1.5 border-l-2 border-muted pl-3">
          {rows.map((row) =>
            row.kind === "thinking" ? (
              <div key={row.id} className="min-w-0 text-xs text-muted-foreground">
                <div className="text-[10px] font-medium text-muted-foreground/70">생각</div>
                <div className="whitespace-pre-wrap break-words">{row.text}</div>
              </div>
            ) : row.kind === "tools" ? (
              row.tools.map((t) => (
                <ToolRow key={t.id} tool={t} ws={ws} running={live && !t.result && t.id === openId} session={session} actions={actions} scroller={scroller} />
              ))
            ) : null,
          )}
        </div>
      )}
    </div>
  );
}

function NoticeRow({ type, text }: { type: string; text: string }) {
  switch (type) {
    case "command":
      return <p className="font-mono text-xs text-muted-foreground">{text}</p>;
    case "command_output":
    case "shell_output":
      return <pre className="overflow-x-auto border-l pl-3 font-mono text-xs whitespace-pre-wrap text-muted-foreground">{text}</pre>;
    case "teammate": {
      const [from, ...body] = text.split("\n");
      return (
        <div className="rounded-md border px-3 py-2 break-words whitespace-pre-wrap">
          <p className="mb-0.5 text-[11px] text-muted-foreground">팀원 {from}</p>
          {body.join("\n")}
        </div>
      );
    }
    case "compact":
      return <Divider>대화 압축</Divider>;
    case "interrupted":
      return <p className="text-xs text-muted-foreground">중단</p>;
    case "error":
      return <p className="break-words whitespace-pre-wrap text-agent-failed">{text}</p>;
    default:
      return <p className="text-xs break-words whitespace-pre-wrap text-muted-foreground">{text}</p>;
  }
}

function Divider({ children }: { children: React.ReactNode }) {
  return (
    <div className="flex items-center gap-3 text-[11px] text-muted-foreground">
      <span className="h-px flex-1 bg-border" />
      {children}
      <span className="h-px flex-1 bg-border" />
    </div>
  );
}

/** 워크트리 안 경로는 워크트리 기준으로 줄여 보인다 */
function shortPath(s: string, ws: WorkspaceId): string {
  return s.startsWith(`${ws}/`) ? s.slice(ws.length + 1) : s;
}

/** 도구 호출 한 줄. 누르면 입력과 결과를 편다. 실패한 도구는 결과 첫 줄을 바로 보인다 */
function ToolRow({
  tool,
  ws,
  running,
  session,
  actions,
  scroller,
}: {
  tool: ToolCall;
  ws: WorkspaceId;
  running: boolean;
  session: SessionId;
  actions: ChatActions;
  scroller: React.RefObject<HTMLDivElement | null>;
}) {
  const model = useModel();
  const [open, setOpen] = useState(false);
  const failed = tool.result?.isError;
  const summary = shortPath(toolSummary(tool), ws);
  return (
    <div className="min-w-0">
      <button className="group flex w-full min-w-0 items-center gap-2 rounded px-1 py-1 text-left hover:bg-accent/60" onClick={() => setOpen((v) => !v)}>
        <span className="flex size-3 shrink-0 items-center justify-center">
          {running ? (
            <span className="thm-spinner block size-2 rounded-full border-2 border-agent-working border-t-transparent" />
          ) : (
            <span className={cn("size-1.5 rounded-full", failed ? "bg-agent-failed" : tool.result ? "bg-muted-foreground/50" : "bg-muted-foreground/25")} />
          )}
        </span>
        <span className="shrink-0 font-mono text-xs font-medium">{tool.name}</span>
        <span className={cn("min-w-0 flex-1 truncate text-xs text-muted-foreground", !(tool.name === "Bash" && str(tool.input.description)) && "font-mono")} title={tool.name === "Bash" ? str(tool.input.command) : undefined}>
          {summary}
        </span>
        {tool.denied && <span className="shrink-0 text-xs text-muted-foreground">거절함</span>}
        {running && <Elapsed since={tool.at} />}
        <CaretRightIcon className={cn("size-3 shrink-0 text-muted-foreground opacity-0 transition-transform group-hover:opacity-100", open && "rotate-90 opacity-100")} />
      </button>
      {/* 결과에 든 그림(Read 로 그림 파일을 읽었을 때 등)은 접어 둔 채로도 보인다 */}
      {!!tool.result?.images.length && (
        <div className="flex flex-wrap gap-1.5 pt-0.5 pb-1 pl-6">
          {tool.result.images.map((id) => (
            <ChatImage key={id} host={model.services.host} session={session} id={id} alt="도구 결과 그림" />
          ))}
        </div>
      )}
      {failed && !open && <p className="truncate pl-6 font-mono text-xs text-agent-failed">{tool.result!.text.split("\n").find((l) => l.trim()) ?? "실패"}</p>}
      {open && <ToolDetail tool={tool} />}
      {open && (tool.name === "Agent" || tool.name === "Task") && <SubagentChat tool={tool} ws={ws} session={session} actions={actions} scroller={scroller} />}
    </div>
  );
}

const str = (v: unknown) => (typeof v === "string" ? v : "");

/** 도는 도구에 걸린 시간 (1초마다 다시 그린다) */
function Elapsed({ since }: { since: number }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const t = window.setInterval(() => tick((n) => n + 1), 1000);
    return () => window.clearInterval(t);
  }, []);
  if (!since) return null;
  return <span className="shrink-0 text-2xs text-muted-foreground tabular-nums">{duration(Math.max(0, Date.now() - since))}</span>;
}
/** claude 에게만 주는 안내라 보여 줄 것이 없는 도구 결과 (서브에이전트 · 팀원을 띄웠다는 알림) */
const INTERNAL_RESULT = /^(Async agent launched successfully|Spawned successfully)/;

function ToolDetail({ tool }: { tool: ToolCall }) {
  const i = tool.input;
  const block = "max-h-80 overflow-auto rounded border bg-muted/40 p-2 font-mono text-xs whitespace-pre-wrap break-words thm-scroll";
  let input: React.ReactNode;
  if (tool.name === "Bash") input = <pre className={block}>{str(i.command)}</pre>;
  else if (tool.name === "Edit" || tool.name === "MultiEdit") {
    const edits = Array.isArray(i.edits) ? (i.edits as Record<string, unknown>[]) : [i];
    input = edits.map((e, n) => (
      <div key={n} className={cn(block, "p-0")}>
        <pre className="bg-agent-failed/10 p-2 whitespace-pre-wrap">{str(e.old_string)}</pre>
        <pre className="bg-agent-working/10 p-2 whitespace-pre-wrap">{str(e.new_string)}</pre>
      </div>
    ));
  } else if (tool.name === "Write") input = <pre className={block}>{str(i.content)}</pre>;
  else if (tool.name === "TodoWrite" && Array.isArray(i.todos)) {
    input = (
      <ul className="flex flex-col gap-0.5 text-xs">
        {(i.todos as Record<string, unknown>[]).map((t, n) => (
          <li key={n} className={cn(t.status === "completed" && "text-muted-foreground line-through", t.status === "in_progress" && "font-medium")}>
            {t.status === "completed" ? "☑" : "☐"} {str(t.content)}
          </li>
        ))}
      </ul>
    );
  } else if (tool.name === "Agent" || tool.name === "Task") input = <pre className={block}>{str(i.prompt)}</pre>;
  else if (Object.keys(i).length) input = <pre className={block}>{JSON.stringify(i, null, 2)}</pre>;
  return (
    <div className="mt-1 mb-2 ml-6 flex flex-col gap-1.5">
      {input}
      {tool.result && !tool.denied && tool.result.text.trim() && !INTERNAL_RESULT.test(tool.result.text) && (
        <pre className={cn(block, tool.result.isError && "border-agent-failed/40 text-agent-failed")}>
          {tool.result.text.includes("\x1b") ? <AnsiText text={tool.result.text} /> : tool.result.text}
          {tool.result.truncated && "\n… (뒤는 잘렸어요)"}
        </pre>
      )}
    </div>
  );
}

/** 서브에이전트가 한 일: 그 서브에이전트의 대화 기록을 같은 줄 모양으로 그린다. 펴 둔 동안 2초마다 따라간다 */
function SubagentChat({ tool, ws, session, actions, scroller }: { tool: ToolCall; ws: WorkspaceId; session: SessionId; actions: ChatActions; scroller: React.RefObject<HTMLDivElement | null> }) {
  const model = useModel();
  const host = model.services.host;
  const feed = chatFeed(host, model.hostKey, session, tool.id);
  const snap = useChat(feed, 2000);
  // 맨 앞 사용자 글은 위에 이미 보인 프롬프트다
  const rows = useMemo(() => buildTimeline(snap.items).rows.filter((r, i) => !(i === 0 && r.kind === "user")), [snap.items]);
  if (!snap.loaded) return null;
  return (
    <div className="mb-2 ml-6 flex max-h-72 flex-col gap-2 overflow-y-auto overscroll-contain border-l pl-3 thm-scroll">
      {snap.more && (
        <button className="self-start rounded px-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground" onClick={() => feed.loadAll()}>
          이전 내용
        </button>
      )}
      {rows.length ? (
        rows.map((row) => <RowView key={row.id} row={row} host={host} session={session} ws={ws} actions={actions} scroller={scroller} live={false} openId={null} />)
      ) : (
        <p className="text-xs text-muted-foreground">서브에이전트가 남긴 기록이 아직 없어요.</p>
      )}
    </div>
  );
}

/** 사용자가 붙여 보낸 그림의 작은 판 */
function ChatImage({ host, session, id, alt = "붙인 그림" }: { host: HostApi; session: SessionId; id: string; alt?: string }) {
  const [src, setSrc] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    let alive = true;
    host.agentImage(session, id, true).then(
      (r) => alive && setSrc(`data:${r.mediaType};base64,${r.data}`),
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, [host, session, id]);
  if (!src) return <span className="h-16 w-24 rounded border bg-muted" />;
  return (
    <>
      <button className="cursor-zoom-in rounded" aria-label="크게 보기" onClick={() => setOpen(true)}>
        <img src={src} alt={alt} className="max-h-28 rounded border" />
      </button>
      {open && <ImagePopup host={host} session={session} id={id} thumb={src} title={alt} onClose={() => setOpen(false)} />}
    </>
  );
}

/** 붙인 그림을 창 가득 크게 본다 (확대 · 이동 · 두 손가락 핀치 · 줌 단추). 원본을 받는 동안은 작은 판을 늘려 보인다 */
function ImagePopup({ host, session, id, thumb, title, onClose }: { host: HostApi; session: SessionId; id: string; thumb: string; title: string; onClose: () => void }) {
  const [full, setFull] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    host.agentImage(session, id, false).then(
      (r) => alive && setFull(`data:${r.mediaType};base64,${r.data}`),
      (e) => alive && setError(e instanceof Error ? e.message : String(e)),
    );
    return () => {
      alive = false;
    };
  }, [host, session, id]);
  return (
    <PhotoLightbox
      photo={{ title, src: full ?? thumb, blur: !full && !error, error }}
      index={0}
      count={1}
      onIndex={() => undefined}
      onClose={onClose}
    />
  );
}

function PendingRow({ p, working, onDrop, host, session }: { p: PendingSend; working: boolean; onDrop: () => void; host: HostApi; session: SessionId }) {
  return (
    <div className="flex max-w-[80%] items-start gap-2 self-end rounded-2xl rounded-br-md bg-muted/50 px-3.5 py-2 text-muted-foreground">
      <span className="min-w-0 flex-1 break-words whitespace-pre-wrap">
        {p.images.length > 0 && (
          <span className="mb-1 flex flex-wrap gap-1.5">
            {p.images.map((i) => (
              i.url ? <img key={i.path} src={i.url} alt="붙인 그림" className="h-14 rounded border object-cover" /> : <PasteThumb key={i.path} host={host} session={session} path={i.path} />
            ))}
          </span>
        )}
        {p.text}
      </span>
      <span className="shrink-0 text-[11px]">{working ? "대기 중" : "보내는 중"}</span>
      <button className="flex size-4 shrink-0 items-center justify-center rounded hover:bg-foreground/10" title="지우기" onClick={onDrop}>
        <XIcon className="size-3" />
      </button>
    </div>
  );
}

function WorkingRow({ since, tokens, label }: { since: number; tokens: number; label: string }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    setNow(Date.now());
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [since]);
  const elapsed = since > 0 ? Math.max(0, now - since) : 0;
  const speed = elapsed >= 1000 && tokens > 0 ? Math.round(tokens / (elapsed / 1000)) : null;
  return (
    <div className="flex items-center gap-2 px-1 text-xs text-muted-foreground tabular-nums">
      <span className="thm-spinner block size-2 rounded-full border-2 border-agent-working border-t-transparent" />
      <span>
        {label}
        {elapsed > 0 ? ` ${duration(elapsed)}` : ""}
        {speed !== null ? ` · ${speed} tok/s` : ""}
      </span>
    </div>
  );
}

/**
 * claude 가 묻는 창(AskUserQuestion). 질문을 하나씩 보이고, 여럿이면 위 이름표나 [이전] · [다음] 으로 오간다.
 * 여기서 고르거나 직접 쓰면 묻는 창에 같은 키를 넣는다
 */
function AskCard({ questions, onAnswer, onCancel, onTerminal }: { questions: Question[]; onAnswer: (answers: Answer[]) => void; onCancel: () => void; onTerminal: () => void }) {
  const [answers, setAnswers] = useState<Answer[]>(() => questions.map(() => ({ picks: [], other: "" })));
  const [at, setAt] = useState(0);
  const [sent, setSent] = useState(false);
  const many = questions.length > 1;
  // 질문 하나에 하나 고르기면 누르자마자 보낸다
  const instant = !many && !questions[0].multi;
  const done = (a: Answer) => a.picks.length > 0 || !!a.other.trim();
  const ready = answers.some(done);
  const last = at === questions.length - 1;
  const q = questions[at];
  const a = answers[at];
  const submit = (list: Answer[]) => {
    setSent(true);
    onAnswer(list);
    // 키가 먹지 않았으면(묻는 창이 다른 자리에 있었다) 다시 고를 수 있게 한다
    window.setTimeout(() => setSent(false), 6000);
  };
  const patch = (next: Partial<Answer>) => answers.map((x, i) => (i === at ? { ...x, ...next } : x));
  const pick = (oi: number) => {
    // 하나 고르기에서 선택지를 누르면 직접 쓴 답은 버린다 (둘 중 하나만 보낼 수 있다)
    const next = patch(q.multi ? { picks: a.picks.includes(oi) ? a.picks.filter((x) => x !== oi) : [...a.picks, oi].sort((x, y) => x - y) } : { picks: [oi], other: "" });
    setAnswers(next);
    if (instant) submit(next);
    // 하나 고르기는 고르면 다음 질문으로 넘어간다
    else if (!q.multi && !last) setAt(at + 1);
  };
  return (
    <div className={cn("mb-2 flex flex-col gap-2.5 rounded-lg border border-agent-attention/50 bg-card p-3", sent && "pointer-events-none opacity-60")}>
      {many && (
        <div className="flex flex-wrap items-center gap-1">
          {questions.map((x, i) => (
            <button
              key={i}
              className={cn("flex h-6 items-center gap-1 rounded-md px-2 text-xs", i === at ? "bg-accent text-foreground" : "text-muted-foreground hover:bg-accent/60 hover:text-foreground")}
              onClick={() => setAt(i)}
            >
              {done(answers[i]) && <CheckIcon weight="bold" className="size-3 text-agent-done" />}
              {x.header || `질문 ${i + 1}`}
            </button>
          ))}
          <span className="ml-auto text-xs text-muted-foreground tabular-nums">
            {at + 1}/{questions.length}
          </span>
        </div>
      )}
      <p className="font-medium">
        {q.question}
        {q.multi && <span className="ml-1.5 text-xs font-normal text-muted-foreground">여러 개 선택</span>}
      </p>
      <div className="flex max-h-[40vh] flex-col gap-1 overflow-y-auto thm-scroll">
        {q.options.map((o, oi) => {
          const on = a.picks.includes(oi);
          return (
            <button key={oi} className={cn("thm-chat-option flex flex-col justify-center rounded-md border px-2.5 py-1.5 text-left hover:bg-accent", on && "border-primary bg-primary/10")} onClick={() => pick(oi)}>
              <span>{o.label}</span>
              {o.description && o.description !== o.label && <span className="text-xs text-muted-foreground">{o.description}</span>}
            </button>
          );
        })}
        <input
          // 질문마다 새 칸이다 (앞 질문에 쓰던 조합 중 글자가 넘어오지 않게)
          key={at}
          className={cn("thm-chat-option rounded-md border bg-transparent px-2.5 py-1.5 outline-none placeholder:text-muted-foreground/70 focus:border-ring", a.other.trim() && "border-primary bg-primary/10")}
          placeholder="직접 입력"
          aria-label="직접 입력"
          value={a.other}
          onChange={(e) => setAnswers(patch(q.multi ? { other: e.target.value } : { other: e.target.value, picks: [] }))}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.keyCode === 229 || e.key !== "Enter") return;
            // 화면 키보드의 Enter 로는 답을 보내지 않는다 (보내기는 단추로 한다)
            if (usesTouchKeyboard()) return e.currentTarget.blur();
            if (!last) setAt(at + 1);
            else if (ready) submit(answers);
          }}
        />
      </div>
      <div className="thm-chat-actions flex items-center gap-2">
        {many && (
          <>
            <Button size="xs" variant="outline" disabled={at === 0} onClick={() => setAt(at - 1)}>
              이전
            </Button>
            <Button size="xs" variant="outline" disabled={last} onClick={() => setAt(at + 1)}>
              다음
            </Button>
          </>
        )}
        <Button size="xs" disabled={!ready} onClick={() => submit(answers)}>
          보내기
        </Button>
        <Button size="xs" variant="outline" onClick={onCancel}>
          취소
        </Button>
        <button className="ml-auto text-xs text-muted-foreground hover:text-foreground" onClick={onTerminal}>
          원본
        </button>
      </div>
    </div>
  );
}

/** claude 권한 모드. label 은 claude 가 쓰는 이름 그대로, desc 는 목록을 펼쳤을 때만 보이는 설명, screen 은 claude 터미널 화면의 모드 줄에 나오는 글이다 */
const MODES = [
  { id: "default", label: "manual", desc: "도구마다 승인", screen: "manual mode on" },
  { id: "acceptEdits", label: "accept edits", desc: "파일 수정 자동 승인", screen: "accept edits on" },
  { id: "plan", label: "plan", desc: "수정 없이 계획만", screen: "plan mode on" },
  { id: "auto", label: "auto", desc: "위험한 작업만 승인", screen: "auto mode on" },
  { id: "bypassPermissions", label: "bypass permissions", desc: "승인 없이 실행", screen: "bypass permissions on" },
] as const;
type ModeId = (typeof MODES)[number]["id"];

/** 터미널 화면 글 맨 아래 몇 줄에서 지금 권한 모드를 읽는다. 모드 줄이 없으면 null */
function modeOnScreen(screen: string): ModeId | null {
  const tail = screen.trimEnd().split("\n").slice(-4).join("\n");
  return MODES.find((m) => tail.includes(m.screen))?.id ?? null;
}

/**
 * 지금 권한 모드와, 모드를 바꾸는 함수. 보통 세션의 claude 는 권한 모드를 shift+tab 으로 돌려 가며 바꾸고, 바뀐 모드를 다음 턴 전에는
 * 기록 · 훅 · 상태 줄 어디에도 알리지 않는다. 그래서 화면의 모드 줄을 읽어 확인한다: 바꿀 때는 shift+tab 을 한 번씩 보내며
 * 원하는 모드가 될 때까지 본다 (한 바퀴 돌아도 없으면 그 세션에서 쓸 수 없는 모드다. 처음 모드로 돌아와 있다).
 * 구조화 세션은 init · 제어 응답이 알린 `agent.permission_mode` 를 쓰고 `set_permission_mode` 로 바꾼다
 */
function usePermissionMode(
  host: HostApi,
  session: SessionId,
  state: string | undefined,
  structured = false,
  structuredMode?: string | null,
): [ModeId | null, (target: ModeId) => Promise<boolean>] {
  const [mode, setMode] = useState<ModeId | null>(() => (structured ? normalizeMode(structuredMode) : null));
  const read = useCallback(
    () =>
      structured
        ? Promise.resolve(normalizeMode(structuredMode))
        : host.readScreen(session, false).then(
            (text) => {
              const m = modeOnScreen(text);
              if (m) setMode(m);
              return m;
            },
            () => null,
          ),
    [host, session, structured, structuredMode],
  );
  // 원본 화면에서 바꾼 것도 따라가게 가끔 다시 읽는다. 턴이 시작 · 끝나면 바로 읽는다
  useEffect(() => {
    if (structured) {
      setMode(normalizeMode(structuredMode));
      return;
    }
    void read();
    const t = window.setInterval(() => void read(), 5000);
    return () => window.clearInterval(t);
  }, [read, state, structured, structuredMode]);
  const change = useCallback(
    async (target: ModeId) => {
      if (structured) {
        try {
          await host.chatControl(session, { op: "set_permission_mode", mode: target });
          setMode(target);
          return true;
        } catch {
          return false;
        }
      }
      const start = await read();
      if (!start) return false;
      let now: ModeId | null = start;
      for (let i = 0; i < 8 && now !== target; i++) {
        await host.sendText(session, "\x1b[Z");
        // claude 가 모드 줄을 다시 그릴 틈
        for (let k = 0; k < 10; k++) {
          await new Promise((r) => setTimeout(r, 120));
          const m = await read();
          if (m && m !== now) {
            now = m;
            break;
          }
        }
        if (now === start) break;
      }
      return now === target;
    },
    [host, session, read, structured],
  );
  return [mode, change];
}

/** 허용할 것의 실제 내용. claude 가 붙인 설명은 곁들이기만 한다 (설명만 보이면 무엇을 허용하는지 모른 채 누르게 된다) */
function PermissionDetail({ input, description }: { input: Record<string, unknown>; description?: string | null }) {
  const detail = permissionDetail(input);
  const note = description?.trim() || str(input.description).trim();
  return (
    <>
      {note && note !== detail && <p className="text-xs text-muted-foreground">{note}</p>}
      {detail && (
        <pre className="thm-scroll max-h-48 overflow-auto rounded-md border bg-background px-2.5 py-1.5 font-mono text-xs break-words whitespace-pre-wrap text-foreground select-text">{detail}</pre>
      )}
    </>
  );
}

/** 묻는 도구가 아닌데 claude 가 사용자를 기다린다: 도구 권한 확인이거나 다른 창이다 */
function WaitCard({ tool, agent, onAllow, onDeny, onTerminal }: { tool: ToolCall | null; agent: AgentInfo; onAllow: () => void; onDeny: () => void; onTerminal: () => void }) {
  const permission = tool && !tool.result && tool.name === agent.tool_name && tool.name !== "AskUserQuestion";
  return (
    <div className="mb-2 flex flex-col gap-2 rounded-lg border border-agent-attention/50 bg-card p-3">
      {permission ? (
        <>
          <p className="font-medium">claude가 {tool.name} 실행을 허용할지 물어요</p>
          <PermissionDetail input={tool.input} />
          <div className="thm-chat-actions flex items-center gap-2">
            <Button size="xs" onClick={onAllow}>
              허용
            </Button>
            <Button size="xs" variant="outline" onClick={onDeny}>
              거절
            </Button>
            <button className="ml-auto text-xs text-muted-foreground hover:text-foreground" onClick={onTerminal}>
              원본
            </button>
          </div>
        </>
      ) : (
        <div className="thm-chat-actions flex items-center gap-2">
          <p className="min-w-0 flex-1">claude가 응답을 기다려요.</p>
          <Button size="xs" onClick={onTerminal}>
            <TerminalWindowIcon />
            원본
          </Button>
        </div>
      )}
    </div>
  );
}

/** 구조화 세션의 권한 · 다이얼로그 요청: 허용 · 거절을 claude `control_request` 답으로 보낸다 */
function StructuredPermissionCard({
  request,
  host,
  session,
  onTerminal,
  onError,
}: {
  request: PendingRequest;
  host: HostApi;
  session: SessionId;
  onTerminal: () => void;
  onError: (e: unknown) => void;
}) {
  const name = request.tool_name ?? (request.kind === "request_user_dialog" ? "질문" : request.kind);
  const answer = (behavior: "allow" | "deny") =>
    void (behavior === "allow"
      ? host.chatAnswer(session, { request_id: request.id, behavior, updated_input: request.input })
      : host.chatAnswer(session, { request_id: request.id, behavior, message: "사용자가 거절했어요" })
    ).catch(onError);
  return (
    <div className="mb-2 flex flex-col gap-2 rounded-lg border border-agent-attention/50 bg-card p-3">
      <p className="font-medium">{request.kind === "request_user_dialog" ? "claude가 물어요" : `claude가 ${name} 실행을 허용할지 물어요`}</p>
      <PermissionDetail input={asObj(request.input)} description={request.description} />
      <div className="thm-chat-actions flex items-center gap-2">
        <Button size="xs" onClick={() => answer("allow")}>
          허용
        </Button>
        <Button size="xs" variant="outline" onClick={() => answer("deny")}>
          거절
        </Button>
        <button className="ml-auto text-xs text-muted-foreground hover:text-foreground" onClick={onTerminal}>
          원본
        </button>
      </div>
    </div>
  );
}

/** 구조화 세션의 계획 승인(ExitPlanMode) 카드: 계획을 보여 주고 승인 · 거절을 보낸다 */
function StructuredPlanCard({
  request,
  host,
  session,
  ws,
  scroller,
  actions,
  onTerminal,
  onError,
}: {
  request: PendingRequest;
  host: HostApi;
  session: SessionId;
  ws: WorkspaceId;
  scroller: React.RefObject<HTMLDivElement | null>;
  actions: ChatActions;
  onTerminal: () => void;
  onError: (e: unknown) => void;
}) {
  const input = asObj(request.input);
  const plan = str(input.plan);
  const answer = (behavior: "allow" | "deny") =>
    void (behavior === "allow"
      ? host.chatAnswer(session, { request_id: request.id, behavior, updated_input: request.input })
      : host.chatAnswer(session, { request_id: request.id, behavior, message: "사용자가 계획을 거절했어요" })
    ).catch(onError);
  return (
    <div className="mb-2 flex flex-col gap-2 rounded-lg border border-agent-attention/50 bg-card p-3">
      {plan && (
        <div className="thm-chat-md thm-scroll max-h-72 overflow-y-auto rounded border bg-background/60 px-3 py-2">
          <Suspense fallback={<div className="whitespace-pre-wrap">{plan}</div>}>
            <Markdown host={host} worktree={ws} file="" text={plan} scroller={() => scroller.current} openFile={actions.openFile} openUrl={actions.openUrl} notice={actions.notice} terminalLinks />
          </Suspense>
        </div>
      )}
      <p className="font-medium">claude가 계획을 승인할지 물어요</p>
      {!plan && <p className="font-mono text-xs break-words whitespace-pre-wrap text-muted-foreground">{JSON.stringify(request.input, null, 2)}</p>}
      <div className="thm-chat-actions flex items-center gap-2">
        <Button size="xs" onClick={() => answer("allow")}>
          승인
        </Button>
        <Button size="xs" variant="outline" onClick={() => answer("deny")}>
          거절
        </Button>
        <button className="ml-auto text-xs text-muted-foreground hover:text-foreground" onClick={onTerminal}>
          원본
        </button>
      </div>
    </div>
  );
}

/** 구조화 세션의 되감기 · 복제 카드: 되돌릴 사용자 글을 골라 대화 되감기 · fork · 파일 되감기를 한다 */
function StructuredRewindCard({
  items,
  host,
  session,
  onClose,
  onError,
}: {
  items: { id: string; text: string }[];
  host: HostApi;
  session: SessionId;
  onClose: () => void;
  onError: (e: unknown) => void;
}) {
  const model = useModel();
  const [busy, setBusy] = useState<string | null>(null);
  /** 되돌릴 파일을 먼저 물어본 뒤 확인을 받고 되돌린다 (되돌린 파일은 다시 살릴 수 없다) */
  const rewindFiles = async (id: string) => {
    const ask = async (dry: boolean) => {
      const o = asObj(await host.chatControl(session, { op: "rewind_files", user_message_id: id, dry_run: dry }));
      if (o.canRewind === false) throw new Error(str(o.error) || "이 세션에서는 파일 되감기를 쓸 수 없어요");
      return o;
    };
    const plan = await ask(true);
    const files = Array.isArray(plan.filesChanged) ? plan.filesChanged.filter((f): f is string => typeof f === "string") : null;
    if (files && !files.length) throw new Error("이 지점 뒤로 바뀐 파일이 없어요");
    const names = files?.slice(0, 5).map((f) => f.split(/[\\/]/).pop());
    model.setDialog({
      kind: "confirm",
      title: files ? `파일 ${files.length}개를 되돌릴까요?` : "파일을 되돌릴까요?",
      body: `${names ? `${names.join(", ")}${files!.length > names.length ? ` 외 ${files!.length - names.length}개` : ""}. ` : ""}이 글을 보내기 전 내용으로 돌아가고, 그 뒤에 고친 내용은 사라져요.`,
      action: "되돌리기",
      run: () => void ask(false).then(() => model.notice("파일을 되돌렸어요"), onError),
    });
  };
  const run = (key: string, p: Promise<unknown>) => {
    setBusy(key);
    void p
      .then(onClose)
      .catch(onError)
      .finally(() => setBusy(null));
  };
  return (
    <div className="mb-2 flex flex-col gap-2 rounded-lg border border-agent-attention/50 bg-card p-3">
      <p className="font-medium">되감기 · 복제</p>
      <p className="text-xs text-muted-foreground">고른 사용자 글 지점으로 대화를 되돌리거나(되감기) 복제해(fork) 새 대화로 이어 가요. 파일 되감기는 그 지점의 파일 변경을 되돌려요.</p>
      <div className="thm-scroll flex max-h-60 flex-col gap-1 overflow-y-auto">
        {!items.length && <p className="text-xs text-muted-foreground">되돌릴 사용자 글이 없어요.</p>}
        {items.map((it) => (
          <div key={it.id} className="thm-chat-row flex flex-wrap items-center gap-2 rounded-md border px-2.5 py-1.5">
            <span className="min-w-0 flex-1 basis-40 truncate text-xs">{it.text.split("\n")[0]}</span>
            <Button
              size="xs"
              variant="outline"
              disabled={!!busy}
              title="이 글 지점으로 대화를 되돌려요"
              onClick={() => run(`rewind:${it.id}`, host.chatControl(session, { op: "rewind", user_message_id: it.id }))}
            >
              되감기
            </Button>
            <Button
              size="xs"
              variant="outline"
              disabled={!!busy}
              title="이 글 지점부터 새 대화로 복제해요"
              onClick={() => run(`fork:${it.id}`, host.chatControl(session, { op: "fork", at: it.id }))}
            >
              복제
            </Button>
            <Button
              size="xs"
              variant="outline"
              disabled={!!busy}
              title="이 글 지점의 파일 변경을 되돌려요"
              onClick={() => run(`files:${it.id}`, rewindFiles(it.id))}
            >
              파일 되돌리기
            </Button>
          </div>
        ))}
      </div>
      <div className="thm-chat-actions flex items-center gap-2">
        <Button size="xs" variant="outline" onClick={onClose}>
          닫기
        </Button>
      </div>
    </div>
  );
}

interface Attached {
  /** 데몬 쪽 임시 파일 경로 (claude 입력창에 붙여 넣는다) */
  path: string;
  /** 미리 보기 주소 */
  url: string;
  /** 입력창 글의 `[Image #N]` 번호 (claude 가 붙일 번호와 같게 센다) */
  n?: number;
}

function Composer({
  host,
  keyboard,
  working,
  compact,
  onSend,
  onInterrupt,
  onError,
  onSlash,
  commands,
  draft,
  history,
  listFiles,
  onRewind,
  insertRef,
  imageBase,
  sync,
  footer,
}: {
  /** 입력창 카드 안 아래에 둘 상태 줄 (모델 · 강도 · 권한 · 컨텍스트) */
  footer?: React.ReactNode;
  /** 쓰다 만 글을 데몬과 맞출 세션 */
  sync: { hostKey: string; session: SessionId };
  /** 이 대화에서 claude 가 이미 받은 그림 수 (다음 그림은 `[Image #이것+1]`) */
  imageBase: number;
  /** 쓴 글 기록, 오래된 것부터 (↑ ↓ 로 불러온다) */
  history: string[];
  /** `@` 뒤에 띄울 워크트리 파일 목록 (워크트리가 아니면 null) */
  listFiles: (() => Promise<string[]>) | null;
  /** 비어 있는 입력창에서 Esc 를 두 번 누르면 claude 되감기 창을 연다 */
  onRewind: () => void;
  /** 바깥(되감기 · 끌어 놓기)이 입력창에 글을 넣을 때 쓴다 */
  insertRef: React.RefObject<((text: string) => void) | null>;
  /** 쓰다 만 글 · 붙인 그림을 둘 곳 (`draftKey`). 이 키가 바뀌면 입력창을 새로 만든다 */
  draft: string;
  /** `/` 목록에 올릴 명령 */
  commands: SlashCommand[];
  /** `/` 를 치기 시작했다 */
  onSlash: () => void;
  host: HostApi;
  keyboard: boolean;
  working: boolean;
  compact?: boolean;
  /** 세 번째 값은 진행 중인 턴에 끼어들기(steer) 여부 (⌘/Ctrl+Enter) */
  onSend: (text: string, images: ChatDraft["images"], steer?: boolean) => void;
  /** 멈춘다. claude 가 입력창에 되돌려 놓은 글이 있으면 그것을 돌려준다 */
  onInterrupt: () => Promise<ChatDraft | null>;
  onError: (e: unknown) => void;
}) {
  // 다른 탭 · 워크트리에 다녀오면 이 입력창은 없어졌다 다시 생긴다. 쓰던 것은 밖(chat-state)에 두고 이어 쓴다
  const touch = usesTouchKeyboard();
  const [text, setText] = useState(() => loadDraft(draft).text);
  const [images, setImages] = useState<Attached[]>(() => loadDraft(draft).images);
  // 입력창 썸네일을 눌러 크게 보는 그림
  const [preview, setPreview] = useState<number | null>(null);
  const [previewSrc, setPreviewSrc] = useState<string | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  // 고친 때: 손으로 고칠 때만 바뀐다 (데몬에서 받은 글을 쓸 때는 받은 때를 쓴다)
  const [updatedAt, setUpdatedAt] = useState(() => loadDraft(draft).updatedAt ?? 0);
  const edited = useRef(false);
  useEffect(() => {
    if (edited.current) setUpdatedAt(Date.now());
    edited.current = true;
  }, [text, images]);
  useEffect(() => saveDraft(draft, { text, images, updatedAt }), [draft, text, images, updatedAt]);
  // A 기기에서 쓰던 글을 B 기기에서 이어 쓴다 (데몬이 든다)
  useDraftSync(host, sync.hostKey, sync.session, { text, images, updatedAt }, (d) => {
    // 바뀌는 것이 있을 때만 고친 때를 건너뛴다 (같은 글이면 효과가 돌지 않아 다음 손 고침을 놓친다)
    if (d.text !== text || d.images.length !== images.length || d.images.some((x, i) => x.path !== images[i]?.path)) edited.current = false;
    setText(d.text);
    setImages(d.images);
    setUpdatedAt(d.updatedAt ?? Date.now());
  });
  const ref = useRef<HTMLTextAreaElement>(null);
  const photoInput = useRef<HTMLInputElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  // 붙인 파일(그림 말고)을 데몬 임시 폴더에 쓸 수 있는지 (부 버전 17 부터)
  const canFiles = useStore(chatViewStore, (v) => (v.minor[sync.hostKey] ?? 0) >= PASTE_FILE_PROTOCOL_MINOR);
  // 미리 볼 그림의 원본: 방금 붙인 그림은 화면 주소를, 다른 기기에서 이어 쓴 그림은 데몬에서 받는다
  useEffect(() => {
    if (preview === null) return;
    const img = images[preview];
    if (!img) {
      setPreview(null);
      return;
    }
    setPreviewError(null);
    if (img.url) {
      setPreviewSrc(img.url);
      return;
    }
    let live = true;
    setPreviewSrc(null);
    host.agentImage(sync.session, `paste:${img.path}`, false).then(
      (r) => live && setPreviewSrc(`data:${r.mediaType};base64,${r.data}`),
      (e) => live && setPreviewError(String(e instanceof Error ? e.message : e)),
    );
    return () => {
      live = false;
    };
  }, [preview, images, host, sync.session]);
  useEffect(() => {
    // 폰은 화면 키보드가 저절로 올라오지 않게 누를 때만 포커스를 준다
    if (keyboard && !compact) ref.current?.focus({ preventScroll: true });
  }, [keyboard, compact]);
  // 글에 맞춰 높이를 키운다 (칸 높이의 40% 까지). 다 들어가면 안에서 굴리지 않는다.
  // WebKit 은 대화 글자 크기(zoom)를 키우면 빈 입력창의 자리표시자를 실제보다 크게 재(가로 80px 넘게, 세로 10px 쯤) 스크롤바를 띄우고
  // scrollHeight 도 부풀린다. 빈 입력창은 한 줄 높이(rows=1)로 둔다
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const max = Math.max(120, window.innerHeight * 0.4);
    el.style.height = "auto";
    const want = text ? el.scrollHeight : 0;
    if (want) el.style.height = `${Math.min(want, max)}px`;
    el.style.overflowY = want > max ? "auto" : "hidden";
  }, [text]);

  // `/` 명령 목록: 커서가 `/낱말` 토큰에 있을 때 입력창 위에 띄운다 (문장 중간이어도 된다). 닫은 글(Esc)에는 다시 띄우지 않는다
  const [closedFor, setClosedFor] = useState<string | null>(null);
  const [cursor, setCursor] = useState(0);
  // 쓴 글 불러오기 (↑ ↓): 불러온 차례와 불러오기 전에 쓰던 글
  const recall = useRef<{ at: number; draft: string } | null>(null);
  // 커서 자리 (`/` 명령 · `@낱말` 을 읽는다)
  const [caret, setCaret] = useState(0);
  const slash = closedFor === text || text.startsWith("!") ? null : slashContext(text, commands, caret);
  const matches = slash?.items ?? null;
  // 불러온 글(↑)이 `@경로` 로 끝나도 목록을 띄우지 않는다 (↓ 가 목록으로 가 버린다)
  const atWord = closedFor === text || recall.current ? null : /(?:^|\s)@([^\s@]*)$/.exec(text.slice(0, caret));
  const [files, setFiles] = useState<string[] | null>(null);
  useEffect(() => {
    if (atWord && files === null && listFiles) void listFiles().then(setFiles, () => setFiles([]));
  }, [!!atWord]); // eslint-disable-line react-hooks/exhaustive-deps
  const fileItems: SlashItem[] | null =
    atWord && files?.length
      ? (atWord[1] ? matchFiles(files, atWord[1], 30) : [...files].sort((a, b) => a.length - b.length).slice(0, 30)).map((f) => ({ key: f, label: f, desc: "", text: f, send: false, wide: true }))
      : null;
  const fileMode = !!fileItems?.length;
  const menu = fileMode ? fileItems : matches?.length ? matches : null;
  const insertFile = (f: string) => {
    const before = text.slice(0, caret).replace(/@[^\s@]*$/, `@${f} `);
    setText(before + text.slice(caret));
    setCaret(before.length);
    requestAnimationFrame(() => ref.current?.setSelectionRange(before.length, before.length));
  };
  const insertAtCaret = (next: string, at: number) => {
    setText(next);
    setCaret(at);
    requestAnimationFrame(() => {
      ref.current?.focus();
      ref.current?.setSelectionRange(at, at);
    });
  };
  const insertSlash = (raw: string) => {
    if (!slash) return;
    let rest = text.slice(slash.end);
    // 명령 이름 뒤에 바로 인자를 칠 수 있게 공백을 하나 붙인다 (이미 있는 공백은 겹치지 않게 하나 먹는다)
    const ins = raw.endsWith(" ") ? raw : `${raw} `;
    if (!raw.endsWith(" ") && /^[ \t]/.test(rest)) rest = rest.slice(1);
    const next = text.slice(0, slash.start) + ins + rest;
    insertAtCaret(next, slash.start + ins.length);
    // 방금 고른 토큰에 목록이 다시 뜨지 않게 한다. 값이 필요한 명령(`/model `)은 값 목록을 이어 보여야 하므로 닫지 않는다
    if (!raw.endsWith(" ")) setClosedFor(next);
  };
  // 값이 있는 명령(/model)은 값 목록으로 넘어가고, 나머지는 바로 보낸다. 글 가운데 있는 `/` 명령은 그 자리에 끼워 넣는다
  const choose = (item: SlashItem) => {
    if (fileMode) return insertFile(item.text);
    if (item.send && slash) {
      const whole = text.slice(0, slash.start).trim() === "" && text.slice(slash.end).trim() === "";
      if (whole) return send(item.text);
    }
    insertSlash(item.text);
  };
  const lastEsc = useRef(0);
  // 바깥에서 글을 넣는다: 쓰던 글 앞에
  useEffect(() => {
    insertRef.current = (t: string) => {
      setText((cur) => (cur ? `${t}\n${cur}` : t));
      ref.current?.focus();
    };
    return () => {
      insertRef.current = null;
    };
  }, [insertRef]);
  // 끌어 놓기 처리기는 한 번만 거므로 늘 마지막 addImages 를 부른다
  const addImagesRef = useRef<(list: { path: string; url: string }[]) => void>(() => undefined);
  addImagesRef.current = (list) => addImages(list);
  // 운영체제에서 파일을 끌어 놓았다 (App.tsx `useFileDrop` 이 이 입력창에 보낸다): 그림은 붙이고, 나머지는 경로를 넣는다
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const on = (e: Event) => {
      const paths = (e as CustomEvent<string[]>).detail;
      const pics = paths.filter((p) => IMAGE_FILE.test(p));
      const rest = paths.filter((p) => !IMAGE_FILE.test(p));
      if (pics.length) addImagesRef.current(pics.map((path) => ({ path, url: "" })));
      if (rest.length) {
        const q = rest.map((p) => (/^[\w@%+=:,./-]+$/.test(p) ? p : `'${p.replace(/'/g, "'\\''")}'`)).join(" ");
        setText((cur) => (cur && !/\s$/.test(cur) ? `${cur} ${q} ` : `${cur}${q} `));
      }
      el.focus();
    };
    el.addEventListener("thuminal-drop-paths", on);
    return () => el.removeEventListener("thuminal-drop-paths", on);
  }, []);
  const pickAt = menu ? Math.min(cursor, menu.length - 1) : 0;
  useEffect(() => {
    setCursor(0);
    // Esc 로 닫은 것은 그 글에만 해당한다. 글이 바뀌면(지웠다 다시 치면) 다시 띄운다
    setClosedFor((c) => (c !== null && c !== text ? null : c));
  }, [text]);
  const slashing = !!slash;
  useEffect(() => {
    if (slashing) onSlash();
  }, [slashing]); // eslint-disable-line react-hooks/exhaustive-deps

  const send = (t: string, steer = false) => {
    if (!t && !images.length) return;
    // 그림 미리 보기 주소는 보낸 글이 기록에 나타날 때 놓는다 (멈추면 입력창으로 되돌린다)
    onSend(t, images, steer);
    setImages([]);
    setText("");
  };
  // 멈춘 글이 돌아오면 쓰던 글 앞에 넣는다
  const interrupt = () =>
    void onInterrupt().then((back) => {
      if (!back) return;
      setText((cur) => (cur ? `${back.text}\n${cur}` : back.text));
      setImages((cur) => [...back.images, ...cur]);
    });
  const submit = (steer = false) => {
    const t = text.trim();
    // 값이 있어야 하는 명령(/model, /effort)은 값 없이 보내지 않는다 (claude 가 터미널 화면에 고르는 창을 띄운다). 값 목록을 띄운다
    const bare = needsArg(t, commands);
    if (bare) {
      setClosedFor(null);
      return setText(`/${bare.name} `);
    }
    send(t, steer);
  };
  // 커서 자리에 경로를 넣는다 (쉘에서 읽기 좋게 공백 · 따옴표를 감싼다)
  const quotePath = (p: string) => (/^[\w@%+=:,./-]+$/.test(p) ? p : `'${p.replace(/'/g, "'\\''")}'`);
  const insertPaths = (paths: string[]) => {
    const q = paths.map(quotePath).join(" ");
    if (!q) return;
    const el = ref.current;
    const at = el ? el.selectionStart : text.length;
    setText((cur) => {
      const pos = Math.min(at, cur.length);
      const before = cur.slice(0, pos);
      const ins = `${before && !/\s$/.test(before) ? " " : ""}${q} `;
      requestAnimationFrame(() => ref.current?.setSelectionRange(pos + ins.length, pos + ins.length));
      return before + ins + cur.slice(pos);
    });
  };
  // 그림은 데몬 쪽 임시 파일로 써 두고 보낼 때 그 경로를 claude 입력창에 붙여 넣는다.
  // 그림이 아닌 파일은 데몬 임시 폴더에 올리고 그 경로를 입력창에 넣는다 (claude 가 그 파일을 읽는다)
  const attach = async (files: File[]) => {
    for (const f of files) {
      try {
        if (f.type.startsWith("image/")) {
          const ext = f.type.slice("image/".length).replace("jpeg", "jpg").replace(/\+.*$/, "") || "png";
          const path = await host.savePasteImage(await toBase64(f), ext);
          addImages([{ path, url: URL.createObjectURL(f) }]);
        } else if (canFiles) {
          insertPaths([await host.savePasteFile(await toBase64(f), f.name)]);
        } else {
          onError("이 화면에서는 그림 파일만 붙일 수 있어요. 데몬을 업데이트하면 파일도 붙일 수 있어요");
        }
      } catch (e) {
        onError(`파일을 붙이지 못했어요: ${e}`);
      }
    }
  };
  // 붙인 그림마다 claude 처럼 번호를 매기고, 글의 커서 자리에 `[Image #N]` 을 넣는다 (보낼 때 그 자리에 그림이 들어간다)
  const nextNo = useRef(0);
  function addImages(list: { path: string; url: string }[]) {
    const tokens: string[] = [];
    const numbered = list.map((img) => {
      nextNo.current = Math.max(nextNo.current, imageBase, ...images.map((i) => i.n ?? 0)) + 1;
      tokens.push(`[Image #${nextNo.current}]`);
      return { ...img, n: nextNo.current };
    });
    setImages((cur) => [...cur, ...numbered]);
    const el = ref.current;
    const at = el ? el.selectionStart : text.length;
    setText((cur) => {
      const pos = Math.min(at, cur.length);
      const before = cur.slice(0, pos);
      const ins = `${before && !/\s$/.test(before) ? " " : ""}${tokens.join(" ")} `;
      requestAnimationFrame(() => ref.current?.setSelectionRange(pos + ins.length, pos + ins.length));
      return before + ins + cur.slice(pos);
    });
  }
  const removeImage = (img: Attached) => {
    if (img.url) URL.revokeObjectURL(img.url);
    setImages((list) => list.filter((x) => x.path !== img.path));
    if (img.n) setText((cur) => cur.replace(new RegExp(`\\[Image #${img.n}\\] ?`), ""));
  };
  const imagesOf = (list: FileList | undefined | null) => [...(list ?? [])].filter((f) => f.type.startsWith("image/"));

  return (
    <div className="relative shrink-0">
      {menu && <SlashMenu items={menu} at={pickAt} onHover={setCursor} onPick={choose} />}
      <div
        className={cn("flex flex-col gap-1.5 rounded-xl border bg-card px-3 pt-2.5 pb-2 shadow-sm focus-within:border-ring", text.startsWith("!") && "border-agent-attention/60 focus-within:border-agent-attention")}
        onDragOver={(e) => e.dataTransfer.types.includes("Files") && e.preventDefault()}
        onDrop={(e) => {
          if (!e.dataTransfer.types.includes("Files")) return;
          e.preventDefault();
          // 브라우저는 파일 경로를 알려 주지 않는다: 그림은 붙이고, 나머지는 데몬에 올려 경로를 넣는다
          const files = [...e.dataTransfer.files];
          if (files.length) return void attach(files);
        }}
      >
        {images.length > 0 && (
          <div className="flex flex-wrap gap-1.5 px-1 pt-1">
            {images.map((img, i) => (
              <span key={img.path} className="group relative">
                {img.n !== undefined && (
                  <span className="absolute bottom-0.5 left-0.5 z-[1] rounded bg-black/65 px-1 text-[10px] leading-4 text-white tabular-nums">#{img.n}</span>
                )}
                <button type="button" className="block cursor-zoom-in" title="크게 보기" onClick={() => setPreview(i)}>
                  {img.url ? <img src={img.url} alt="붙인 그림" className="h-14 rounded border object-cover" /> : <PasteThumb host={host} session={sync.session} path={img.path} />}
                </button>
                <button
                  className="absolute -top-1 -right-1 z-[1] flex size-4 items-center justify-center rounded-full border bg-popover text-popover-foreground shadow-sm hover:bg-accent"
                  title="그림 빼기"
                  onClick={() => removeImage(img)}
                >
                  <XIcon className="size-2.5" />
                </button>
              </span>
            ))}
          </div>
        )}
        <div className="flex items-center gap-1.5">
          <input
            ref={photoInput}
            type="file"
            accept="image/*"
            multiple
            className="hidden"
            onChange={(e) => {
              const files = [...(e.target.files ?? [])];
              e.target.value = "";
              if (files.length) void attach(files);
            }}
          />
          <input
            ref={fileInput}
            type="file"
            multiple
            className="hidden"
            onChange={(e) => {
              const files = [...(e.target.files ?? [])];
              e.target.value = "";
              if (files.length) void attach(files);
            }}
          />
          <DropdownMenu modal={false}>
            <DropdownMenuTrigger asChild>
              <button
                className={cn("flex shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-accent hover:text-foreground", compact ? "-ml-1.5 size-10" : "size-7")}
                title="사진 · 파일"
                aria-label="사진 · 파일"
              >
                <PaperclipIcon className={compact ? "size-5" : "size-4"} />
              </button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start" side="top" className="min-w-36">
              <DropdownMenuItem onSelect={() => photoInput.current?.click()}>
                <ImageIcon className="size-4" />
                사진
              </DropdownMenuItem>
              <DropdownMenuItem disabled={!canFiles} title={canFiles ? undefined : "데몬을 업데이트하면 쓸 수 있어요"} onSelect={() => fileInput.current?.click()}>
                <FileIcon className="size-4" />
                파일
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
          <textarea
            ref={ref}
            rows={1}
            className={cn("min-h-7 min-w-0 flex-1 resize-none overflow-x-hidden bg-transparent px-1 py-1 outline-none placeholder:text-muted-foreground/70 thm-scroll", compact && "min-h-10 py-2 text-[16px]", text.startsWith("!") && "font-mono")}
            placeholder="메시지 입력"
            value={text}
            enterKeyHint={touch ? "enter" : "send"}
            data-chat-composer
            onChange={(e) => {
              recall.current = null;
              setText(e.target.value);
              setCaret(e.target.selectionStart);
            }}
            onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
            onPaste={(e) => {
              const files = imagesOf(e.clipboardData.files);
              if (!files.length) return;
              e.preventDefault();
              void attach(files);
            }}
            onKeyDown={(e) => {
              // 한글 조합 중의 Enter 는 조합을 끝내는 것이다
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (menu) {
                const move = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
                if (move) {
                  e.preventDefault();
                  return setCursor((pickAt + move + menu.length) % menu.length);
                }
                if (e.key === "Tab") {
                  e.preventDefault();
                  if (fileMode) return insertFile(menu[pickAt].text);
                  return insertSlash(menu[pickAt].text);
                }
                if (e.key === "Escape") {
                  e.preventDefault();
                  return setClosedFor(text);
                }
                if (e.key === "Enter" && !e.shiftKey && !touch) {
                  e.preventDefault();
                  return choose(menu[pickAt]);
                }
              }
              const el = e.currentTarget;
              // 쓴 글 불러오기: 첫 줄에서 ↑ 는 이전 글, 마지막 줄에서 ↓ 는 다음 글 (불러오기 전에 쓰던 글로 돌아온다)
              if (e.key === "ArrowUp" && !e.shiftKey && history.length && !el.value.slice(0, el.selectionStart).includes("\n")) {
                const at = recall.current ? recall.current.at - 1 : history.length - 1;
                if (at < 0) return;
                e.preventDefault();
                recall.current = { at, draft: recall.current?.draft ?? text };
                return setText(history[at]);
              }
              if (e.key === "ArrowDown" && !e.shiftKey && recall.current && !el.value.slice(el.selectionEnd).includes("\n")) {
                e.preventDefault();
                const at = recall.current.at + 1;
                if (at >= history.length) {
                  setText(recall.current.draft);
                  recall.current = null;
                } else {
                  recall.current = { ...recall.current, at };
                  setText(history[at]);
                }
                return;
              }
              if (e.key === "Enter" && !e.shiftKey && !e.altKey) {
                // 화면 키보드에는 ⇧ Enter 가 없다. Enter 는 줄을 바꾸고, 보내기는 단추로 한다
                if (touch && !e.metaKey && !e.ctrlKey) return;
                e.preventDefault();
                recall.current = null;
                submit(e.metaKey || e.ctrlKey);
              } else if (e.key === "Escape" && working) {
                e.preventDefault();
                interrupt();
              } else if (e.key === "Escape" && !text && !images.length) {
                // 빈 입력창에서 Esc 두 번: 되감기 (claude 터미널 화면과 같다)
                e.preventDefault();
                const now = Date.now();
                if (now - lastEsc.current < 600) {
                  lastEsc.current = 0;
                  onRewind();
                } else lastEsc.current = now;
              }
            }}
          />
          {working && (
            <button
              className={cn("flex shrink-0 items-center justify-center rounded-full bg-foreground/10 text-foreground hover:bg-foreground/20", compact ? "size-10" : "size-7")}
              title="중단 (Esc)"
              aria-label="중단"
              onClick={interrupt}
            >
              <StopIcon weight="fill" className={compact ? "size-4" : "size-3"} />
            </button>
          )}
          <button
            className={cn(
              "flex shrink-0 items-center justify-center rounded-full bg-primary text-primary-foreground transition-colors hover:bg-primary/90 disabled:bg-muted disabled:text-muted-foreground/45 disabled:opacity-100",
              compact ? "-mr-1 size-10" : "size-7",
            )}
            title={touch ? "보내기" : "보내기 (Enter)"}
            aria-label="보내기"
            disabled={!text.trim() && !images.length}
            onClick={() => submit()}
          >
            <ArrowUpIcon weight="bold" className={compact ? "size-4.5" : "size-3.5"} />
          </button>
        </div>
        {footer}
      </div>
      {preview !== null && images[preview] && (
        <PhotoLightbox
          photo={{
            title: `붙인 그림 #${images[preview].n ?? preview + 1}`,
            meta: "보내기 전",
            src: previewSrc,
            loading: previewSrc === null && previewError === null,
            error: previewError,
          }}
          index={preview}
          count={images.length}
          onIndex={setPreview}
          onClose={() => setPreview(null)}
        />
      )}
    </div>
  );
}

/** 입력창 위에 뜨는 `/` 명령 목록. ↑↓ 로 고르고 Enter 로 보내고 Tab 으로 채운다 */
function SlashMenu({ items, at, onHover, onPick }: { items: SlashItem[]; at: number; onHover: (i: number) => void; onPick: (c: SlashItem) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    ref.current?.querySelector(`[data-index="${at}"]`)?.scrollIntoView({ block: "nearest" });
  }, [at]);
  // 명령 목록이면 묶음마다 구분선과 묶음 이름을 둔다 (값 · 지난 대화 목록에는 없다)
  const grouped = items.some((c) => c.group);
  return (
    <div ref={ref} className="absolute inset-x-0 bottom-full z-[2] mb-1 max-h-72 overflow-y-auto rounded-lg border bg-popover p-1 text-popover-foreground shadow-lg thm-scroll">
      {items.map((c, i) => (
        <Fragment key={c.key}>
          {grouped && c.group !== items[i - 1]?.group && (
            <div className={cn("px-2 pt-1 pb-0.5 text-2xs font-medium text-muted-foreground", i > 0 && "mt-1 border-t pt-1.5")}>{c.group}</div>
          )}
          <button
            data-index={i}
            className={cn("flex w-full items-center gap-3 rounded-md px-2 py-1 text-left", i === at && "bg-accent")}
            // 정의 파일 경로
            title={c.where}
            // 누를 때 입력창 포커스를 빼앗지 않는다
            onPointerDown={(e) => e.preventDefault()}
            onPointerMove={() => i !== at && onHover(i)}
            onClick={() => onPick(c)}
          >
            {c.wide ? (
              <>
                <span className="min-w-0 flex-1 truncate text-xs">{c.label}</span>
                <span className="shrink-0 text-xs text-muted-foreground tabular-nums">{c.desc}</span>
              </>
            ) : (
              <>
                <span className="max-w-[45%] min-w-28 shrink-0 truncate font-mono text-xs">{c.label}</span>
                <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{c.desc}</span>
                {c.kind && <span className="shrink-0 text-2xs text-muted-foreground/80">{c.kind}</span>}
                {c.scope && <span className="w-9 shrink-0 text-2xs text-muted-foreground/80">{c.scope}</span>}
              </>
            )}
            {!c.send && <CaretRightIcon className="size-3 shrink-0 text-muted-foreground" />}
          </button>
        </Fragment>
      ))}
    </div>
  );
}

/** 남은 시간을 `1일 23시간` · `3시간 5분` · `12분` 으로 */
/** USD 센트를 `$12` · `$2,100` 처럼 */
function dollars(cents: number): string {
  return `$${Math.round(cents / 100).toLocaleString("en-US")}`;
}

function untilLabel(resetsAt: number): string {
  const m = Math.max(0, Math.round((resetsAt * 1000 - Date.now()) / 60000));
  if (m >= 1440) return `${Math.floor(m / 1440)}일 ${Math.floor((m % 1440) / 60)}시간`;
  if (m >= 60) return `${Math.floor(m / 60)}시간 ${m % 60}분`;
  return `${m}분`;
}

/**
 * 입력창 카드 아래 상태 줄: 모델 · 생각 강도 · 권한 모드(눌러서 바꾼다), 백그라운드 작업, 사용량, 컨텍스트, 계정.
 * 값은 claude 가 상태 줄 명령에 넘겨 주는 것을 데몬이 받아 둔 것이다 (`agent.usage`, thuminal 실행기로 실행한 claude).
 * 그 값이 없는 세션(앞서 실행해 둔 claude)은 대화 기록에서 읽은 것(`status`)으로 대신한다.
 * 여기서 바꾼 모델 · 강도는 그 세션에만 적용한다 (claude 빠른 모델 고르기 창, `model-picker.ts`). 입력창에 친 `/model` · `/effort` 는 기본값으로도 저장한다
 */
function StatusLine({
  compact,
  status,
  agent,
  models,
  efforts,
  shown,
  changes,
  locked,
  later,
  mode,
  onMode,
  onPick,
}: {
  /** 폰: 여러 줄로 꺾지 않고 한 줄로 두고 옆으로 넘긴다. 컨텍스트를 맨 앞에 둔다 */
  compact?: boolean;
  status: ChatStatus;
  agent: AgentInfo | null;
  models: SlashChoice[];
  efforts: SlashChoice[];
  /** claude 가 알린 지금 값 */
  shown: { model: string | null; effort: string | null };
  /** 골라서 바꾸는 중인 것 (`picks.ts`) */
  changes: Changes;
  /** 일하는 중이라 바꿀 수 없다 */
  locked: boolean;
  /** 지금 바꾸면 다음 요청부터 쓴다 */
  later: boolean;
  mode: ModeId | null;
  onMode: (target: ModeId) => void;
  onPick: (command: "model" | "effort", choice: SlashChoice) => void;
}) {
  const u = agent?.usage ?? null;
  const used = u?.context_tokens ?? status.context_tokens ?? null;
  const size = u?.context_size ?? status.context_window ?? null;
  // 비율은 데몬이 준 auto-compact 창 기준 값을 쓴다 (모델의 전체 창으로 다시 세면 실제보다 작게 보인다)
  const pct = u?.context_pct ?? (used !== null && size ? Math.min(100, Math.round((used / size) * 100)) : null);
  const usedLabel = used === null ? "–" : tokenLabel(used);
  const tone = (p: number) => (p >= 85 ? "text-agent-failed" : p >= 60 ? "text-agent-attention" : "");
  const trigger = cn(
    "flex items-center gap-1 rounded-full border border-primary/10 bg-primary/5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:pointer-events-none disabled:opacity-40",
    compact ? "h-9 shrink-0 px-3 text-[12px]" : "h-[22px] px-2 text-[11px]",
  );
  const caret = <CaretRightIcon className="size-2.5 rotate-90 opacity-60" />;
  const face = (kind: keyof Changes, now: string) => {
    const c = changes[kind];
    return (
      <>
        {c?.busy && <StatusIndicator status="working" />}
        <span className={cn(c?.busy && "text-foreground")}>{c?.label ?? now}</span>
        {c?.busy && <span className="sr-only">바꾸는 중</span>}
        {caret}
      </>
    );
  };
  const hint = (kind: keyof Changes, name: string) =>
    changes[kind]?.busy ? `${name} 바꾸는 중` : locked ? `${name} (작업이 끝나면 바꿀 수 있어요)` : `${name} 바꾸기`;
  const row = compact ? "min-h-10 gap-2.5 text-[13px]" : "gap-2.5 text-xs";
  const mark = (on: boolean) => <CheckIcon weight="bold" className={cn("size-3 shrink-0", on ? "text-foreground" : "invisible")} />;
  const pick = (name: string, command: "model" | "effort", choices: SlashChoice[]) => {
    const now = changes[command]?.label ?? shown[command];
    const at = command === "model" ? currentModelChoice(choices, now) : now;
    return (
      <DropdownMenu modal={false}>
        <DropdownMenuTrigger asChild disabled={locked}>
          <button className={trigger} title={hint(command, name)} aria-busy={changes[command]?.busy}>
            {face(command, shown[command] ?? name)}
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" side="top" className="max-h-80 min-w-44 overflow-y-auto">
          <DropdownMenuLabel className="text-[11px] font-normal text-muted-foreground">{later ? "이 세션에만, 다음 요청부터 적용돼요" : "이 세션에만 적용돼요"}</DropdownMenuLabel>
          {choices.map((c) => (
            <DropdownMenuItem key={c.value} onSelect={() => onPick(command, c)} className={row} aria-current={c.value === at || undefined}>
              {mark(c.value === at)}
              <span className={cn("font-mono", c.value === at && "font-medium")}>{c.value}</span>
              {c.desc && <span className="ml-auto text-muted-foreground">{c.desc}</span>}
            </DropdownMenuItem>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
    );
  };
  const limit = (label: string, p: number | null | undefined, resets: number | null | undefined) =>
    p == null ? null : (
      <span className={cn("tabular-nums", tone(p))} title={resets ? `${label} 한도의 ${p}%를 썼어요. ${untilLabel(resets)} 뒤에 다시 차요` : `${label} 한도의 ${p}%를 썼어요`}>
        {label} {p}%{resets ? <span className="opacity-70"> ↻{untilLabel(resets)}</span> : null}
      </span>
    );
  // Enterprise 처럼 5시간 · 7일 대신 금액 한도가 오는 계정 ($쓴 금액 / $한도)
  const spendPct = u?.spend_pct;
  const period = u?.spend_period === "daily" ? "오늘" : u?.spend_period === "weekly" ? "이번 주" : u?.spend_period === "monthly" ? "이번 달" : "이번 기간";
  const hasSpend = u?.spend_used_cents != null;
  const spend =
    spendPct == null && !hasSpend ? null : (
      <span
        className={cn("tabular-nums", spendPct != null && tone(spendPct))}
        title={`${hasSpend ? `${period} 사용 금액` : `${period} 한도`}${spendPct != null ? `, 한도의 ${spendPct}%를 썼어요` : ""}${u?.spend_resets ? `. ${untilLabel(u.spend_resets)} 뒤에 다시 차요` : ""}`}
      >
        {hasSpend ? `${dollars(u!.spend_used_cents!)}${u!.spend_limit_cents != null ? ` / ${dollars(u!.spend_limit_cents)}` : ""}` : `${period} ${spendPct}%`}
        {u?.spend_resets ? <span className="opacity-70"> ↻{untilLabel(u.spend_resets)}</span> : null}
      </span>
    );
  const now = MODES.find((m) => m.id === mode);
  const context = (
    <span
      className="inline-flex shrink-0 items-center gap-1.5 tabular-nums"
      title={used === null ? "컨텍스트 사용량" : `컨텍스트 ${used.toLocaleString("en-US")} 토큰${pct !== null ? ` · auto-compact 기준 ${pct}%` : ""}`}
    >
      <span className={cn(pct !== null && tone(pct))}>컨텍스트</span>
      {pct !== null && !compact && (
        <span className="inline-block h-1 w-14 overflow-hidden rounded-full bg-foreground/15">
          <span
            className={cn("block h-full rounded-full", pct >= 85 ? "bg-agent-failed" : pct >= 60 ? "bg-agent-attention" : "bg-foreground/75")}
            style={{ width: `${pct}%` }}
          />
        </span>
      )}
      {(!compact || pct === null) && <span className={cn(pct !== null && tone(pct))}>{usedLabel}</span>}
      {pct !== null && <span className={cn("tabular-nums", tone(pct))}>{pct}%</span>}
    </span>
  );
  const items = (
    <>
      {pick("모델", "model", models)}
      {pick("생각 강도", "effort", efforts)}
      {now && (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild disabled={locked}>
            <button className={cn(trigger, mode === "bypassPermissions" && "text-agent-attention")} title={hint("mode", "권한 모드")} aria-busy={changes.mode?.busy}>
              {face("mode", now.label)}
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" side="top" className="min-w-64">
            {MODES.map((m) => (
              <DropdownMenuItem key={m.id} onSelect={() => m.id !== mode && onMode(m.id)} className={row} aria-current={m.id === mode || undefined}>
                {mark(m.id === mode)}
                <span className={cn("font-mono", m.id === mode && "font-medium")}>{m.label}</span>
                <span className="ml-auto text-muted-foreground">{m.desc}</span>
              </DropdownMenuItem>
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
      )}
      {/* 일하는 동안에는 뒤로 돌린 서브에이전트도 여기 보인다 (답이 끝나면 대화 끝에 보인다) */}
      {agent?.state === "working" && backgroundOf(agent).agents.length > 0 && (
        <span className="px-1" title={taskLabels(backgroundOf(agent).agents) || undefined}>
          서브에이전트 {backgroundOf(agent).agents.length}
        </span>
      )}
      <BackgroundChip agent={agent} text className="max-w-60 shrink px-1" />
      <span className={cn("ml-auto flex items-center justify-end gap-x-2.5", compact ? "shrink-0 pl-1" : "flex-wrap")}>
        {limit("5시간", u?.five_hour_pct, u?.five_hour_resets)}
        {limit("7일", u?.seven_day_pct, u?.seven_day_resets)}
        {spend}
        {!compact && context}
        {u?.account && <span className="max-w-40 truncate" title={u.account}>{u.account.split("@")[0]}</span>}
      </span>
    </>
  );
  return (
    <div
      className={cn(
        "flex w-full items-center border-t pt-1.5 text-[11px] text-muted-foreground",
        compact ? "gap-x-2" : "flex-wrap gap-x-1 gap-y-1",
      )}
    >
      {compact && context}
      {compact ? <div className="flex min-w-0 flex-1 items-center gap-x-1.5 overflow-x-auto whitespace-nowrap [scrollbar-width:none]">{items}</div> : items}
    </div>
  );
}

/** 그림으로 붙일 파일 (끌어 놓은 경로) */
const IMAGE_FILE = /\.(png|jpe?g|gif|webp|bmp|heic)$/i;

/** claude 화면의 고르기 창을 0.7초마다 읽는다 (active 인 동안만) */
function useTuiMenu(host: HostApi, session: SessionId, active: boolean): TuiMenu | null {
  const [menu, setMenu] = useState<TuiMenu | null>(null);
  const last = useRef("");
  useEffect(() => {
    if (!active) {
      last.current = "";
      setMenu(null);
      return;
    }
    let alive = true;
    const read = () =>
      host.readScreen(session, false).then(
        (text) => {
          if (!alive) return;
          const m = parseTuiMenu(text);
          const key = JSON.stringify(m);
          if (key === last.current) return;
          last.current = key;
          setMenu(m);
        },
        () => undefined,
      );
    void read();
    const t = window.setInterval(() => void read(), 700);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [host, session, active]);
  return menu;
}

/**
 * claude 화면에 뜬 고르기 창을 카드로 그린다. 번호 창(권한 묻기 · 계획 승인 · 되감기 확인)은 누르면 그 번호를,
 * 되감기 목록은 그 줄로 옮겨 Enter 를 넣는다. 항목 글은 claude 가 띄운 그대로다
 */
function TuiMenuCard({
  menu,
  tool,
  plan,
  onPick,
  onCancel,
  onTerminal,
}: {
  menu: TuiMenu;
  /** 기록에서 아직 결과가 없는 도구 호출 */
  tool: ToolCall | null;
  plan: React.ReactNode;
  onPick: (i: number) => void;
  onCancel: () => void;
  onTerminal: () => void;
}) {
  const permission = isPermissionMenu(menu);
  // 화면이 묻는 그 호출이면 기록의 것(줄이 접히지 않은 명령)을, 아니면 화면 상자의 글을 그대로 보인다
  const asked = permission && tool && sameAsBox(permissionDetail(tool.input), menu.body) ? tool : null;
  const title = menu.kind === "rewind" ? "되감기" : asked ? `claude가 ${asked.name} 실행을 허용할지 물어요` : permission ? "claude가 실행을 허용할지 물어요" : menu.title || "claude가 묻고 있어요";
  // [거절] 이 있으면 같은 일을 하는 [취소] 는 두지 않는다
  const canDeny = permission && menu.options.some((o) => permissionLabel(o.label) === "거절");
  return (
    <div className="mb-2 flex flex-col gap-2 rounded-lg border border-agent-attention/50 bg-card p-3">
      {plan && <div className="thm-chat-md thm-scroll max-h-72 overflow-y-auto rounded border bg-background/60 px-3 py-2">{plan}</div>}
      <p className="font-medium">{title}</p>
      {asked ? (
        <PermissionDetail input={asked.input} />
      ) : (
        permission && menu.body && <pre className="thm-scroll max-h-48 overflow-auto rounded-md border bg-background px-2.5 py-1.5 font-mono text-xs break-words whitespace-pre-wrap text-foreground select-text">{menu.body}</pre>
      )}
      <div className="flex flex-col gap-1">
        {menu.options.map((o, i) => {
          const name = permission ? permissionLabel(o.label) : null;
          return (
            <button
              key={`${i}:${o.label}`}
              className={cn("thm-chat-option flex items-center gap-2 rounded-md border px-2.5 py-1.5 text-left hover:bg-accent active:bg-accent/70", i === menu.cursor && "border-ring")}
              onClick={() => onPick(i)}
            >
              {o.key && <span className="shrink-0 text-xs text-muted-foreground tabular-nums">{o.key}</span>}
              <span className="min-w-0 flex-1 break-words">
                {name ?? o.label}
                {/* 어디까지 허용하는지는 claude 가 쓴 글에만 있다 */}
                {name && !/^(yes|no)$/i.test(o.label) && <span className="block text-xs text-muted-foreground">{o.label.replace(/^yes, and /i, "")}</span>}
              </span>
              {o.detail && <span className="shrink-0 text-xs text-muted-foreground">{o.detail}</span>}
            </button>
          );
        })}
      </div>
      <div className="thm-chat-actions flex items-center gap-2">
        {!canDeny && (
          <Button size="xs" variant="outline" onClick={onCancel}>
            취소
          </Button>
        )}
        <button className="ml-auto text-xs text-muted-foreground hover:text-foreground" onClick={onTerminal}>
          원본
        </button>
      </div>
    </div>
  );
}

/** 터미널 기본 색 16개 (도구 결과의 색 코드) */
const ANSI_CLASS = [
  "text-muted-foreground",
  "text-red-600 dark:text-red-400",
  "text-green-600 dark:text-green-400",
  "text-yellow-600 dark:text-yellow-400",
  "text-blue-600 dark:text-blue-400",
  "text-fuchsia-600 dark:text-fuchsia-400",
  "text-cyan-600 dark:text-cyan-400",
  "text-foreground",
];

function AnsiText({ text }: { text: string }) {
  return (
    <>
      {ansiPieces(text).map((p, i) =>
        p.fg === undefined && !p.bold ? (
          p.text
        ) : (
          <span key={i} className={cn(p.fg !== undefined && ANSI_CLASS[p.fg % 8], p.bold && "font-semibold")}>
            {p.text}
          </span>
        ),
      )}
    </>
  );
}

/**
 * 미리 보기 주소가 없는 붙인 그림 (다른 기기에서 붙였거나 끌어 놓은 파일): 데몬에서 작은 판을 받아 보인다.
 * 옛 데몬이거나 읽지 못하면 파일 이름으로 보인다
 */
function PasteThumb({ host, session, path }: { host: HostApi; session: SessionId; path: string }) {
  const [src, setSrc] = useState<string | null | false>(null);
  useEffect(() => {
    let alive = true;
    host.agentImage(session, `paste:${path}`, true).then(
      (r) => alive && setSrc(`data:${r.mediaType};base64,${r.data}`),
      () => alive && setSrc(false),
    );
    return () => {
      alive = false;
    };
  }, [host, session, path]);
  if (src) return <img src={src} alt="붙인 그림" className="h-14 rounded border object-cover" />;
  return (
    <span className={cn("flex h-14 max-w-40 items-center truncate rounded border px-2 text-xs text-muted-foreground", src === null && "animate-pulse")} title={path}>
      {path.split(/[\\/]/).pop()}
    </span>
  );
}
