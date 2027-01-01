// 데몬 컴퓨터의 폴더를 둘러보고 가져올 것을 고른다.

import { ArrowUpIcon, EyeIcon, EyeSlashIcon, FileIcon, FolderIcon, SortAscendingIcon, ClockIcon } from "@phosphor-icons/react";
import { useEffect, useState } from "react";

import type { FolderView, TransfersApi } from "@thuminal/term-core";

import { bytes, clipWhen } from "../clipboard/clips";
import { Button } from "../components/ui/button";
import { Checkbox } from "../components/ui/checkbox";
import { cn } from "../lib/utils";
import { sortEntries } from "./transfers";

const RECENT_KEY = "thuminal.files-recent";

/** path 가 null 이면 홈. 고른 것은 폴더를 옮기면 풀린다 */
export function FolderBrowser({
  api,
  path,
  onPath,
  onTake,
  action,
  phone,
}: {
  api: TransfersApi;
  path: string | null;
  onPath: (path: string) => void;
  onTake: (paths: string[]) => Promise<void>;
  action: string;
  phone?: boolean;
}) {
  const [view, setView] = useState<FolderView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [hidden, setHidden] = useState(false);
  const [recent, setRecent] = useState(() => localStorage.getItem(RECENT_KEY) === "1");
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let alive = true;
    setError(null);
    setPicked(new Set());
    api.browse(path, hidden).then(
      (v) => alive && setView(v),
      (e: unknown) => alive && setError(e instanceof Error ? e.message : String(e)),
    );
    return () => void (alive = false);
  }, [api, path, hidden]);
  const toggle = (p: string) => {
    const next = new Set(picked);
    if (!next.delete(p)) next.add(p);
    setPicked(next);
  };
  const take = async () => {
    setBusy(true);
    try {
      await onTake([...picked]);
      setPicked(new Set());
    } finally {
      setBusy(false);
    }
  };
  const tool = phone ? "size-10" : "size-7";
  const SortIcon = recent ? ClockIcon : SortAscendingIcon;
  const now = Date.now();
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="thm-scroll flex shrink-0 gap-1 overflow-x-auto border-b px-3 py-1.5">
        {view?.places.map((p) => (
          <button
            key={p.path}
            aria-pressed={view.path === p.path}
            className={cn("shrink-0 rounded-full border whitespace-nowrap", phone ? "px-3.5 py-2 text-[13px]" : "px-2.5 py-0.5 text-xs", view.path === p.path ? "bg-accent" : "text-muted-foreground hover:bg-accent/50")}
            onClick={() => onPath(p.path)}
          >
            {p.name}
          </button>
        ))}
      </div>
      <div className="flex shrink-0 items-center gap-1 border-b px-2 py-1">
        <Button variant="ghost" size="icon-sm" className={tool} aria-label="위 폴더" title="위 폴더" disabled={!view?.parent} onClick={() => view?.parent && onPath(view.parent)}>
          <ArrowUpIcon />
        </Button>
        {/* 긴 경로는 끝이 보이게 앞을 줄인다 */}
        <span className="min-w-0 flex-1 truncate text-left text-xs text-muted-foreground [direction:rtl]" title={view?.path}>
          <bdi>{view?.path ?? ""}</bdi>
        </span>
        <Button
          variant="ghost"
          size="icon-sm"
          className={cn(tool, "text-muted-foreground")}
          aria-label={recent ? "이름순으로 보기" : "최근순으로 보기"}
          title={recent ? "지금 최근순" : "지금 이름순"}
          onClick={() => {
            localStorage.setItem(RECENT_KEY, recent ? "0" : "1");
            setRecent(!recent);
          }}
        >
          <SortIcon />
        </Button>
        <Button variant="ghost" size="icon-sm" className={cn(tool, "text-muted-foreground")} aria-pressed={hidden} aria-label="숨은 파일 보기" title={hidden ? "숨은 파일 감추기" : "숨은 파일 보기"} onClick={() => setHidden(!hidden)}>
          {hidden ? <EyeIcon /> : <EyeSlashIcon />}
        </Button>
      </div>
      <div className="thm-scroll min-h-0 flex-1 overflow-y-auto" aria-label="폴더 내용">
        {error && <div className="px-6 py-10 text-center text-xs text-destructive">{error}</div>}
        {!error && !view && <div className="px-6 py-10 text-center text-xs text-muted-foreground">불러오는 중…</div>}
        {!error && view?.entries.length === 0 && <div className="px-6 py-10 text-center text-xs text-muted-foreground">빈 폴더예요</div>}
        {!error &&
          view &&
          sortEntries(view.entries, recent).map((e) => (
            <div key={e.path} className={cn("flex items-center gap-1", picked.has(e.path) ? "bg-accent" : "hover:bg-accent/50")}>
              <label className={cn("flex shrink-0 items-center justify-center", phone ? "size-12" : "h-8 w-9")}>
                <Checkbox checked={picked.has(e.path)} onCheckedChange={() => toggle(e.path)} aria-label={`${e.name} 고르기`} />
              </label>
              <button className={cn("flex min-w-0 flex-1 items-center gap-2 pr-3 text-left", phone ? "h-12 text-[14px]" : "h-8 text-[13px]")} onClick={() => (e.dir ? onPath(e.path) : toggle(e.path))}>
                {e.dir ? <FolderIcon weight="fill" className="size-4 shrink-0 text-muted-foreground" /> : <FileIcon className="size-4 shrink-0 text-muted-foreground" />}
                <span className="min-w-0 flex-1 truncate">{e.name}</span>
                {e.modified > 0 && <span className="shrink-0 text-[11px] text-muted-foreground">{clipWhen(e.modified, now)}</span>}
                {!e.dir && <span className="w-14 shrink-0 text-right text-[11px] text-muted-foreground">{bytes(e.size)}</span>}
              </button>
            </div>
          ))}
        {view?.truncated && !error && <div className="px-6 py-3 text-center text-xs text-muted-foreground">파일이 많아 앞부분만 보여요</div>}
      </div>
      <div className={cn("flex shrink-0 items-center gap-2 border-t px-3 py-2", phone && "pb-[calc(var(--thm-safe-bottom)+8px)]")}>
        <span className="min-w-0 flex-1 text-xs text-muted-foreground">{picked.size ? `${picked.size}개 골랐어요` : "가져올 파일이나 폴더를 골라 주세요"}</span>
        <Button size={phone ? "default" : "sm"} disabled={!picked.size || busy} onClick={() => void take()}>
          {action}
        </Button>
      </div>
    </div>
  );
}
