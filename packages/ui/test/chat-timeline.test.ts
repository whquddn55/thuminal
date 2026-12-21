import { describe, expect, it } from "vitest";

import { answersInput, buildTimeline, questionsOfInput, rowsTokens } from "../src/chat/timeline";

describe("대화 차례 토큰 합", () => {
  it("한 줄의 첫 조각에 붙은 output_tokens 를 차례마다 한 번 센다", () => {
    const t = buildTimeline([
      { type: "user", id: "u1", at: 1000, text: "해 줘", images: [] },
      { type: "thinking", id: "a1", at: 1100, text: "생각", output_tokens: 10 },
      { type: "tool_use", id: "t1", at: 1200, name: "Read", input: { file_path: "a.ts" } },
      { type: "tool_result", id: "t1", at: 1300, text: "ok" },
      { type: "assistant", id: "a2", at: 1400, text: "끝", output_tokens: 20 },
      { type: "notice", id: "d1", at: 1400, kind: "turn", text: "1000" },
    ]);
    expect(rowsTokens(t.rows)).toBe(30);
    const assistant = t.rows.find((r) => r.kind === "assistant");
    expect(assistant?.kind === "assistant" ? assistant.turnMs : null).toBe(1000);
  });
});

describe("구조화 세션의 묻는 도구 답", () => {
  it("고른 선택지와 직접 쓴 답을 claude updatedInput.answers 로 바꾼다", () => {
    const qs = questionsOfInput({
      questions: [
        { question: "어느 쪽?", header: "방향", multiSelect: false, options: [{ label: "왼쪽", description: "" }, { label: "오른쪽", description: "" }] },
        { question: "무엇을?", header: "도구", multiSelect: true, options: [{ label: "A", description: "" }, { label: "B", description: "" }] },
      ],
    });
    expect(qs?.length).toBe(2);
    expect(answersInput(qs!, [{ picks: [1], other: "" }, { picks: [0], other: "직접" }])).toEqual({ "어느 쪽?": "오른쪽", "무엇을?": "A, 직접" });
    expect(questionsOfInput({ nope: true })).toBeNull();
  });
});
