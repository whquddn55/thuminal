import { describe, expect, it } from "vitest";

import { parseDiff } from "../src/viewers";

describe("parseDiff", () => {
  it("덩어리 안의 `-- ` · `++ ` 줄을 머리로 보지 않는다", () => {
    const diff = ["diff --git a/q.sql b/q.sql", "--- a/q.sql", "+++ b/q.sql", "@@ -1,3 +1,3 @@", " select 1;", "--- 옛 주석", "+++ 새 줄", " select 2;", ""].join("\n");
    expect(parseDiff(diff).filter((l) => l.kind !== "meta")).toEqual([
      { kind: "hunk", text: "@@ -1,3 +1,3 @@" },
      { kind: "ctx", text: "select 1;", old: 1, new: 1 },
      { kind: "del", text: "-- 옛 주석", old: 2 },
      { kind: "add", text: "++ 새 줄", new: 2 },
      { kind: "ctx", text: "select 2;", old: 3, new: 3 },
    ]);
  });

  it("다음 덩어리와 파일 머리를 다시 알아본다", () => {
    const diff = ["@@ -1 +1 @@", "-a", "\\ No newline at end of file", "+b", "\\ No newline at end of file", "@@ -9,0 +10 @@", "+c", "diff --git a/x b/x", "--- a/x"].join("\n");
    expect(parseDiff(diff).map((l) => l.kind)).toEqual(["hunk", "del", "meta", "add", "meta", "hunk", "add", "meta", "meta"]);
  });
});
