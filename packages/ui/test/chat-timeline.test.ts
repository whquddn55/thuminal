import { describe, expect, it } from "vitest";

import { answersInput, buildTimeline, permissionDetail, questionsOfInput, rowsTokens, turnParts } from "../src/chat/timeline";

describe("허용할지 묻는 카드", () => {
  it("설명이 아니라 실제 명령을 줄을 자르지 않고 보인다", () => {
    expect(permissionDetail({ description: "다시 빌드", command: "npm run build &&\nrm -rf ~/work" })).toBe("npm run build &&\nrm -rf ~/work");
  });
  it("파일은 경로와 바뀌는 글을, 모르는 도구는 입력 그대로 보인다", () => {
    expect(permissionDetail({ file_path: "/a.ts", old_string: "x", new_string: "y\nz" })).toBe("/a.ts\n- x\n+ y\n+ z");
    expect(permissionDetail({ file_path: "/a.ts", content: "글" })).toBe("/a.ts\n글");
    expect(permissionDetail({ url: "https://a.b" })).toBe("https://a.b");
    expect(permissionDetail({ to: "x", force: true })).toBe('{\n  "to": "x",\n  "force": true\n}');
    expect(permissionDetail({})).toBe("");
  });
});

describe("거절한 도구", () => {
  const result = (text: string) => {
    const t = buildTimeline([
      { type: "tool_use", id: "t1", at: 1, name: "Bash", input: { command: "ls" } },
      { type: "tool_result", id: "t1", at: 2, text, is_error: true },
    ]);
    const row = t.rows[0];
    return row.kind === "tools" ? { denied: row.tools[0].denied, isError: row.tools[0].result?.isError } : null;
  };
  it("사용자가 거절한 것은 실패로 보이지 않는다", () => {
    expect(result("The user doesn't want to proceed with this tool use. The tool use was rejected")).toEqual({ denied: true, isError: false });
    expect(result("사용자가 거절했어요")).toEqual({ denied: true, isError: false });
    expect(result("Exit code 1\nThe user doesn't want to proceed with this")).toEqual({ denied: false, isError: true });
  });
});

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

describe("한 차례의 차례", () => {
  it("생각·도구 묶음과 답을 받은 차례대로 나눈다", () => {
    const t = buildTimeline([
      { type: "thinking", id: "k1", at: 1, text: "생각1" },
      { type: "tool_use", id: "t1", at: 2, name: "Read", input: { file_path: "a.ts" } },
      { type: "assistant", id: "m1", at: 3, text: "말1" },
      { type: "tool_use", id: "t2", at: 4, name: "Bash", input: { command: "ls" } },
      { type: "tool_result", id: "t2", at: 5, text: "ok" },
      { type: "assistant", id: "m2", at: 6, text: "말2" },
      { type: "thinking", id: "k2", at: 7, text: "생각2" },
      { type: "assistant", id: "m3", at: 8, text: "말3" },
    ]);
    const parts = turnParts(t.rows);
    expect(parts.map((p) => (p.kind === "activity" ? p.rows.map((r) => r.id) : p.row.id))).toEqual([["k1", "t1"], "m1", ["t2"], "m2", ["k2"], "m3"]);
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
