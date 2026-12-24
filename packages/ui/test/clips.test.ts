// 클립보드 기록 줄에 보이는 글과, 여러 쪽을 이어 읽는 규칙.

import type { Clip, ClipboardApi } from "@thuminal/term-core";
import { describe, expect, it } from "vitest";

import { bytes, clipNote, clipPercent, clipTitle, clipWhen, hasPicture, readClips } from "../src/clipboard/clips";

const clip = (c: Partial<Clip>): Clip => ({ id: 1, kind: "text", text: "", truncated: false, size: 0, files: 0, device: "d", device_name: "작업실", mine: false, at: 0, pinned: false, state: "here", received: 0, ...c });

describe("기록 한 줄", () => {
  it("글은 비지 않은 첫 줄을 보인다", () => {
    expect(clipTitle(clip({ text: "\n   \n  첫 줄\n둘째" }))).toBe("첫 줄");
    expect(clipTitle(clip({ text: " \n" }))).toBe("빈 줄");
  });
  it("파일은 이름과 수를 보인다", () => {
    expect(clipTitle(clip({ kind: "files", text: "a.mp4" }))).toBe("a.mp4");
    expect(clipTitle(clip({ kind: "files", text: "a.mp4\n사진\nb.txt" }))).toBe("a.mp4 외 2개");
    expect(clipNote(clip({ kind: "files", files: 12, size: 3 * 1024 ** 3 }))).toBe("파일 12개 · 3GB");
  });
  it("짧은 글에는 크기를 붙이지 않는다", () => {
    expect(clipNote(clip({ size: 40 }))).toBe("");
    expect(clipNote(clip({ size: 600_000 }))).toBe("586KB");
    expect([bytes(900), bytes(1.25 * 1024 ** 2), bytes(200 * 1024 ** 2)]).toEqual(["900B", "1.3MB", "200MB"]);
  });
  it("복사한 때는 가까울수록 자세하다", () => {
    const now = new Date(2026, 11, 24, 15, 0).getTime();
    expect(clipWhen(now + 500, now)).toBe("방금");
    expect(clipWhen(now - 5 * 60_000, now)).toBe("5분 전");
    expect(clipWhen(new Date(2026, 11, 24, 9, 5).getTime(), now)).toBe("오전 9:05");
    expect(clipWhen(new Date(2026, 11, 23, 23, 59).getTime(), now)).toBe("어제 오후 11:59");
    expect(clipWhen(new Date(2026, 11, 3).getTime(), now)).toBe("12월 3일");
  });
  it("받은 비율은 이벤트가 앞서면 그것을 쓴다", () => {
    const c = clip({ kind: "files", state: "receiving", size: 200, received: 20 });
    expect(clipPercent(c, {})).toBe(10);
    expect(clipPercent(c, { 1: 100 })).toBe(50);
    expect(clipPercent({ ...c, state: "remote" }, { 1: 100 })).toBeNull();
  });
  it("미리 보기는 받은 그림에만 있다", () => {
    expect(hasPicture(clip({ kind: "image" }))).toBe(true);
    expect(hasPicture(clip({ kind: "image", state: "receiving" }))).toBe(false);
    expect(hasPicture(clip({ kind: "files", files: 1, text: "사진.JPG" }))).toBe(true);
    expect(hasPicture(clip({ kind: "files", files: 2, text: "a.png\nb.png" }))).toBe(false);
  });
});

it("데몬이 한 번에 주는 것보다 많으면 이어 읽는다", async () => {
  const all = Array.from({ length: 450 }, (_, i) => clip({ id: i }));
  const asked: [number, number][] = [];
  const api = {
    list: async (_q: string, _p: boolean, skip: number, limit: number) => {
      asked.push([skip, limit]);
      return { clips: all.slice(skip, skip + limit), more: skip + limit < all.length };
    },
  } as unknown as ClipboardApi;
  const r = await readClips(api, "", false, 420);
  expect(r.clips.length).toBe(420);
  expect(r.more).toBe(true);
  expect(asked).toEqual([[0, 200], [200, 200], [400, 20]]);
  expect((await readClips(api, "", false, 1000)).more).toBe(false);
});
