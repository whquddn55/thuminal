import type { SessionInfo } from "@thuminal/term-core";
import { describe, expect, it } from "vitest";

import { agentLabel, agentTopic } from "../src/agent-title";

const session = (title: string, prompt: string | null = null) => ({ title, agent: prompt === null ? null : { prompt } }) as unknown as SessionInfo;

describe("agentLabel", () => {
  it("터미널 제목의 주제를 먼저 쓴다", () => {
    expect(agentLabel(session("✳ 43-UI 검토 개선", "[Image #1]"))).toBe("43-UI 검토 개선");
  });

  it("그림만 보낸 프롬프트는 이름으로 쓰지 않는다", () => {
    expect(agentLabel(session("✳ Claude Code", "[Image #1]"))).toBeNull();
    expect(agentLabel(session("✳ Claude Code", "[Image #1] [Image #2]"))).toBeNull();
  });

  it("그림과 글이 함께 있으면 글만 남긴다", () => {
    expect(agentLabel(session("✳ Claude Code", "[Image #1] 이 화면 봐줘"))).toBe("이 화면 봐줘");
  });

  it("백그라운드 작업 알림은 이름으로 쓰지 않는다", () => {
    expect(agentLabel(session("✳ Claude Code", "<task-notification>…"))).toBeNull();
  });

  it("기본 제목은 주제가 아니다", () => {
    expect(agentTopic("✳ Claude Code")).toBeNull();
  });
});
