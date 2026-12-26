import type { AgentInfo, BackgroundTask, SessionInfo } from "@thuminal/term-core";
import { describe, expect, it } from "vitest";

import { noticeFor, TEAM_DONE_COALESCE_MS, teammatePending } from "../src/notifications";

const agent = (state: AgentInfo["state"], turn_ended_at: number | null, background_tasks = 0, interrupted = false): AgentInfo => ({
  kind: "claude",
  session_id: null,
  transcript: null,
  state,
  updated_at: 0,
  prompt: null,
  last_assistant_message: "다 했어요",
  tool_name: null,
  model: null,
  turn_ended_at,
  background_tasks,
  interrupted,
});

const task = (kind: BackgroundTask["kind"], label?: string): BackgroundTask => ({ id: `${kind}-${label}`, kind, label });
const withTasks = (a: AgentInfo, ...background: BackgroundTask[]): AgentInfo => ({ ...a, background, background_tasks: background.length });

const session = (fields: Partial<SessionInfo> = {}): SessionInfo => ({
  id: 1,
  title: "t",
  cwd: "/",
  command: [],
  cols: 80,
  rows: 24,
  pid: null,
  state: { state: "running" },
  created_at: 0,
  last_output_at: 0,
  attached: 0,
  labels: {},
  agent: null,
  restored_from: null,
  bell_at: 0,
  ...fields,
});

const leaderWorking = session({ agent: agent("working", null) });
const leaderDone = session({ agent: agent("idle", 5) });
const now = 1_000_000;

const mate = (a: AgentInfo | null, created_at: number, state: SessionInfo["state"] = { state: "running" }) =>
  session({ id: 2, labels: { "team.leader": "1" }, agent: a, created_at, state });

const notice = (teammates: SessionInfo[], lastDoneAt?: number) => noticeFor(leaderWorking, leaderDone, { teammates, lastDoneAt, now });

describe("noticeFor - 에이전트 팀 리더", () => {
  it("팀원이 없으면 지금처럼 완료를 알린다", () => {
    expect(notice([])?.kind).toBe("done");
  });

  it("팀원이 아직 일하는 중이면 리더의 중간 턴은 알리지 않는다", () => {
    expect(notice([mate(agent("working", null), now - 10_000)])).toBeNull();
    expect(notice([mate(agent("needs_attention", null), now - 10_000)])).toBeNull();
  });

  it("끝난 팀원만 있으면 알린다", () => {
    expect(notice([mate(agent("idle", 4), now - 10_000)])?.kind).toBe("done");
    expect(notice([mate(agent("failed", 6), now - 10_000)])?.kind).toBe("done");
  });

  it("백그라운드 서브에이전트를 기다리는 팀원은 대기다. 개발 서버만 켜 둔 팀원은 끝난 것이다", () => {
    expect(notice([mate(withTasks(agent("idle", 4), task("agent")), now - 10_000)])).toBeNull();
    expect(notice([mate(withTasks(agent("idle", 4), task("shell")), now - 10_000)])?.kind).toBe("done");
    // 종류를 모르는 옛 데몬
    expect(notice([mate(agent("idle", 4, 2), now - 10_000)])?.kind).toBe("done");
  });

  it("막 떠서 아직 턴을 끝내지 않은 팀원은 대기, 오래된 팀원이면 아니다", () => {
    expect(notice([mate(agent("idle", null), now - 5_000)])).toBeNull();
    expect(notice([mate(agent("idle", null), now - 300_000)])?.kind).toBe("done");
    // 에이전트가 아직 보고하지 않은 새 팀원도 같은 시간 동안 대기로 본다
    expect(notice([mate(null, now - 5_000)])).toBeNull();
    expect(notice([mate(null, now - 300_000)])?.kind).toBe("done");
  });

  it("끝난 세션은 대기가 아니다", () => {
    expect(notice([mate(agent("working", null), now - 10_000, { state: "exited", code: 0 })])?.kind).toBe("done");
  });

  it("같은 완료를 10초 안에 두 번 알리지 않는다", () => {
    const idle = mate(agent("idle", 4), now - 10_000);
    expect(notice([idle], now - 3_000)).toBeNull();
    expect(notice([idle], now - TEAM_DONE_COALESCE_MS - 1)?.kind).toBe("done");
  });

  it("리더가 묻는 것은 팀원이 일하는 중이어도 알린다", () => {
    const ask = session({ agent: agent("needs_attention", null) });
    const n = noticeFor(leaderWorking, ask, { teammates: [mate(agent("working", null), now - 10_000)], now });
    expect(n?.kind).toBe("attention");
  });
});

describe("noticeFor - 백그라운드", () => {
  const done = (...background: BackgroundTask[]) => session({ agent: withTasks(agent("idle", 5), ...background) });

  it("서브에이전트가 남았으면 알리지 않고, 다 끝난 답에서 알린다", () => {
    expect(noticeFor(leaderWorking, done(task("agent", "조사")), { now })).toBeNull();
    expect(noticeFor(leaderWorking, done(task("agent"), task("shell")), { now })).toBeNull();
    expect(noticeFor(leaderWorking, done(), { now })?.subtitle).toBe("claude가 일을 마쳤어요");
  });

  it("명령만 돌고 있으면 답이 끝난 것으로 알리고, 도는 것이 있다고 덧붙인다", () => {
    expect(noticeFor(leaderWorking, done(task("shell", "pnpm dev")), { now })).toMatchObject({ kind: "done", subtitle: "claude가 일을 마쳤어요 · 백그라운드 명령 실행 중" });
  });

  it("쉬던 대화에 지난 턴이 되살아난 것은 알리지 않는다", () => {
    const fresh = session({ agent: agent("idle", null) });
    expect(noticeFor(fresh, done(), { now })).toBeNull();
    expect(noticeFor(fresh, session({ agent: agent("failed", 5) }), { now })).toBeNull();
    expect(noticeFor(session(), done(), { now })).toBeNull();
    expect(noticeFor(leaderWorking, session({ agent: agent("failed", 5) }), { now })?.subtitle).toBe("claude 턴이 오류로 끝났어요");
  });
});

describe("teammatePending", () => {
  it("사용자가 멈춘 팀원은 대기가 아니다 (백그라운드 서브에이전트가 없을 때)", () => {
    expect(teammatePending(mate(agent("idle", 4, 0, true), now - 10_000), now)).toBe(false);
  });

  it("사용자가 멈춰도 백그라운드 서브에이전트가 남아 있으면 대기다", () => {
    expect(teammatePending(mate(withTasks(agent("idle", 4, 0, true), task("agent")), now - 10_000), now)).toBe(true);
    expect(teammatePending(mate(withTasks(agent("idle", 4, 0, true), task("shell")), now - 10_000), now)).toBe(false);
  });
});
