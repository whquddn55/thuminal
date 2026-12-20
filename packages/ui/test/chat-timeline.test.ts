import { describe, expect, it } from "vitest";

import { buildTimeline, rowsTokens } from "../src/chat/timeline";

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
