// 상태 줄에서 고른 값: 누르면 바로 보이고, 겹쳐 눌러도 차례로 적용하고, claude 가 알린 값으로 끝나는지 본다

import type { SessionInfo } from "@thuminal/term-core";
import { expect, it } from "vitest";

import { resumeLine } from "../src/agents";
import { PickQueue } from "../src/chat/picks";
import { currentModelChoice } from "../src/chat/slash";
import { usesTouchKeyboard } from "../src/platform";

const later = () => {
  let done!: (why: string | null) => void;
  const p = new Promise<string | null>((r) => (done = r));
  return { run: () => p, done };
};

it("누르자마자 고른 값을 보이고, claude 가 새 값을 알리면 표시를 걷는다", async () => {
  const q = new PickQueue();
  q.observe("model", "Opus 5.6");
  const a = later();
  const r = q.pick("model", "Sonnet 5.6", a.run);
  expect(q.get().model).toEqual({ label: "Sonnet 5.6", busy: true });
  a.done(null);
  expect(await r).toBe(null);
  // 적용됐지만 아직 알려 오지 않았다: 옛 값으로 되돌아가 보이지 않는다
  expect(q.get().model).toEqual({ label: "Sonnet 5.6", busy: false });
  q.observe("model", "Opus 5.6");
  expect(q.get().model?.label).toBe("Sonnet 5.6");
  q.observe("model", "Sonnet 5.6");
  expect(q.get().model).toBeUndefined();
});

it("적용하는 사이 새 값이 먼저 왔거나 이미 그 값이면 바로 걷는다", async () => {
  const q = new PickQueue();
  q.observe("effort", "low");
  await q.pick("effort", "high", async () => (q.observe("effort", "high"), null));
  expect(q.get().effort).toBeUndefined();
  await q.pick("effort", "high", async () => null);
  expect(q.get().effort).toBeUndefined();
});

it("안 되면 앞 값으로 돌아가고 까닭을 돌려준다", async () => {
  const q = new PickQueue();
  q.observe("effort", "low");
  expect(await q.pick("effort", "max", async () => "쓸 수 없어요")).toBe("쓸 수 없어요");
  expect(q.get().effort).toBeUndefined();
  expect(await q.pick("effort", "max", () => Promise.reject(new Error("끊겼어요")))).toBe("끊겼어요");
});

it("겹쳐 고르면 차례로 하고, 기다리던 같은 종류는 마지막 것만 한다", async () => {
  const q = new PickQueue();
  const log: string[] = [];
  const first = later();
  const one = q.pick("model", "A", () => (log.push("A"), first.run()));
  await Promise.resolve();
  const all = [
    one,
    q.pick("effort", "low", async () => (log.push("low"), null)),
    q.pick("model", "B", async () => (log.push("B"), null)),
    q.pick("model", "C", async () => (log.push("C"), null)),
  ];
  expect(log).toEqual(["A"]);
  expect(q.get().model).toEqual({ label: "C", busy: true });
  first.done("실패");
  await Promise.all(all);
  expect(log).toEqual(["A", "low", "C"]);
  expect(q.get().model).toEqual({ label: "C", busy: false });
});

it("지금 모델의 줄을 찾는다: 기본값과 같은 모델이면 이름이 있는 줄", () => {
  const list = [
    { value: "default", desc: "Opus 5.6" },
    { value: "opus", desc: "Opus 5.6" },
    { value: "haiku", desc: "Haiku 5.5" },
  ];
  expect(currentModelChoice(list, "Opus 5.6")).toBe("opus");
  expect(currentModelChoice(list, "Haiku 5.5")).toBe("haiku");
  expect(currentModelChoice(list, "Fable 5.2")).toBe(null);
  expect(currentModelChoice(list, null)).toBe(null);
  expect(currentModelChoice([{ value: "default", desc: "계정 기본 모델" }, { value: "haiku", desc: "" }], "Haiku 5.5")).toBe("haiku");
});

it("화면 키보드로 쓰는 기기인지: 폰 · 태블릿은 마우스나 펜이 있어도, 넓은 화면이어도 그렇다", () => {
  const fold = "Mozilla/5.0 (Linux; Android 16; SM-F966N) AppleWebKit/537.36 Chrome/146.0 Safari/537.36";
  expect(usesTouchKeyboard(fold, 5, false)).toBe(true);
  expect(usesTouchKeyboard("Mozilla/5.0 (iPhone; CPU iPhone OS 20_0 like Mac OS X)", 5, true)).toBe(true);
  // iPadOS 는 Mac 이라고 알린다
  expect(usesTouchKeyboard("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", 5, true)).toBe(true);
  expect(usesTouchKeyboard("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", 0, false)).toBe(false);
  expect(usesTouchKeyboard("Mozilla/5.0 (Windows NT 10.0; Win64; x64)", 10, false)).toBe(false);
});

it("끝난 구조화 세션은 고른 모델 · 강도를 이어 대화를 잇는다. 데몬이 번호를 주지 않으면 잇지 않는다", () => {
  const s = { state: { state: "exited", code: 0 }, resume_id: "a-1", command: ["claude", "--model", "claude-haiku-5-5", "--effort", "high"], agent: null } as unknown as SessionInfo;
  expect(resumeLine(s)).toBe("claude --resume a-1 --model 'claude-haiku-5-5' --effort 'high'");
  expect(resumeLine({ ...s, resume_id: null })).toBe(null);
  expect(resumeLine({ ...s, state: { state: "running" } } as SessionInfo)).toBe(null);
});
