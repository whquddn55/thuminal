// 폰 화면의 목록 계산: 지금 봐야 할 에이전트, 최근에 일한 차례의 프로젝트, 새 작업 이름.

import type { RepoInfo, SessionInfo, WorktreeInfo } from "@thuminal/term-core";

import { agentsText, isDone, type Status } from "./agent-status";
import { agentLabel, plainLine } from "./agent-title";

export type AgentGroup = "wait" | "new" | "work";

/** 묶음 차례와 이름. limit 를 넘으면 [더 보기] 로 접는다 (답할 것과 일하는 것은 접지 않는다). 읽은 것은 프로젝트 목록이 보인다 */
export const AGENT_GROUPS: { key: AgentGroup; title: string; limit: number }[] = [
  { key: "wait", title: "응답 대기", limit: Infinity },
  // 많으면 그 밑의 "작업 중"이 한 화면 넘게 밀린다
  { key: "new", title: "새 결과", limit: 3 },
  { key: "work", title: "작업 중", limit: Infinity },
];

/** 오류로 끝난 것도 사람이 이어 줘야 해서 응답 대기에 둔다. 이미 읽은 답과 쉬는 것은 null */
export function agentGroup(status: Status, unread: boolean): AgentGroup | null {
  if (status === "attention" || status === "error") return "wait";
  // 서브에이전트를 기다리는 것은 끝나면 저절로 이어서 답한다. 개발 서버 같은 명령만 돌면 답은 끝난 것이다
  if (status === "working" || status === "agents") return "work";
  return isDone(status) && unread ? "new" : null;
}

const DAY = 86_400_000;

/** 며칠 전인지 (달력 날짜로 센다. 어젯밤은 몇 시간 전이어도 어제다) */
function daysAgo(at: number, now: number): number {
  const midnight = (t: number) => new Date(t).setHours(0, 0, 0, 0);
  return Math.max(0, Math.round((midnight(now) - midnight(at)) / DAY));
}

/** 지난 때 (`방금` · `12분 전` · `3시간 전` · `어제` · `4일 전` · `11월 3일`). 때를 모르면 빈 글 */
export function agoText(at: number | null | undefined, now: number): string {
  if (!at) return "";
  const s = Math.max(0, (now - at) / 1000);
  if (s < 60) return "방금";
  if (s < 3600) return `${Math.floor(s / 60)}분 전`;
  const days = daysAgo(at, now);
  if (days === 0) return `${Math.floor(s / 3600)}시간 전`;
  if (days === 1) return "어제";
  if (days < 7) return `${days}일 전`;
  const d = new Date(at);
  return `${d.getFullYear() === new Date(now).getFullYear() ? "" : `${d.getFullYear()}년 `}${d.getMonth() + 1}월 ${d.getDate()}일`;
}

/** 프로젝트 목록을 나누는 날짜 이름. 때를 모르는 것은 끝에 둔다 */
export function dayTitle(at: number, now: number): string {
  if (!at) return "기록 없음";
  const days = daysAgo(at, now);
  return days === 0 ? "오늘" : days === 1 ? "어제" : days < 7 ? "지난 7일" : "그 전";
}

/** 마지막으로 일한 때 (데몬 `SessionInfo::last_worked` 와 같다). 출력이나 이어 붙이기는 세지 않는다 */
export function lastWorked(s: SessionInfo): number {
  const a = s.agent;
  return Math.max(s.worked_at ?? 0, a?.turn_ended_at ?? 0, a?.prompt ? a.updated_at : 0);
}

/** 워크트리 하나에서 한 일 */
export interface PlaceWork {
  w: WorktreeInfo;
  at: number;
  /** 줄에 보일 세션: 응답을 기다리는 것, 없으면 마지막으로 일한 에이전트 */
  lead: SessionInfo | null;
  terminals: number;
}

export interface ProjectWork {
  repo: RepoInfo;
  at: number;
  /** 최근에 일한 차례. 첫 줄은 늘 있다 */
  places: PlaceWork[];
  /** 터미널도 없고 일주일 넘게 손대지 않은 워크트리 (접어 둔다) */
  quiet: PlaceWork[];
}

/** 프로젝트를 마지막으로 일한 차례로 세운다. 때가 같으면(옛 데몬) 등록한 차례 그대로다 */
export function projectWork(repos: RepoInfo[], worktrees: WorktreeInfo[], sessionsIn: (path: string) => SessionInfo[], now: number): ProjectWork[] {
  const place = (w: WorktreeInfo): PlaceWork => {
    const list = sessionsIn(w.path);
    const agents = list.filter((s) => s.agent && agentTask(s)).sort((a, b) => lastWorked(b) - lastWorked(a));
    return {
      w,
      at: Math.max(w.changed_at ?? 0, ...list.map(lastWorked)),
      lead: agents.find((s) => s.agent!.state === "needs_attention") ?? agents[0] ?? null,
      terminals: list.length,
    };
  };
  return repos
    .flatMap((repo) => {
      const all = worktrees
        .filter((w) => w.repo === repo.id)
        .map(place)
        .sort((a, b) => b.at - a.at || Number(b.w.is_main) - Number(a.w.is_main));
      if (!all.length) return [];
      const busy = (p: PlaceWork, i: number) => i === 0 || p.terminals > 0 || p.w.pinned || (p.at > 0 && daysAgo(p.at, now) < 7);
      const quiet = all.filter((p, i) => !busy(p, i));
      // 한 줄만 남기고 접지는 않는다
      const fold = quiet.length > 1;
      return [{ repo, at: all[0].at, places: fold ? all.filter(busy) : all, quiet: fold ? quiet : [] }];
    })
    .sort((a, b) => b.at - a.at);
}

/** 찾는 글이 프로젝트 · 워크트리 이름 · 브랜치 · 하던 일에 있는지 */
export function matchesPlace(repo: RepoInfo, p: PlaceWork, query: string): boolean {
  const text = [repo.name, p.w.name, p.w.branch, p.lead && agentTask(p.lead)].filter(Boolean).join(" ").toLowerCase();
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((q) => text.includes(q));
}

/** 시킨 말에서 워크트리 이름을 뽑는다: 첫 문장에서 낱말이 잘리지 않게 max 글자까지 */
export function workName(text: string, max = 32): string {
  const line = plainLine(text.trim().split(/\n|(?<=[.!?。])\s/)[0] ?? "").replace(/[.!?。]+$/, "");
  if (line.length <= max) return line;
  const cut = line.slice(0, max + 1).lastIndexOf(" ");
  return line.slice(0, cut > max / 2 ? cut : max).trim();
}

/** 이미 있는 브랜치면 뒤에 번호를 붙인다 */
export function freeBranch(branch: string, taken: string[]): string {
  if (!taken.includes(branch)) return branch;
  for (let n = 2; ; n++) if (!taken.includes(`${branch}-${n}`)) return `${branch}-${n}`;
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

/** 제목 밑 한 줄: 기다리는 것, 일하는 서브에이전트, 오류, 마지막 답. 제목과 같은 글이면 비운다 */
export function agentNote(s: SessionInfo, status: Status): string {
  const a = s.agent;
  if (!a) return "";
  if (status === "attention") return askText(a.tool_name);
  if (status === "agents") return agentsText(a);
  const said = plainLine((status === "working" ? a.prompt : a.last_assistant_message || a.prompt) || "");
  return said === agentTask(s) || said.startsWith("<") ? "" : said;
}
