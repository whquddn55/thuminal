// 상태 줄 드롭다운에서 고른 모델 · 생각 강도를 그 세션에만 적용한다.
//
// `/model 값` · `/effort 값` 은 claude 가 새 세션 기본값으로도 저장한다 (입력창에 친 슬래시 명령은 그대로 둔다).
// claude TUI 의 빠른 모델 고르기 창(⌥P, `chat:modelPicker`)은 `s` 로 고르면 그 세션에만 적용하고 설정 파일을 건드리지 않는다
// (claude 2.1.335 에서 확인. 창 밑 안내 "s to use this session only · Enter to save · Esc to cancel"):
//     Select model
//     ❯ 1.  Default (recommended)  Opus 5.5 · Best for everyday, complex tasks
//       2.  Opus 5.5 ✔             For complex work and everyday tasks
//       ▸   More models
//     ◐ Medium effort (default) ←/→ to adjust
// 창을 띄우고 화면을 읽어 ↑↓ 로 모델 줄, ←→ 로 강도를 맞춘 뒤 `s` 를 누른다. 화면 글은 claude 버전마다 바뀌므로 모양으로만 찾는다.

import type { SessionId } from "@thuminal/term-core";

interface PickerHost {
  readScreen(session: SessionId, colors: boolean): Promise<string>;
  sendText(session: SessionId, text: string): Promise<void>;
}

/** 고를 것. model 은 드롭다운 값(`sonnet`, `default` …)과 그 이름(`Sonnet 5.5`), effort 는 `low` … `max` */
export interface SessionPick {
  model?: { value: string; label?: string };
  effort?: string;
}

const EFFORTS = ["low", "medium", "high", "xhigh", "max"];
/** 창 밑 안내 줄 ("s to use this session only · Enter to save · Esc to cancel", More models 줄에서는 "Enter to expand · Esc to cancel") */
const FOOTER = /\bEsc to cancel\b/i;
const SESSION_ONLY = /\bs to use this session only\b/i;
const ROW = /^\s*(❯\s*)?(\d+)\.\s+(.+?)(?:\s{2,}.*)?$/;
const MORE = /^\s*(❯\s*)?([▸▾])\s+More models/i;
const EFFORT = /\b(low|medium|high|xhigh|max) effort\b/i;

interface Picker {
  /** 보이는 모델 줄 (펼친 목록은 창에 다 들어가지 않아 위아래가 잘린다) */
  rows: { num: number; label: string; cursor: boolean }[];
  /** "More models" 줄: 없으면 null */
  more: { open: boolean; cursor: boolean; after: number } | null;
  effort: string | null;
  /** `s` 로 그 세션에만 고를 수 있는 줄에 커서가 있다 */
  sessionOnly: boolean;
}

/** 화면에서 빠른 모델 고르기 창을 읽는다. 없으면 null */
export function parsePicker(screen: string): Picker | null {
  const lines = screen.split("\n");
  let foot = lines.length - 1;
  while (foot >= 0 && !FOOTER.test(lines[foot]!)) foot--;
  if (foot < 0) return null;
  let start = foot;
  while (start > 0 && foot - start < 60 && !/^\s*Select model\b/i.test(lines[start - 1]!)) start--;
  if (start === 0 || !/^\s*Select model\b/i.test(lines[start - 1]!)) return null;
  const rows: Picker["rows"] = [];
  let more: Picker["more"] = null;
  let effort: string | null = null;
  for (const l of lines.slice(start, foot)) {
    const m = ROW.exec(l);
    const o = MORE.exec(l);
    if (m) rows.push({ num: Number(m[2]), label: m[3]!.replace(/\s*✔\s*$/, "").trim(), cursor: !!m[1] });
    else if (o) more = { open: o[2] === "▾", cursor: !!o[1], after: rows.at(-1)?.num ?? 0 };
    else {
      const e = EFFORT.exec(l);
      if (e) effort = e[1]!.toLowerCase();
    }
  }
  return rows.length || more ? { rows, more, effort, sessionOnly: SESSION_ONLY.test(lines[foot]!) } : null;
}

/** 드롭다운 값과 창의 모델 줄이 같은 모델인지 */
function matches(row: string, model: { value: string; label?: string }): boolean {
  const r = row.toLowerCase();
  if (model.value === "default") return r.startsWith("default");
  const names = [model.label, model.value].filter((x): x is string => !!x).map((x) => x.toLowerCase());
  // 이름이 없으면(claude 에게서 목록을 받기 전) 별칭으로 그 계열의 맨 위 줄을 고른다 (`opus` → `Opus 5.5`)
  return names.some((n) => r === n) || (!model.label && r.startsWith(`${model.value.toLowerCase()} `));
}

