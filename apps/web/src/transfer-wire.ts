// 브라우저 · 폰이 데몬 컴퓨터와 파일 내용을 주고받는 길 (`/api/transfer`, 데몬 `transfer/wire.rs`).
//
// 올릴 파일들을 바이트 줄 하나로 이어 조각으로 나눠 올린다. 끊기면 데몬에 어디까지 받았는지 물어 거기서 잇는다.

import type { TransferEntry, TransferState, TransferWire } from "@thuminal/term-core";

interface Status {
  state: TransferState;
  done: number;
  error?: string | null;
}

type Call = (path: string, init?: RequestInit & { headers?: Record<string, string> }) => Promise<Response>;

/** 조각이 크면 적게 오가고, 작으면 끊겼을 때 다시 올릴 것이 적다 */
const PIECE = 8 * 1024 * 1024;
/** 이어 올리기를 잇달아 이만큼 실패하면 그만둔다 */
const TRIES = 8;

export class WebTransferWire implements TransferWire {
  constructor(
    private readonly call: Call,
    private readonly link: (path: string) => string,
    private readonly pause: (ms: number) => Promise<void> = (ms) => new Promise((r) => setTimeout(r, ms)),
    private readonly piece = PIECE,
  ) {}

  async upload(files: { file: File; path: string[] }[], folder: string | null): Promise<void> {
    const entries = entriesOf(files);
    const body = new Blob(files.map((f) => f.file));
    const id = [...crypto.getRandomValues(new Uint8Array(12))].map((b) => b.toString(16).padStart(2, "0")).join("");
    let s = await this.retry(() => this.call("/api/transfer", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ id, entries, folder }) }));
    for (let stuck = 0; s.state === "waiting" || s.state === "moving"; ) {
      const from = s.done;
      // 보낸 조각의 답을 받지 못했으면 데몬이 아는 자리로 맞춘다
      s = await this.retry(
        () => this.call(`/api/transfer/${id}/data?at=${from}`, { method: "PUT", body: body.slice(from, from + this.piece) }),
        () => this.call(`/api/transfer/${id}`),
      );
      stuck = s.done > from ? 0 : stuck + 1;
      if (stuck > TRIES) throw new Error("파일이 더 올라가지 않아요. 잠시 뒤 다시 보내 주세요");
    }
    // 어느 쪽에서든 취소한 것은 목록에 보인다
    if (s.state === "failed") throw new Error(s.error ?? "파일을 올리지 못했어요");
  }

  /** 끊긴 것만 다시 한다. 데몬이 답했으면 그 답이 결과다 */
  private async retry(run: () => Promise<Response>, again = run): Promise<Status> {
    for (let n = 0; ; n++) {
      let r: Response;
      try {
        r = await (n ? again() : run());
      } catch {
        if (n >= TRIES) throw new Error("연결이 끊겨 파일을 다 보내지 못했어요");
        await this.pause(Math.min(500 * 2 ** n, 8000));
        continue;
      }
      // 409: 자리가 다르다, 410: 끝났거나 취소했다. 둘 다 상태가 실려 온다
      if (r.ok || r.status === 409 || r.status === 410) return (await r.json()) as Status;
      throw new Error((await r.text()) || `파일을 보내지 못했어요 (${r.status})`);
    }
  }

  async entries(id: string): Promise<TransferEntry[]> {
    const r = await this.call(`/api/transfer/${id}`);
    if (!r.ok) throw new Error(await r.text());
    return ((await r.json()) as { entries: TransferEntry[] }).entries;
  }

  url(id: string, index: number): string {
    return this.link(`/api/transfer/${id}/file/${index}`);
  }
}

/** 올릴 목록. 폴더를 골랐으면 폴더가 그 안의 것보다 먼저 온다. 같은 이름을 골랐으면 데몬이 거절하지 않게 이름을 가른다 */
export function entriesOf(files: { file: File; path: string[] }[]): TransferEntry[] {
  const made = new Set<string>();
  const out: TransferEntry[] = [];
  for (const { file, path } of files) {
    for (let n = 1; n < path.length; n++) {
      const key = path.slice(0, n).join("/");
      if (!made.has(key)) out.push({ path: path.slice(0, n) });
      made.add(key);
    }
    let own = path;
    for (let n = 1; made.has(own.join("/")); n++) {
      const name = path[path.length - 1];
      const dot = name.lastIndexOf(".");
      const cut = dot > 0 ? dot : name.length;
      own = [...path.slice(0, -1), `${name.slice(0, cut)} (${n})${name.slice(cut)}`];
    }
    made.add(own.join("/"));
    out.push({ path: own, size: file.size, modified_ms: file.lastModified });
  }
  return out;
}
