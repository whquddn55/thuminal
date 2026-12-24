// 클립보드 기록 한 줄을 글로 바꾸는 규칙과, 여러 쪽을 이어 읽기 (화면 없이 시험한다).

import type { Clip, ClipboardApi } from "@thuminal/term-core";

/** 용량을 짧게 (1.2GB, 340MB, 12KB) */
export function bytes(n: number): string {
  if (n >= 1024 ** 3) return `${trim(n / 1024 ** 3)}GB`;
  if (n >= 1024 ** 2) return `${trim(n / 1024 ** 2)}MB`;
  return n >= 1024 ? `${Math.round(n / 1024)}KB` : `${n}B`;
}
const trim = (v: number) => (v >= 10 ? String(Math.round(v)) : v.toFixed(1).replace(/\.0$/, ""));

/** 목록 한 줄에 보일 글. 글은 비지 않은 첫 줄, 파일은 이름들 */
export function clipTitle(c: Clip): string {
  if (c.kind === "image") return "이미지";
  const lines = c.text.split("\n").filter((l) => l.trim());
  if (c.kind === "text") return lines[0]?.trim() ?? "빈 줄";
  return lines.length > 1 ? `${lines[0]} 외 ${lines.length - 1}개` : (lines[0] ?? "파일");
}

/** 목록 둘째 줄 앞에 붙는 종류와 크기. 짧은 글은 크기를 보이지 않는다 */
export function clipNote(c: Clip): string {
  if (c.kind === "image") return bytes(c.size);
  if (c.kind === "files") return `${c.files > 1 ? `파일 ${c.files}개 · ` : ""}${bytes(c.size)}`;
  return c.size >= 10 * 1024 ? bytes(c.size) : "";
}

const time = new Intl.DateTimeFormat("ko-KR", { hour: "numeric", minute: "2-digit" });
const day = new Intl.DateTimeFormat("ko-KR", { month: "long", day: "numeric" });

/** 복사한 때. 한 시간까지는 지난 시간, 어제까지는 시각, 그 앞은 날짜 */
export function clipWhen(at: number, now: number): string {
  const min = Math.floor((now - at) / 60_000);
  if (min < 1) return "방금";
  if (min < 60) return `${min}분 전`;
  const midnight = new Date(now).setHours(0, 0, 0, 0);
  if (at >= midnight) return time.format(at);
  return at >= midnight - 86_400_000 ? `어제 ${time.format(at)}` : day.format(at);
}

/** 받은 비율 (0~100). 받는 중이 아니면 null */
export function clipPercent(c: Clip, progress: Record<number, number>): number | null {
  if (c.state !== "receiving") return null;
  const got = Math.max(c.received, progress[c.id] ?? 0);
  return c.size > 0 ? Math.min(100, Math.floor((got / c.size) * 100)) : 0;
}

/** 붙여 넣을 수 있는 그림 파일 이름인지 */
export const isPicture = (name: string) => /\.(png|jpe?g|gif|webp|bmp)$/i.test(name.trim());

/** 미리 볼 그림이 있는 기록인지: 복사한 그림이거나 그림 파일 하나 */
export const hasPicture = (c: Clip) => c.state === "here" && (c.kind === "image" || (c.kind === "files" && c.files === 1 && isPicture(c.text)));

/** 기록을 앞에서부터 count 줄 읽는다. 데몬은 한 번에 200줄까지 준다 */
export async function readClips(api: ClipboardApi, query: string, pinned: boolean, count: number): Promise<{ clips: Clip[]; more: boolean }> {
  const clips: Clip[] = [];
  for (;;) {
    const page = await api.list(query, pinned, clips.length, Math.min(200, count - clips.length));
    clips.push(...page.clips);
    if (!page.more || !page.clips.length || clips.length >= count) return { clips, more: page.more };
  }
}
