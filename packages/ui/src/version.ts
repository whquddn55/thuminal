/** `a` 가 `b` 보다 새 버전인지 (`0.4.10` > `0.4.9`). 읽지 못하면 아니라고 본다 */
export function newer(a: string | null | undefined, b: string | null | undefined): boolean {
  const parse = (v: string | null | undefined) => /^v?(\d+)\.(\d+)\.(\d+)/.exec(v ?? "")?.slice(1).map(Number);
  const [x, y] = [parse(a), parse(b)];
  if (!x || !y) return false;
  const i = x.findIndex((n, k) => n !== y[k]);
  return i >= 0 && x[i] > y[i];
}
