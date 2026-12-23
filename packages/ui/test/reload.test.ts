import type { DaemonEvent, SessionInfo, WorkspaceLayout } from "@thuminal/term-core";
import { describe, expect, it } from "vitest";

import { replayEvents } from "../src/reload";

const session = (id: number, title = "") => ({ id, title, state: { state: "running" } }) as unknown as SessionInfo;
const layout = (workspace: string, tabs: number) => ({ workspace, tabs: Array.from({ length: tabs }, (_, id) => ({ id })) }) as unknown as WorkspaceLayout;

describe("다시 읽는 동안 온 이벤트", () => {
  it("옛 답이 그 뒤에 생긴 탭과 세션을 덮지 않는다", () => {
    const events = [
      { type: "session_created", session: session(2) },
      { type: "layout_changed", layout: layout("/w", 2) },
      { type: "session_updated", session: session(1, "새 제목") },
    ] as DaemonEvent[];
    const got = replayEvents([session(1, "옛 제목")], [layout("/w", 1)], events);
    expect(Object.keys(got.sessions)).toEqual(["1", "2"]);
    expect(got.sessions[1]!.title).toBe("새 제목");
    expect(got.layouts["/w"]!.tabs).toHaveLength(2);
  });

  it("끝나거나 지운 것도 입힌다", () => {
    const events = [
      { type: "session_exited", session: 1, code: 3 },
      { type: "session_removed", session: 2 },
      { type: "layout_removed", workspace: "/gone" },
    ] as DaemonEvent[];
    const got = replayEvents([session(1), session(2)], [layout("/gone", 1)], events);
    expect(got.sessions[1]!.state).toEqual({ state: "exited", code: 3 });
    expect(got.sessions[2]).toBeUndefined();
    expect(got.layouts).toEqual({});
  });
});
