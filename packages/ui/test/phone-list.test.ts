import type { RepoInfo, SessionInfo, WorktreeInfo } from "@thuminal/term-core";
import { describe, expect, it } from "vitest";

import { agentGroup, agentNote, agentTask, agoText, askText, dayTitle, freeBranch, lastWorked, matchesPlace, projectWork, workName } from "../src/phone-list";

const session = (title: string, agent: Record<string, unknown>) => ({ title, agent: { prompt: null, last_assistant_message: null, tool_name: null, ...agent } }) as unknown as SessionInfo;

describe("폰 에이전트 목록", () => {
  it("오류로 끝난 것도 응답 대기에 두고, 읽은 답은 따로 묶지 않는다", () => {
    expect((["attention", "error", "working", "agents", "background", "done", "interrupted", "ready"] as const).map((s) => agentGroup(s, true))).toEqual(["wait", "wait", "work", "work", "new", "new", null, null]);
    expect(agentGroup("done", false)).toBeNull();
    expect(agentGroup("background", false)).toBeNull();
  });

  it("무엇을 기다리는지 글로 보인다", () => {
    expect(askText("Bash")).toBe("Bash 실행 허락을 기다려요");
    expect(askText("AskUserQuestion")).toBe("질문에 답을 기다려요");
    expect(askText("ExitPlanMode")).toBe("계획을 확인해 달라고 해요");
    expect(askText(null)).toBe("입력을 기다려요");
  });

  it("제목은 하던 일이고, 셸 이름은 하던 일이 아니다", () => {
    expect(agentTask(session("✳ 정산 배치 고치기", { prompt: "두 번 도는 이유 찾아봐" }))).toBe("정산 배치 고치기");
    expect(agentTask(session("zsh", { prompt: "두 번 도는 이유 찾아봐" }))).toBe("두 번 도는 이유 찾아봐");
    expect(agentTask(session("claude", {}))).toBe("");
  });

  it("제목과 같은 글은 밑줄에 다시 쓰지 않는다", () => {
    expect(agentNote(session("zsh", { prompt: "이유 찾아봐" }), "working")).toBe("");
    expect(agentNote(session("zsh", { prompt: "이유 찾아봐", last_assistant_message: "**찾았어요.** `cron` 이 둘이에요" }), "done")).toBe("찾았어요. cron 이 둘이에요");
    // 개발 서버를 켜 둔 채 끝난 답은 답을 보이고, 서브에이전트를 기다리는 동안은 무엇을 기다리는지 보인다
    const bg = (kind: string) => session("zsh", { prompt: "켜 줘", last_assistant_message: "켰어요", background: [{ id: "1", kind, label: "조사" }] });
    expect(agentNote(bg("shell"), "background")).toBe("켰어요");
    expect(agentNote(bg("agent"), "agents")).toBe("서브에이전트 1개 작업 중 · 조사");
  });

  it("지난 때는 달력 날짜로 센다", () => {
    const at = (d: number, h: number, m = 0) => new Date(2026, 11, d, h, m).getTime();
    const now = at(24, 10);
    expect([0, now - 5_000, at(24, 9, 48), at(24, 8), at(23, 20), at(23, 1), at(20, 10), at(3, 10), new Date(2025, 10, 3).getTime()].map((t) => agoText(t, now))).toEqual(["", "방금", "12분 전", "2시간 전", "어제", "어제", "4일 전", "12월 3일", "2025년 11월 3일"]);
    // 자정을 갓 넘겼으면 몇 분 전이 더 알기 쉽다
    expect(agoText(at(23, 23, 50), at(24, 0, 20))).toBe("30분 전");
    expect([at(24, 1), at(23, 23), at(18, 0), at(17, 23), 0].map((t) => dayTitle(t, now))).toEqual(["오늘", "어제", "지난 7일", "그 전", "기록 없음"]);
  });
});

describe("폰 프로젝트 목록", () => {
  const now = new Date(2026, 11, 24, 12).getTime();
  const hour = 3_600_000;
  const repo = (id: string) => ({ id, name: id }) as RepoInfo;
  const wt = (repo: string, name: string, o: Partial<WorktreeInfo> = {}) => ({ repo, path: `/${repo}/${name}`, branch: name, name: null, is_main: name === "main", pinned: false, ...o }) as WorktreeInfo;
  const work = (prompt: string, at: number, state = "idle") => session("claude", { prompt, state, updated_at: at, turn_ended_at: state === "idle" ? at : null });

  it("일한 차례로 세운다. 이어 붙이기만 한 대화는 일한 것이 아니다", () => {
    expect(lastWorked(session("claude", { updated_at: now }))).toBe(0);
    expect(lastWorked({ ...session("claude", { updated_at: now }), worked_at: 7 })).toBe(7);
    const at: Record<string, SessionInfo[]> = { "/a/main": [work("오래된 일", now - 30 * hour)], "/c/main": [session("claude", { updated_at: now })] };
    const list = projectWork([repo("a"), repo("b"), repo("c")], [wt("a", "main"), wt("b", "main", { changed_at: now - hour }), wt("c", "main")], (p) => at[p] ?? [], now);
    expect(list.map((p) => p.repo.id)).toEqual(["b", "a", "c"]);
    expect(list[1].places[0].lead).toBe(at["/a/main"][0]);
  });

  it("손대지 않은 워크트리는 접고, 하나뿐이면 접지 않는다", () => {
    const old = now - 20 * 24 * hour;
    const trees = [wt("a", "main", { changed_at: old }), wt("a", "fix", { changed_at: now - hour }), wt("a", "x", { changed_at: old }), wt("a", "핀", { changed_at: old, pinned: true })];
    const [a] = projectWork([repo("a")], trees, () => [], now);
    expect([a.places.map((p) => p.w.branch), a.quiet.map((p) => p.w.branch)]).toEqual([["fix", "핀"], ["main", "x"]]);
    expect(projectWork([repo("a")], trees.slice(0, 2), () => [], now)[0].quiet).toEqual([]);
  });

  it("기다리는 세션을 줄에 먼저 보인다", () => {
    const ask = work("묻는 일", now - 5 * hour, "needs_attention");
    const [a] = projectWork([repo("a")], [wt("a", "main")], () => [work("끝난 일", now), ask], now);
    expect([a.places[0].lead, a.at]).toEqual([ask, now]);
    expect(matchesPlace(a.repo, a.places[0], "A 묻는")).toBe(true);
    expect(matchesPlace(a.repo, a.places[0], "끝난")).toBe(false);
  });

  it("시킨 말에서 이름과 브랜치를 만든다", () => {
    expect(workName("로그인 화면 고쳐 줘. auth.ts 부터 봐\n자세히는…")).toBe("로그인 화면 고쳐 줘");
    expect(workName("관리자 표 정렬이 새로고침하면 풀리는 버그를 찾아서 고쳐 줘", 29)).toBe("관리자 표 정렬이 새로고침하면 풀리는 버그를 찾아서");
    expect([freeBranch("a", ["b"]), freeBranch("a", ["a", "a-2"])]).toEqual(["a", "a-3"]);
  });
});
