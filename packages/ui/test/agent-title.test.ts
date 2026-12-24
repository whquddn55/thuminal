import type { SessionInfo } from "@thuminal/term-core";
import { describe, expect, it } from "vitest";

import { agentLabel, agentTopic, insideWorktree, plainLine, sameName } from "../src/agent-title";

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

  it("데몬을 다시 시작해 이어 붙인 대화는 전에 시킨 말로 부른다", () => {
    expect(agentLabel({ title: "✳ Claude Code", agent: { prompt: null }, last_prompt: "로그인 고쳐 줘" } as unknown as SessionInfo)).toBe("로그인 고쳐 줘");
    // claude 를 끝낸 셸은 에이전트가 아니다
    expect(agentLabel({ title: "zsh", agent: null, last_prompt: "로그인 고쳐 줘" } as unknown as SessionInfo)).toBeNull();
  });

  it("백그라운드 작업 알림은 이름으로 쓰지 않는다", () => {
    expect(agentLabel(session("✳ Claude Code", "<task-notification>…"))).toBeNull();
  });

  it("기본 제목은 주제가 아니다", () => {
    expect(agentTopic("✳ Claude Code")).toBeNull();
  });
});

describe("목록 한 줄", () => {
  it("답에서 마크다운 기호를 떼고 줄을 잇는다", () => {
    expect(plainLine("## 결과\n\n- **토큰 갱신**이 `auth.ts` 에서\n- [문서](https://a.b) 참고")).toBe("결과 토큰 갱신이 auth.ts 에서 문서 참고");
    expect(plainLine("a * b 는 snake_case 그대로")).toBe("a * b 는 snake_case 그대로");
    expect(plainLine("")).toBe("");
  });
  it("세션 폴더는 워크트리 안이면 그 안의 자리만 보인다", () => {
    expect(insideWorktree("/w/app", "/w/app")).toBe("");
    expect(insideWorktree("/w/app/src/ui", "/w/app")).toBe("src/ui");
    expect(insideWorktree("/w/app-2", "/w/app")).toBe("/w/app-2");
    expect(insideWorktree("C:\\w\\app\\src", "C:\\w\\app")).toBe("src");
    expect(insideWorktree(null, "/w/app")).toBe("");
  });
  it("워크트리 이름과 브랜치가 사실상 같으면 한 번만 보인다", () => {
    expect(sameName("feat/장바구니 비우기", "feat/장바구니-비우기")).toBe(true);
    expect(sameName("main", "main")).toBe(true);
    expect(sameName("푸시 알림 묶어 보내기", "push-batch")).toBe(false);
    expect(sameName("main", null)).toBe(false);
  });
});
