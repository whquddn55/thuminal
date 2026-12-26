// 알림: 에이전트가 일을 마치거나, 묻거나, 오류로 끝나거나, 터미널 벨·알림(OSC 9/777)이 오면 운영체제 알림을 띄운다.
//
// 데몬이 보내는 세션 정보가 바뀔 때 앞뒤를 견줘 정한다. 지금 보고 있는 칸(앱이 앞에 있고 그 칸이 보이는 탭에 있다)이면 띄우지 않는다.
// 에이전트 팀원은 리더가 알려 주므로 띄우지 않는다. 리더가 팀원을 거느리고 있으면, 팀원이 아직 일하는 동안에는
// 리더의 중간 턴을 알리지 않고, 같은 완료를 10초 안에 두 번 알리지 않는다 (팀원의 idle 알림이 만드는 중복 턴).

import type { SessionInfo } from "@thuminal/term-core";

import { backgroundOf, waitsForAgents } from "./agent-status";

export interface NotifySettings {
  /** 모두 끄기 */
  enabled: boolean;
  /** 에이전트가 일을 마쳤다 */
  done: boolean;
  /** 에이전트가 묻고 있다, 턴이 오류로 끝났다 */
  attention: boolean;
  /** 터미널 벨, 터미널이 보낸 알림 */
  bell: boolean;
  sound: boolean;
  /** 안 읽은 워크트리를 사이드바 맨 위에 모아 보인다 (모든 호스트) */
  pinUnread: boolean;
}

const KEY = "thuminal.notify";
const DEFAULTS: NotifySettings = { enabled: true, done: true, attention: true, bell: true, sound: true, pinUnread: true };

export function loadNotifySettings(): NotifySettings {
  try {
    return { ...DEFAULTS, ...JSON.parse(localStorage.getItem(KEY) ?? "{}") };
  } catch {
    return DEFAULTS;
  }
}

export function saveNotifySettings(n: NotifySettings) {
  localStorage.setItem(KEY, JSON.stringify(n));
}

export interface Notice {
  kind: "done" | "attention" | "bell";
  subtitle: string;
  body: string;
}

const clip = (s: string, n = 180) => (s.length > n ? `${s.slice(0, n - 1)}…` : s);
const agentName = (a: { kind: string }) => (a.kind === "claude" ? "claude" : a.kind);

/** 막 뜬 팀원을 대기로 보는 시간. 이 안에 보고가 없으면 팀원이 아니거나 멈춘 것으로 본다 */
const FRESH_TEAMMATE_MS = 120_000;
/** 같은 팀 완료를 두 번 알리지 않는 시간 */
export const TEAM_DONE_COALESCE_MS = 10_000;

/**
 * 팀원이 아직 일을 끝내지 않았는지. 리더의 완료 알림을 미룰지 정한다.
 * 작업 중 · 권한 대기, 백그라운드 서브에이전트가 남은 idle, 막 떠서 아직 턴을 끝내지 않은 팀원은 대기다.
 * 세션이 끝났거나, 사용자가 멈춘 팀원, 오류로 끝난 팀원은 아니다.
 */
export function teammatePending(s: SessionInfo, now = Date.now()): boolean {
  if (s.state.state === "exited") return false;
  const a = s.agent;
  const fresh = now - s.created_at < FRESH_TEAMMATE_MS;
  if (!a) return fresh;
  if (a.state === "working" || a.state === "needs_attention") return true;
  if (a.state !== "idle") return false;
  if (waitsForAgents(a)) return true;
  if (a.interrupted) return false;
  return !a.turn_ended_at && fresh;
}

export interface NoticeContext {
  /** 리더 세션의 팀원들 (팀이 아니면 빈 배열) */
  teammates?: SessionInfo[];
  /** 이 세션의 마지막 완료 알림을 띄운 때 (ms) */
  lastDoneAt?: number;
  now?: number;
}

/** 세션 정보가 prev → next 로 바뀌었을 때 띄울 알림 (없으면 null) */
export function noticeFor(prev: SessionInfo | undefined, next: SessionInfo, ctx: NoticeContext = {}): Notice | null {
  if (next.labels["team.leader"]) return null;
  const a = next.agent;
  const p = prev?.agent;
  if (a) {
    const name = agentName(a);
    // 일하던 것이 끝났을 때만 알린다. 껐다 켠 대화는 쉬던 채로 지난 턴이 되살아나므로 새로 끝난 것이 아니다
    const ended = (p?.state === "working" || p?.state === "needs_attention") && !!a.turn_ended_at && a.turn_ended_at !== p.turn_ended_at;
    if (a.state === "needs_attention" && p?.state !== "needs_attention") {
      const what = a.tool_name ? `${a.tool_name} 도구를 써도 되는지 물어요` : "입력을 기다려요";
      return { kind: "attention", subtitle: `${name}가 묻고 있어요`, body: clip(`${what}${a.prompt ? ` · ${a.prompt}` : ""}`) };
    }
    if (a.state === "failed" && ended) {
      return { kind: "attention", subtitle: `${name} 턴이 오류로 끝났어요`, body: clip(a.last_assistant_message || a.prompt || "") };
    }
    // 사용자가 멈춘 턴은 알리지 않는다
    // 백그라운드 서브에이전트를 기다리며 끝낸 턴은 아직 일을 마친 것이 아니다. 개발 서버처럼 명령만 돌고 있으면 답은 끝난 것이다
    if (a.state === "idle" && !a.interrupted && !waitsForAgents(a) && ended) {
      const mates = ctx.teammates ?? [];
      if (mates.length) {
        const now = ctx.now ?? Date.now();
        // 팀원이 아직 일하는 중이면 리더의 중간 턴이다
        if (mates.some((m) => teammatePending(m, now))) return null;
        // 같은 완료를 잇달아 알리지 않는다 (팀원 idle 알림이 만든 중복 턴)
        if (ctx.lastDoneAt && now - ctx.lastDoneAt < TEAM_DONE_COALESCE_MS) return null;
      }
      const serving = backgroundOf(a).commands.length ? " · 백그라운드 명령 실행 중" : "";
      return { kind: "done", subtitle: `${name}가 일을 마쳤어요${serving}`, body: clip(a.last_assistant_message || a.prompt || "") };
    }
  }
  if ((next.bell_at ?? 0) > (prev?.bell_at ?? 0) && prev) {
    return { kind: "bell", subtitle: "벨이 울렸어요", body: clip(next.title) };
  }
  return null;
}

/** 이 종류의 알림을 띄울지 */
export function allowed(s: NotifySettings, kind: Notice["kind"]): boolean {
  return s.enabled && s[kind];
}
