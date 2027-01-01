import type { Transfer } from "@thuminal/term-core";
import { expect, test } from "vitest";

import { entriesOf, WebTransferWire } from "../../../apps/web/src/transfer-wire";
import { joinPath, pace, timeLeft, transferNote, transferNotice, transferPercent, transferTitle } from "../src/transfer/transfers";

const base: Transfer = { id: "a", outgoing: false, peer: "n1", peer_name: "mac1", names: ["사진.png"], tops: 1, files: 1, size: 1000, done: 0, state: "moving", folder: "/home/me/Downloads", at: 1, ended_at: 0 };

test("목록 글", () => {
  expect(transferTitle({ ...base, names: ["a", "b"], tops: 30 })).toBe("a 외 29개");
  expect(transferPercent({ ...base, done: 999 })).toBe(99);
  expect(transferPercent({ ...base, size: 0 })).toBe(0);
  expect(transferNote({ ...base, done: 500 }, null, 100)).toBe("mac1에서 · 500B / 1000B · 100B/초 · 5초 남음");
  expect(transferNote({ ...base, outgoing: true, state: "done" }, null)).toBe("mac1에게 · 1000B · 보냄");
  // 폰에서 보면 컴퓨터가 보낸 것이 받은 것이다
  expect(transferNote({ ...base, outgoing: true, peer: "폰", state: "done" }, "폰")).toBe("컴퓨터에서 · 1000B · 받음");
  expect(transferNote({ ...base, peer: "폰", state: "done" }, "폰")).toBe("컴퓨터로 · 1000B · 보냄");
  expect(timeLeft(3700)).toBe("1시간 2분 남음");
});

test("속도는 1초마다 재고 다시 시작하면 새로 잰다", () => {
  const a = pace(undefined, 0, 0);
  expect(pace(a, 500, 500)).toBe(a);
  const b = pace(a, 2000, 1000);
  expect(b.speed).toBe(2000);
  expect(pace(b, 100, 2000).speed).toBeNull();
});

test("끝난 것만 한 번 알린다", () => {
  const done: Transfer = { ...base, state: "done" };
  expect(transferNotice(base, { ...base, done: 5 }, null)).toBeNull();
  expect(transferNotice(done, done, null)).toBeNull();
  expect(transferNotice(base, done, null)).toEqual({ kind: "notice", text: "mac1에서 받았어요: 사진.png", reveal: "/home/me/Downloads/사진.png" });
  expect(transferNotice(base, done, { me: "폰" })).toBeNull();
  expect(transferNotice({ ...base, peer: "폰" }, { ...done, peer: "폰" }, { me: "폰" })?.text).toBe("컴퓨터로 보냈어요: 사진.png");
  expect(transferNotice(base, { ...base, state: "canceled" }, null)).toBeNull();
  expect(transferNotice(base, { ...base, state: "canceled", error: "보낸 쪽에서 취소했어요" }, null)?.text).toContain("취소했어요");
  expect(joinPath("C:\\Users\\me", "a")).toBe("C:\\Users\\me\\a");
  expect(joinPath("/", "a")).toBe("/a");
});

test("폴더가 안의 것보다 먼저 오고 같은 이름은 가른다", () => {
  const f = (name: string) => new File(["x"], name, { lastModified: 7 });
  const got = entriesOf([
    { file: f("b.txt"), path: ["d", "e", "b.txt"] },
    { file: f("c.txt"), path: ["d", "c.txt"] },
    { file: f("a.txt"), path: ["a.txt"] },
    { file: f("a.txt"), path: ["a.txt"] },
  ]);
  expect(got.map((e) => [e.path.join("/"), e.size])).toEqual([["d", undefined], ["d/e", undefined], ["d/e/b.txt", 1], ["d/c.txt", 1], ["a.txt", 1], ["a (1).txt", 1]]);
});

test("끊기면 데몬이 받은 데서 이어 올린다", async () => {
  const body = new Uint8Array(5000).map((_, i) => i % 251);
  let got = new Uint8Array(0);
  let cuts = 0;
  const calls: string[] = [];
  const status = () => Response.json({ state: got.length === body.length ? "done" : "waiting", done: got.length });
  const wire = new WebTransferWire(
    async (path, init) => {
      calls.push(`${init?.method ?? "GET"} ${path.replace(/[0-9a-f]{24}/, "ID")}`);
      if (init?.method !== "PUT") return status();
      const piece = new Uint8Array(await (init.body as Blob).arrayBuffer());
      const at = Number(path.split("at=")[1]);
      if (at !== got.length) return new Response(await status().text(), { status: 409 });
      // 첫 조각은 반만 가고 끊긴다
      const cut = cuts++ === 0;
      const part = cut ? piece.slice(0, 1234) : piece;
      got = new Uint8Array([...got, ...part]);
      if (cut) throw new TypeError("network");
      return status();
    },
    (p) => p,
    async () => undefined,
    4000,
  );
  await wire.upload([{ file: new File([body], "a.bin"), path: ["a.bin"] }], null);
  expect(got.length).toBe(body.length);
  expect(got.every((b, i) => b === body[i])).toBe(true);
  expect(calls).toEqual(["POST /api/transfer", "PUT /api/transfer/ID/data?at=0", "GET /api/transfer/ID", "PUT /api/transfer/ID/data?at=1234"]);
});

test("데몬이 거절한 까닭을 그대로 보인다", async () => {
  const wire = new WebTransferWire(async () => new Response("받는 컴퓨터에 공간이 모자라요", { status: 400 }), (p) => p);
  await expect(wire.upload([{ file: new File(["a"], "a"), path: ["a"] }], null)).rejects.toThrow("공간이 모자라요");
});
