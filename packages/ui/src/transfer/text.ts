// 파일 보내기를 글로 바꾸는 규칙 (화면 없이 시험한다).

import type { FolderView, Transfer } from "@thuminal/term-core";

import { bytes } from "../clipboard/clips";

export const ended = (t: Transfer) => t.state === "done" || t.state === "failed" || t.state === "canceled";

export function transferTitle(t: Transfer): string {
  const first = t.names[0] ?? "파일";
  return t.tops > 1 ? `${first} 외 ${t.tops - 1}개` : first;
}

export function transferPercent(t: Transfer): number {
  return t.size > 0 ? Math.min(100, Math.floor((t.done / t.size) * 100)) : 0;
}

/**
 * 이 화면에서 보아 받는 것인지. 화면이 데몬과 같은 컴퓨터면 데몬이 받는 것이고, 폰 · 브라우저면(me) 그 기기로 온 것이다
 */
export const incoming = (t: Transfer, me: string | null) => (me !== null && t.peer === me ? t.outgoing : !t.outgoing);

/** 상대의 이름. 폰에서 볼 때 이 폰과 주고받은 것은 상대가 그 컴퓨터다 */
const other = (t: Transfer, me: string | null) => (me !== null && t.peer === me ? "컴퓨터" : t.peer_name);

/** 둘째 줄: 누구와 · 얼마나 · 지금 어떤지 */
export function transferNote(t: Transfer, me: string | null, speed: number | null = null): string {
  const inward = incoming(t, me);
  const parts = [`${other(t, me)}${inward ? "에서" : t.peer === me ? "로" : "에게"}`];
  if (t.files > 1) parts.push(`파일 ${t.files}개`);
  if (t.state === "moving") {
    parts.push(`${bytes(t.done)} / ${bytes(t.size)}`);
    if (speed) parts.push(`${bytes(Math.round(speed))}/초`, timeLeft((t.size - t.done) / speed));
  } else {
    parts.push(bytes(t.size));
    if (t.state === "done") parts.push(inward ? "받음" : "보냄");
    else if (t.state === "canceled") parts.push("취소함");
    else if (t.state === "failed") parts.push("실패");
    else parts.push(t.outgoing && t.peer !== me ? "상대가 받기를 기다림" : "기다리는 중");
  }
  return parts.join(" · ");
}

export function timeLeft(seconds: number): string {
  if (seconds < 60) return `${Math.max(1, Math.round(seconds))}초 남음`;
  const min = Math.round(seconds / 60);
  return min < 60 ? `${min}분 남음` : `${Math.floor(min / 60)}시간 ${min % 60}분 남음`;
}

/** 지난 진행에서 속도(초당 바이트)를 고른다. 흔들리지 않게 앞의 값과 섞는다 */
export interface Pace {
  at: number;
  done: number;
  speed: number | null;
}
export function pace(prev: Pace | undefined, done: number, now: number): Pace {
  // 다시 시작해 줄었으면 새로 잰다
  if (!prev || done < prev.done) return { at: now, done, speed: null };
  if (now - prev.at < 1000) return prev;
  const fresh = ((done - prev.done) / (now - prev.at)) * 1000;
  return { at: now, done, speed: prev.speed === null ? fresh : prev.speed * 0.6 + fresh * 0.4 };
}

/** 폴더 경로와 이름을 그 컴퓨터의 방식으로 잇는다 */
export const joinPath = (folder: string, name: string) => (/[\\/]$/.test(folder) ? folder + name : `${folder}${folder.includes("\\") ? "\\" : "/"}${name}`);

/** 막 끝난 것이면 알릴 글. away 는 데몬과 다른 기기(폰 · 브라우저)의 화면 */
export function transferNotice(prev: Transfer, t: Transfer, away: { me: string } | null): { kind: "notice" | "error"; text: string; reveal?: string } | null {
  if (ended(prev) || !ended(t)) return null;
  if (away && t.peer !== away.me) return null;
  const me = away?.me ?? null;
  const title = transferTitle(t);
  const who = other(t, me);
  if (t.state === "done") {
    if (incoming(t, me)) return { kind: "notice", text: `${who}에서 받았어요: ${title}`, reveal: !away && t.folder && t.names[0] ? joinPath(t.folder, t.names[0]) : undefined };
    return { kind: "notice", text: `${who}${away ? "로" : "에게"} 보냈어요: ${title}` };
  }
  if (t.state === "failed") return { kind: "error", text: `${title}: ${t.error ?? "파일을 보내지 못했어요"}` };
  // 내가 취소한 것은 까닭이 없다
  return t.error ? { kind: "notice", text: `${title}: ${t.error}` } : null;
}

/** 폴더 안의 것을 이름 차례 그대로, 또는 최근에 고친 차례로 */
export function sortEntries(entries: FolderView["entries"], recent: boolean): FolderView["entries"] {
  return recent ? [...entries].sort((a, b) => b.modified - a.modified) : entries;
}
