// 대화 피드가 화면에 다시 붙을 때 늘 한 번 읽는지 본다 (resume · 칸 전환 뒤 빈 화면 방지)

import type { HostApi } from "@thuminal/term-core";
import { beforeAll, expect, it, vi } from "vitest";

const storage = new Map<string, string>();
Object.assign(globalThis, {
  localStorage: {
    getItem: (k: string) => storage.get(k) ?? null,
    setItem: (k: string, v: string) => void storage.set(k, v),
    removeItem: (k: string) => void storage.delete(k),
  },
});

let C: typeof import("../src/chat/chat-state");
beforeAll(async () => {
  C = await import("../src/chat/chat-state");
});

it("화면에 다시 붙으면 앞서 읽은 피드도 바로 한 번 더 읽는다", async () => {
  const agentChat = vi.fn(async () => ({ transcript: "/t.jsonl", offset: 10, reset: true, more: false, items: [] }));
  const host = { agentChat } as unknown as HostApi;
  const feed = new C.ChatFeed(host, 1);
  const first = feed.subscribe(() => undefined);
  await new Promise((r) => setTimeout(r, 0));
  expect(agentChat).toHaveBeenCalledTimes(1);
  first();

  agentChat.mockClear();
  const second = feed.subscribe(() => undefined);
  await new Promise((r) => setTimeout(r, 0));
  expect(agentChat).toHaveBeenCalledTimes(1);
  second();
});

it("구조화 세션 패치는 조각을 실시간으로 바꿔 끼우고, 번호가 뛰면 스냅숏을 다시 읽는다", async () => {
  const first = {
    transcript: "structured:1:0",
    offset: 5,
    stamp: "5",
    reset: true,
    more: false,
    seq: 5,
    structured: true,
    pending: [],
    status: { model: "claude-sonnet-5-5", effort: "high" },
    items: [{ type: "assistant", id: "msg:m1:0", at: 10, text: "안", output_tokens: 2 }],
  };
  const agentChat = vi.fn(async () => first);
  const host = { agentChat } as unknown as HostApi;
  const feed = new C.ChatFeed(host, 7);
  const off = feed.subscribe(() => undefined);
  await new Promise((r) => setTimeout(r, 0));
  expect(feed.get().structured).toBe(true);
  expect(feed.get().status.model).toBe("claude-sonnet-5-5");

  // 같은 조각을 늘리고 새 도구 호출 · 묻는 요청을 더한다
  feed.patch(6, [
    { op: "upsert", item: { type: "assistant", id: "msg:m1:0", at: 10, text: "안녕", output_tokens: 3 } },
    { op: "upsert", item: { type: "tool_use", id: "t1", at: 20, name: "Bash", input: { command: "ls" } } },
    { op: "status", status: { context_tokens: 100 } },
    { op: "pending", requests: [{ id: "r1", kind: "can_use_tool", tool_name: "AskUserQuestion", input: {}, requires_user_interaction: true }] },
  ]);
  expect(feed.get().items.map((i) => i.id)).toEqual(["msg:m1:0", "t1"]);
  expect(feed.get().items[0].type === "assistant" ? feed.get().items[0].text : "").toBe("안녕");
  expect(feed.get().status.context_tokens).toBe(100);
  expect(feed.get().pendingRequests[0]?.tool_name).toBe("AskUserQuestion");
  expect(agentChat).toHaveBeenCalledTimes(1);

  // 번호가 뛰면(패치를 놓쳤다) 처음부터 다시 읽는다
  feed.patch(9, [{ op: "upsert", item: { type: "assistant", id: "x", at: 0, text: "놓침", output_tokens: 1 } }]);
  await new Promise((r) => setTimeout(r, 0));
  expect(agentChat).toHaveBeenCalledTimes(2);
  expect(agentChat.mock.calls[1][1]).toBeNull();
  off();
});

it("구조화 세션의 reset 패치는 조각을 비우고 스냅숏을 다시 읽는다", async () => {
  let call = 0;
  const agentChat = vi.fn(async () => {
    call++;
    return call === 1
      ? {
          transcript: "structured:2:0",
          offset: 1,
          stamp: "1",
          reset: true,
          more: false,
          seq: 1,
          structured: true,
          pending: [],
          status: {},
          items: [{ type: "user", id: "u1", at: 1, text: "옛 글" }],
        }
      : {
          transcript: "structured:2:1",
          offset: 2,
          stamp: "2",
          reset: true,
          more: false,
          seq: 2,
          structured: true,
          pending: [],
          status: {},
          items: [],
        };
  });
  const host = { agentChat } as unknown as HostApi;
  const feed = new C.ChatFeed(host, 2);
  const off = feed.subscribe(() => undefined);
  await new Promise((r) => setTimeout(r, 0));
  expect(feed.get().items).toHaveLength(1);
  feed.patch(2, [{ op: "reset" }]);
  await new Promise((r) => setTimeout(r, 0));
  expect(feed.get().items).toHaveLength(0);
  expect(agentChat).toHaveBeenCalledTimes(2);
  off();
});
