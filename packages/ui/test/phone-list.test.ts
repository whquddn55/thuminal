import type { SessionInfo } from "@thuminal/term-core";
import { describe, expect, it } from "vitest";

import { agentGroup, agentNote, agentTask, agoText, askText } from "../src/phone-list";

const session = (title: string, agent: Record<string, unknown>) => ({ title, agent: { prompt: null, last_assistant_message: null, tool_name: null, ...agent } }) as unknown as SessionInfo;

describe("폰 에이전트 목록", () => {
  it("오류로 끝난 것도 응답 대기에 둔다", () => {
    expect(["attention", "error", "working", "background", "done", "interrupted", "ready"].map((s) => agentGroup(s as never))).toEqual(["wait", "wait", "work", "work", "done", "rest", "rest"]);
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
  });

  it("지난 때", () => {
    const now = 1_000_000_000;
    expect([0, now - 5_000, now - 720_000, now - 7_200_000, now - 200_000_000].map((t) => agoText(t, now))).toEqual(["", "방금", "12분 전", "2시간 전", "2일 전"]);
  });
});
