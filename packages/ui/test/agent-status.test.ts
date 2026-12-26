import type { AgentInfo, BackgroundTask, SessionInfo } from "@thuminal/term-core";
import { describe, expect, it, vi } from "vitest";

import { agentsText, agentStatus, backgroundOf, needsYou, statusOf, statusRank } from "../src/agent-status";

const agent = (fields: Partial<AgentInfo>): AgentInfo => ({ kind: "claude", session_id: "s", state: "idle", updated_at: 0, turn_ended_at: 1, ...fields }) as AgentInfo;
const task = (kind: BackgroundTask["kind"], label?: string): BackgroundTask => ({ id: kind, kind, label });
const session = (a: AgentInfo | null, fields: Partial<SessionInfo> = {}) => ({ agent: a, labels: {}, state: { state: "running" }, ...fields }) as SessionInfo;

describe("agentStatus", () => {
  it("백그라운드 서브에이전트는 일하는 중, 백그라운드 명령은 끝난 답이다", () => {
    expect(agentStatus(agent({ background: [task("agent")] }))).toBe("agents");
    expect(agentStatus(agent({ background: [task("shell")] }))).toBe("background");
    expect(agentStatus(agent({ background: [task("shell"), task("agent")] }))).toBe("agents");
    expect(agentStatus(agent({}))).toBe("done");
  });

  it("답하는 중 · 묻는 중 · 오류 · 멈춤이 백그라운드보다 앞이다", () => {
    const background = [task("agent"), task("shell")];
    expect(agentStatus(agent({ state: "working", background }))).toBe("working");
    expect(agentStatus(agent({ state: "needs_attention", background }))).toBe("attention");
    expect(agentStatus(agent({ state: "failed", background }))).toBe("error");
    expect(agentStatus(agent({ interrupted: true, background }))).toBe("interrupted");
  });

  it("종류를 모르는 옛 데몬의 백그라운드 작업은 명령으로 본다", () => {
    const old = agent({ background_tasks: 2 });
    expect(agentStatus(old)).toBe("background");
    expect(backgroundOf(old).commands).toHaveLength(2);
  });

  it("아무 말도 하지 않은 에이전트는 첫 입력을 기다린다", () => {
    expect(agentStatus(agent({ turn_ended_at: null }))).toBe("ready");
  });
});

describe("여럿을 한 점으로", () => {
  it("가장 급한 것을 고른다", () => {
    const of = (...list: AgentInfo[]) => statusOf(list.map((a) => session(a)));
    const serving = agent({ background: [task("shell")] });
    const waiting = agent({ background: [task("agent")] });
    expect(of(agent({}), serving)).toBe("background");
    expect(of(serving, waiting)).toBe("agents");
    expect(of(waiting, agent({ state: "working" }))).toBe("working");
    expect(of(agent({ interrupted: true }), agent({}))).toBe("done");
    expect(of(agent({ state: "working" }), agent({ state: "failed" }))).toBe("error");
  });

  it("목록에서 명령이 도는 답은 끝난 답과 같은 자리다", () => {
    expect(statusRank("background")).toBe(statusRank("done"));
    expect(statusRank("agents")).toBeLessThan(statusRank("done"));
  });

  it("사람이 봐야 하는 것만 종에 가리지 않는다", () => {
    expect((["attention", "error", "working", "agents", "background", "done"] as const).filter(needsYou)).toEqual(["attention", "error"]);
  });
});

it("서브에이전트가 하나이고 무엇인지 알면 덧붙인다", () => {
  expect(agentsText(agent({ background: [task("agent", "로그 조사")] }))).toBe("서브에이전트 1개 작업 중 · 로그 조사");
  expect(agentsText(agent({ background: [task("agent", "a"), task("agent", "b"), task("shell")] }))).toBe("서브에이전트 2개 작업 중");
});

it("시작하기 전에 묻는 claude 는 대화가 없어 원본 터미널을 보인다", async () => {
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => undefined, removeItem: () => undefined });
  const { chatCapable } = await import("../src/chat/chat-state");
  expect(chatCapable(session(agent({ state: "needs_attention", session_id: null })))).toBe(false);
  expect(chatCapable(session(agent({ session_id: null }), { structured: true } as Partial<SessionInfo>))).toBe(true);
  expect(chatCapable(session(agent({})))).toBe(true);
});
