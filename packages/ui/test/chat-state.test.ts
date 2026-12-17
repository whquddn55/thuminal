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
