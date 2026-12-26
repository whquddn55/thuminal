// 에이전트 상태 한 낱말. 데스크톱(사이드바 · 탭)과 폰이 같은 뜻 · 같은 차례로 쓴다. 데몬 쪽 짝은 `push.rs` 의 `status_of` 다.
//
// 턴이 끝난 뒤 백그라운드에 남은 것은 두 가지로 갈린다:
// - 서브에이전트: 끝나면 claude 가 저절로 이어서 일한다. 답이 왔어도 아직 일하는 중이다 (`agents`)
// - 명령(개발 서버, Monitor): 끝나지 않기도 한다. 답은 끝난 것이고 뒤에서 무엇이 도는지만 덧붙인다 (`background`)

import type { AgentInfo, BackgroundTask, SessionInfo } from "@thuminal/term-core";

export type Status = "attention" | "working" | "agents" | "background" | "error" | "interrupted" | "done" | "ready" | "active" | "failed" | "inactive";

/** 백그라운드에 남은 것을 종류로 나눈다. 종류를 모르는 옛 데몬의 것은 명령으로 본다 (끝난 답을 일하는 중으로 붙들지 않게) */
export function backgroundOf(a: AgentInfo | null | undefined): { agents: BackgroundTask[]; commands: BackgroundTask[] } {
  const list = a?.background ?? Array.from({ length: a?.background_tasks ?? 0 }, (_, i): BackgroundTask => ({ id: `?${i}`, kind: "shell" }));
  return { agents: list.filter((t) => t.kind === "agent"), commands: list.filter((t) => t.kind !== "agent") };
}

/** 턴은 끝났지만 백그라운드 서브에이전트가 일하는 중이다. 끝나면 저절로 이어서 일하므로 아직 마친 것이 아니다 */
export function waitsForAgents(a: AgentInfo): boolean {
  return a.state === "idle" && backgroundOf(a).agents.length > 0;
}

/** 에이전트 하나의 상태: 부름, 일하는 중, 서브에이전트를 기다림, 오류로 끝남, 멈춤, 턴을 끝냄(뒤에서 명령이 돎), 막 떠서 기다림 */
export function agentStatus(a: AgentInfo): Status {
  switch (a.state) {
    case "needs_attention":
      return "attention";
    case "working":
      return "working";
    case "failed":
      return "error";
    default:
      // 사용자가 멈춘 턴은 "끝남" 이 아니다 (Orca 처럼 흐린 점)
      if (a.interrupted) return "interrupted";
      if (waitsForAgents(a)) return "agents";
      if (backgroundOf(a).commands.length) return "background";
      return a.turn_ended_at ? "done" : "ready";
  }
}

/** 급한 차례. 여럿을 한 점으로 보일 때 앞의 것을 고른다 */
const RANK: Status[] = ["attention", "error", "working", "agents", "background", "done", "interrupted", "ready"];

/** 목록을 세울 때의 차례. 뒤에서 명령이 도는 답도 끝난 답이라 같은 자리다 */
export const statusRank = (s: Status): number => RANK.indexOf(s === "background" ? "done" : s);

/** 끝난 답인지 (뒤에서 명령이 돌고 있어도 답은 끝났다) */
export const isDone = (s: Status): boolean => s === "done" || s === "background";

/** 사람이 봐야 하는 상태. 안 읽은 알림이 있어도 종 대신 이 표시를 보인다 */
export const needsYou = (s: Status | null): boolean => s === "attention" || s === "error";

/** 워크스페이스 상태: 에이전트 가운데 가장 급한 것, 없으면 열린 터미널 · 끝난 터미널 · 없음 */
export function statusOf(sessions: SessionInfo[]): Status {
  const agents = sessions.flatMap((s) => (s.agent ? [agentStatus(s.agent)] : []));
  const top = RANK.find((r) => agents.includes(r));
  if (top) return top;
  if (sessions.some((s) => s.state.state === "running")) return "active";
  if (sessions.length) return "failed";
  return "inactive";
}

export const STATUS_LABEL: Record<Status, string> = {
  attention: "에이전트가 묻고 있어요",
  working: "에이전트가 일하는 중이에요",
  agents: "서브에이전트가 일하는 중이에요. 끝나면 이어서 답해요",
  background: "답을 마쳤어요. 백그라운드 명령은 실행 중이에요",
  error: "에이전트 턴이 오류로 끝났어요",
  interrupted: "에이전트를 멈췄어요",
  done: "에이전트가 일을 마쳤어요",
  ready: "에이전트가 첫 입력을 기다려요",
  active: "터미널이 열려 있어요",
  failed: "터미널이 끝났어요",
  inactive: "열린 터미널이 없어요",
};

/** 무엇이 도는지: 설명을 아는 것들. 하나도 모르면 빈 글 */
export const taskLabels = (list: BackgroundTask[]): string => list.flatMap((t) => (t.label ? [t.label] : [])).join(" · ");

/** `서브에이전트 2개 작업 중` (하나이고 무엇인지 알면 덧붙인다) */
export function agentsText(a: AgentInfo): string {
  const { agents } = backgroundOf(a);
  const only = agents.length === 1 ? agents[0].label : null;
  return `서브에이전트 ${agents.length}개 작업 중${only ? ` · ${only}` : ""}`;
}
