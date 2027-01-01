// 상태 줄에서 고른 모델 · 생각 강도 · 권한 모드가 claude 에 적용될 때까지의 표시.
//
// - 누르면 바로 고른 값과 "바꾸는 중" 을 보이고, 적용이 끝나면 claude 가 알린 값으로 돌아간다. 안 되면 앞 값으로 돌아가고 까닭을 알린다.
// - 적용은 됐는데 claude 가 새 값을 아직 알리지 않았으면(상태 줄을 쓰지 않는 세션은 다음 답에서야 안다) 고른 값을 그대로 보인다.
//   알려 온 값이 바뀌면 그때부터는 그것을 믿는다.
// - 세션마다 하나씩 차례로 한다. 터미널 claude 는 창을 띄워 키로 고르므로 둘이 겹치면 키가 섞여 claude 입력창에 글자가 남는다.
//   기다리는 동안 같은 것을 다시 고르면 마지막 것만 한다.

import { useEffect, useMemo, useSyncExternalStore } from "react";

export type PickKind = "model" | "effort" | "mode";

export interface Changing {
  /** 화면에 보일 고른 값 */
  label: string;
  /** false 면 적용은 끝났고 claude 가 알려 오기를 기다린다 */
  busy: boolean;
}

export type Changes = Partial<Record<PickKind, Changing>>;

export class PickQueue {
  private snap: Changes = {};
  private seen: Partial<Record<PickKind, string | null>> = {};
  private base: Partial<Record<PickKind, string | null>> = {};
  private no: Record<PickKind, number> = { model: 0, effort: 0, mode: 0 };
  private tail: Promise<void> = Promise.resolve();
  private listeners = new Set<() => void>();

  get = () => this.snap;
  subscribe = (cb: () => void) => {
    this.listeners.add(cb);
    return () => void this.listeners.delete(cb);
  };

  private set(kind: PickKind, v: Changing | undefined) {
    const next = { ...this.snap };
    if (v) next[kind] = v;
    else delete next[kind];
    this.snap = next;
    for (const l of this.listeners) l();
  }

  /** claude 가 알린 값 (화면에 보이는 글자로) */
  observe(kind: PickKind, value: string | null) {
    if (this.seen[kind] === value) return;
    this.seen[kind] = value;
    const c = this.snap[kind];
    if (c && !c.busy && value !== this.base[kind]) this.set(kind, undefined);
  }

  /** `run` 은 적용하지 못한 까닭을 돌려준다 (적용했으면 null). 뒤에 고른 것에 밀려 하지 않았으면 null 이다 */
  pick(kind: PickKind, label: string, run: () => Promise<string | null>): Promise<string | null> {
    const no = ++this.no[kind];
    const last = () => no === this.no[kind];
    this.set(kind, { label, busy: true });
    const job = this.tail.then(async () => {
      if (!last()) return null;
      const before = this.seen[kind] ?? null;
      let why: string | null;
      try {
        why = await run();
      } catch (e) {
        why = e instanceof Error ? e.message : String(e);
      }
      if (!last()) return why;
      const now = this.seen[kind] ?? null;
      this.base[kind] = now;
      // 이미 새 값이 왔거나 고른 것이 처음부터 지금 값이었다
      if (why !== null || now !== before || now === label) this.set(kind, undefined);
      else this.set(kind, { label, busy: false });
      return why;
    });
    this.tail = job.then(() => undefined);
    return job;
  }
}

const queues = new Map<string, PickQueue>();

/** 세션의 고르기 줄. 칸을 오가며 화면이 다시 만들어져도 이어지게 밖에 둔다. key 는 `draftKey` (데몬이 다시 뜨면 세션 번호를 다시 쓴다) */
export function usePicks(key: string, seen: Record<PickKind, string | null>): [Changes, PickQueue] {
  const queue = useMemo(() => {
    let q = queues.get(key);
    if (!q) queues.set(key, (q = new PickQueue()));
    return q;
  }, [key]);
  const { model, effort, mode } = seen;
  useEffect(() => {
    queue.observe("model", model);
    queue.observe("effort", effort);
    queue.observe("mode", mode);
  }, [queue, model, effort, mode]);
  return [useSyncExternalStore(queue.subscribe, queue.get), queue];
}
