// 폰 화면의 에이전트 목록: 지금 봐야 할 차례로 묶고, 줄마다 무엇을 기다리는지 · 얼마나 됐는지 글로 보인다.

import type { SessionInfo } from "@thuminal/term-core";

import { agentLabel, plainLine } from "./agent-title";
import type { Status } from "./Sidebar";

export type AgentGroup = "wait" | "work" | "done" | "rest";

/** 묶음 차례와 이름. limit 를 넘으면 [더 보기] 로 접는다 (답할 것과 일하는 것은 접지 않는다) */
export const AGENT_GROUPS: { key: AgentGroup; title: string; limit: number }[] = [
  { key: "wait", title: "응답 대기", limit: Infinity },
  { key: "work", title: "작업 중", limit: Infinity },
  { key: "done", title: "끝남", limit: 4 },
  { key: "rest", title: "입력 대기", limit: 3 },
];

/** 오류로 끝난 것도 사람이 이어 줘야 해서 응답 대기에 둔다 */
export function agentGroup(status: Status): AgentGroup {
  if (status === "attention" || status === "error") return "wait";
  if (status === "working" || status === "background") return "work";
  return status === "done" ? "done" : "rest";
}

/** 지난 때 (`방금` · `12분 전`). 때를 모르면 빈 글 */
export function agoText(at: number | null | undefined, now: number): string {
  if (!at) return "";
  const s = Math.max(0, (now - at) / 1000);
  if (s < 60) return "방금";
  if (s < 3600) return `${Math.floor(s / 60)}분 전`;
  if (s < 86400) return `${Math.floor(s / 3600)}시간 전`;
  return `${Math.floor(s / 86400)}일 전`;
}

/** 에이전트가 무엇을 기다리는지 한 줄 */
export function askText(tool: string | null | undefined): string {
  const t = (tool ?? "").toLowerCase().replace(/[^a-z0-9]/g, "");
  if (t === "askuserquestion" || t === "requestuserinput") return "질문에 답을 기다려요";
  if (t === "exitplanmode") return "계획을 확인해 달라고 해요";
  return tool ? `${tool} 실행 허락을 기다려요` : "입력을 기다려요";
}

/** 줄 제목: 하던 일. 아직 시킨 일이 없으면 빈 글 (줄은 있는 곳 이름을 제목으로 쓴다) */
export const agentTask = (s: SessionInfo): string => plainLine(agentLabel(s) ?? "");

/** 제목 밑 한 줄: 기다리는 것, 오류, 마지막 답. 제목과 같은 글이면 비운다 */
export function agentNote(s: SessionInfo, status: Status): string {
  const a = s.agent;
  if (!a) return "";
  if (status === "attention") return askText(a.tool_name);
  if (status === "background") return `백그라운드 작업 ${a.background_tasks}개`;
  const said = plainLine((status === "working" ? a.prompt : a.last_assistant_message || a.prompt) || "");
  return said === agentTask(s) || said.startsWith("<") ? "" : said;
}