/** 커서 자리. More models 줄은 그 앞 번호와 다음 번호 사이다 */
function cursorAt(p: Picker): number | null {
  const row = p.rows.find((r) => r.cursor);
  if (row) return row.num;
  return p.more?.cursor ? p.more.after + 0.5 : null;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const UP = "\x1b[A";
const DOWN = "\x1b[B";

async function read(host: PickerHost, session: SessionId): Promise<Picker | null> {
  return parsePicker(await host.readScreen(session, false));
}

/** 창이 원하는 모양이 될 때까지 화면을 읽는다 (claude 가 키를 받아 다시 그리는 데 틈이 있다) */
async function waitFor<T>(host: PickerHost, session: SessionId, test: (p: Picker | null) => T | null, ms = 3000): Promise<T | null> {
  const end = Date.now() + ms;
  for (;;) {
    const got = test(await read(host, session));
    if (got !== null) return got;
    if (Date.now() > end) return null;
    await sleep(60);
  }
}

/** 키 하나를 넣고 커서가 움직일 때까지 기다린다 */
async function step(host: PickerHost, session: SessionId, p: Picker, key: string): Promise<Picker | null> {
  const before = cursorAt(p);
  await host.sendText(session, key);
  return waitFor(host, session, (x) => (x && cursorAt(x) !== before ? x : null), 1500);
}

/**
 * 빠른 모델 고르기 창으로 그 세션에만 적용한다. 고르지 못하면 창을 닫고 까닭을 돌려준다 (적용했으면 null).
 * 모델만 바꾸면 강도는 창이 보이는 그대로 두고, 강도만 바꾸면 모델 줄은 창이 처음 가리키는 지금 모델 그대로 둔다
 */
export async function applySessionPick(host: PickerHost, session: SessionId, pick: SessionPick): Promise<string | null> {
  const fail = async (why: string) => {
    if (await read(host, session)) await host.sendText(session, "\x1b");
    return why;
  };
  // ⌥P (meta+p)
  await host.sendText(session, "\x1bp");
  let p = await waitFor(host, session, (x) => x);
  if (!p) return fail("claude 모델 고르기 창이 뜨지 않았어요");

  if (pick.model) {
    const want = pick.model;
    const name = want.label ?? want.value;
    // 한 칸씩 옮기며 다시 읽는다. 펼친 목록은 창이 굴러가 번호만으로 자리를 셀 수 없다
    for (let n = 0; ; n++) {
      if (n > 60) return fail(`claude 모델 목록에서 찾지 못했어요 (${name})`);
      const cur = cursorAt(p);
      if (cur === null) return fail("claude 모델 고르기 창을 읽지 못했어요");
      const hit = p.rows.find((r) => matches(r.label, want));
      if (hit?.cursor) break;
      let key: string;
      if (hit) key = hit.num > cur ? DOWN : UP;
      else if (p.more && !p.more.open) {
        // 접힌 목록에 있을 수 있다: More models 로 가서 펼친다
        if (p.more.cursor) {
          await host.sendText(session, "\r");
          const opened = await waitFor(host, session, (x) => (x?.more?.open ? x : null));
          if (!opened) return fail("claude 모델 목록을 펼치지 못했어요");
          p = opened;
          continue;
        }
        key = DOWN;
      } else {
        // 펼친 목록 아래쪽이 잘려 있다. 맨 아래까지 가도 없으면 없는 것이다
        const last = p.rows.at(-1)?.num ?? 0;
        if (cur >= last && !p.rows.some((r) => r.num > cur)) {
          const moved = await step(host, session, p, DOWN);
          if (!moved || (moved.rows.at(-1)?.num ?? 0) <= last) return fail(`claude 모델 목록에 없는 모델이에요 (${name})`);
          p = moved;
          continue;
        }
        key = DOWN;
      }
      const moved = await step(host, session, p, key);
      if (!moved) return fail("claude 모델 고르기 창에서 모델을 고르지 못했어요");
      p = moved;
    }
  }

  if (pick.effort) {
    const want = EFFORTS.indexOf(pick.effort);
    const now = p.effort ? EFFORTS.indexOf(p.effort) : -1;
    if (want < 0 || now < 0) return fail("이 모델은 생각 강도를 고를 수 없어요");
    if (want !== now) {
      await host.sendText(session, (want > now ? "\x1b[C" : "\x1b[D").repeat(Math.abs(want - now)));
      // 모델이 받지 않는 강도는 창이 거기서 멈춘다
      p = await waitFor(host, session, (x) => (x?.effort === pick.effort ? x : null));
      if (!p) return fail(`이 모델은 생각 강도 ${pick.effort} 를 쓸 수 없어요`);
    }
  }

  if (!p.sessionOnly) return fail("claude 모델 고르기 창에서 세션에만 적용할 수 없어요");
  await host.sendText(session, "s");
  return (await waitFor(host, session, (x) => (x ? null : true))) ? null : fail("claude 모델 고르기 창이 닫히지 않았어요");
}
