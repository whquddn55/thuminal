// 기록과 그림을 데몬에서 읽는 훅.

import { useCallback, useEffect, useRef, useState } from "react";

import type { Clip, ClipboardApi } from "@thuminal/term-core";

import { useApp } from "../store";
import { hasPicture, readClips } from "./clips";

/** 처음 보이는 줄 수이자 [더 보기]로 느는 줄 수 */
const PAGE = 60;

/** 찾는 글에 맞는 기록. 기록이 바뀌면 보이던 만큼 다시 읽는다 */
export function useClips(api: ClipboardApi | undefined, query: string, pinned: boolean) {
  const changed = useApp((s) => s.clipsChanged);
  const [found, setFound] = useState<{ clips: Clip[]; more: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [count, setCount] = useState(PAGE);
  const turn = useRef(0);
  useEffect(() => setCount(PAGE), [query, pinned]);
  useEffect(() => {
    if (!api) return;
    const mine = ++turn.current;
    // 글자를 칠 때마다, 여러 줄이 한꺼번에 들어올 때마다 읽지 않게 잠깐 모은다
    const t = window.setTimeout(
      () =>
        void readClips(api, query, pinned, count).then(
          (r) => mine === turn.current && (setFound(r), setError(null)),
          (e: unknown) => mine === turn.current && setError(e instanceof Error ? e.message : String(e)),
        ),
      80,
    );
    return () => window.clearTimeout(t);
  }, [api, query, pinned, count, changed]);
  const more = useCallback(() => setCount((n) => n + PAGE), []);
  return { clips: found?.clips ?? [], loaded: found !== null || error !== null, more: found?.more ? more : null, error };
}

const thumbs = new Map<string, Promise<string>>();

/** 작은 그림을 한 번만 받는다 */
function thumbOf(api: ClipboardApi, c: Clip): Promise<string> {
  const key = `${c.id}@${c.at}`;
  let p = thumbs.get(key);
  if (!p) {
    p = api.image(c.id, true).then((r) => `data:${r.mediaType};base64,${r.data}`);
    p.catch(() => thumbs.delete(key));
    thumbs.set(key, p);
    for (const k of thumbs.keys()) {
      if (thumbs.size <= 200) break;
      thumbs.delete(k);
    }
  }
  return p;
}

/** 그림 주소. 작은 것을 먼저 보이고, full 이면 원본으로 바꾼다 */
export function useClipImage(api: ClipboardApi | undefined, c: Clip, full: boolean): string | null {
  const [src, setSrc] = useState<string | null>(null);
  const { id } = c;
  const show = hasPicture(c);
  useEffect(() => {
    if (!api || !show) return setSrc(null);
    let alive = true;
    let whole = false;
    void thumbOf(api, c).then(
      (s) => alive && !whole && setSrc(s),
      () => undefined,
    );
    if (full)
      void api.image(id, false).then(
        (r) => alive && ((whole = true), setSrc(`data:${r.mediaType};base64,${r.data}`)),
        () => undefined,
      );
    return () => void (alive = false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, id, show, full]);
  return src;
}
