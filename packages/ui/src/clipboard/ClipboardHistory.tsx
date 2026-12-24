// 클립보드 기록: 내 컴퓨터 어디서든 복사한 것을 찾아 다시 복사한다.
// 데스크톱은 왼쪽 목록 · 오른쪽 미리 보기로 된 창(⌥⌘V), 폰은 목록 → 미리 보기 화면이다.
//
// [복사]가 하는 일은 이 화면이 어디에 떠 있느냐에 따라 다르다.
// - 데몬이 도는 컴퓨터(데스크톱 앱): 데몬이 넣는다. 공유하는 다른 컴퓨터에도 들어간다
// - 폰 · 웹: 글을 이 기기에 복사한다. 컴퓨터에 넣는 것은 [컴퓨터에 넣기]로 따로 한다

import { CopyIcon, DesktopIcon, DownloadSimpleIcon, FileIcon, GearSixIcon, ImageIcon, MagnifyingGlassIcon, PushPinIcon, TextAlignLeftIcon, TrashIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useRef, useState } from "react";

import type { Clip, ClipboardStatus } from "@thuminal/term-core";

import { Button } from "../components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "../components/ui/dialog";
import { copyText } from "../lib/copy-text";
import { cn } from "../lib/utils";
import { Header } from "../mobile-parts";
import { useApp, useModel } from "../store";
import { bytes, clipNote, clipPercent, clipTitle, clipWhen, hasPicture } from "./clips";
import { useClipImage, useClips } from "./use-clips";

/** 기록 하나에 하는 일들. 실패하면 화면에 알린다 */
function useClipActions() {
  const model = useModel().root;
  const st = useApp((s) => s.clipboard);
  const { host } = model.services;
  const api = host.clipboard;
  /** 이 화면이 데몬과 다른 기기에 떠 있다 */
  const away = !!host.isRemote;
  const daemon = !away && !!st?.available && st.on === true;
  const run = (p: Promise<unknown> | undefined) => void p?.catch(model.fail);
  return {
    api,
    away,
    /** 이 기기 클립보드에 넣을 수 있는지. 데몬이 넣지 못하면 글만 된다 */
    canCopy: (c: Clip) => c.state === "here" && (daemon || c.kind === "text"),
    copy: async (c: Clip) => {
      try {
        if (daemon) await api?.copy(c.id);
        else {
          const text = c.truncated ? ((await api?.text(c.id)) ?? c.text) : c.text;
          if (host.writeClipboard) await host.writeClipboard(text);
          else copyText(text);
          // 이 컴퓨터의 클립보드에 데몬이 넣지 못해도 다른 컴퓨터에는 들어간다
          if (!away && st?.on) await api?.copy(c.id);
        }
        model.notice(away ? "이 기기에 복사했어요" : "복사했어요");
      } catch (e) {
        model.fail(e);
      }
    },
    /** 폰 · 웹에서 컴퓨터들의 클립보드에 넣는다 */
    send: (c: Clip) => run(api?.copy(c.id).then(() => model.notice("컴퓨터 클립보드에 넣었어요"))),
    pin: (c: Clip) => run(api?.pin(c.id, !c.pinned)),
    remove: (c: Clip) => run(api?.remove([c.id])),
    fetch: (c: Clip, stop = false) => run(api?.fetch(c.id, stop)),
  };
}
type Actions = ReturnType<typeof useClipActions>;

/** 1분마다 다시 그려 "3분 전" 을 맞춘다 */
function useMinute(): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(t);
  }, []);
  return Math.max(now, Date.now());
}

function Thumb({ clip, actions, large }: { clip: Clip; actions: Actions; large?: boolean }) {
  const src = useClipImage(actions.api, clip, false);
  const Icon = clip.kind === "text" ? TextAlignLeftIcon : clip.kind === "image" ? ImageIcon : FileIcon;
  return (
    <span className={cn("flex shrink-0 items-center justify-center overflow-hidden rounded bg-muted text-muted-foreground", large ? "size-11" : "size-9")}>
      {src ? <img src={src} alt="" className="size-full object-cover" /> : <Icon className={large ? "size-5" : "size-4"} />}
    </span>
  );
}

/** 목록 한 줄의 글: 내용 첫 줄, 그 밑에 컴퓨터 · 때 · 크기. 받는 중이면 진행 막대 */
function RowText({ clip, now }: { clip: Clip; now: number }) {
  const percent = useApp((s) => clipPercent(clip, s.clipProgress));
  const note = clipNote(clip);
  return (
    <span className="relative min-w-0 flex-1">
      <span className="flex items-center gap-1.5">
        <span className="truncate text-[13px]">{clipTitle(clip)}</span>
        {clip.pinned && <PushPinIcon weight="fill" className="size-3 shrink-0 text-muted-foreground" aria-label="고정함" />}
      </span>
      <span className="block truncate text-[11px] text-muted-foreground">
        {clip.device_name} · {clipWhen(clip.at, now)}
        {note && ` · ${note}`}
        {percent !== null && ` · 받는 중 ${percent}%`}
        {clip.state === "remote" && " · 받지 않음"}
      </span>
      {percent !== null && (
        <span className="absolute inset-x-0 -bottom-1 h-0.5 overflow-hidden rounded bg-muted">
          <span className="block h-full bg-primary transition-[width]" style={{ width: `${percent}%` }} />
        </span>
      )}
    </span>
  );
}

/** 공유가 꺼졌거나 멈췄거나 다른 컴퓨터와 맞추지 못하면 위에 알리는 띠 */
function StatusBand({ st }: { st: ClipboardStatus }) {
  const model = useModel().root;
  const change = (c: { on?: boolean; paused?: boolean }) => void model.setClipboard((api) => api.set(c));
  const { remote } = model.services.host;
  const until = st.paused_until ? new Date(st.paused_until).toLocaleTimeString("ko-KR", { hour: "numeric", minute: "2-digit" }) : null;
  const band = (text: string, action?: string, run?: () => void) => (
    <div role="status" className="flex shrink-0 items-center gap-2 border-b bg-muted/60 px-4 py-2 text-xs text-muted-foreground">
      <span className="min-w-0 flex-1">{text}</span>
      {action && (
        <Button variant="outline" size="xs" onClick={run}>
          {action}
        </Button>
      )}
    </div>
  );
  if (!st.on) return band("클립보드 공유가 꺼져 있어요. 새로 복사한 것이 여기에 남지 않아요.", "켜기", () => change({ on: true }));
  if (st.paused) return band(until ? `${until}까지 잠시 멈췄어요.` : "잠시 멈췄어요.", "다시 시작", () => change({ paused: false }));
  if (st.offline)
    return band(
      st.offline,
      remote && "원격 접속 설정",
      remote && (() => model.setDialog({ kind: "settings", section: "remote" })),
    );
  return st.notice ? band(st.notice) : null;
}

function Empty({ q, pinned, loaded, error }: { q: string; pinned: boolean; loaded: boolean; error: string | null }) {
  const text = error ?? (!loaded ? "불러오는 중…" : q ? "맞는 기록이 없어요" : pinned ? "고정한 기록이 없어요" : "아직 복사한 것이 없어요. 어느 컴퓨터에서든 복사하면 여기에 쌓여요.");
  return <div className={cn("px-6 py-10 text-center text-xs", error ? "text-destructive" : "text-muted-foreground")}>{text}</div>;
}

/** 전체 · 고정 고르기 */
function Filter({ pinned, set }: { pinned: boolean; set: (v: boolean) => void }) {
  return (
    <div className="flex shrink-0 rounded-md border p-0.5 text-xs">
      {[false, true].map((v) => (
        <button key={String(v)} aria-pressed={v === pinned} className={cn("rounded px-2 py-1", v === pinned ? "bg-accent text-foreground" : "text-muted-foreground")} onClick={() => set(v)}>
          {v ? "고정" : "전체"}
        </button>
      ))}
    </div>
  );
}

/** 미리 보기에 한 번에 그리는 글자 수. 더 긴 글도 복사는 전부 된다 */
const PREVIEW_TEXT = 100_000;

function TextPreview({ clip, actions }: { clip: Clip; actions: Actions }) {
  const [whole, setWhole] = useState<string | null>(null);
  const { api } = actions;
  useEffect(() => {
    setWhole(null);
    if (!clip.truncated || clip.state !== "here") return;
    let alive = true;
    void api?.text(clip.id).then(
      (t) => alive && setWhole(t),
      () => undefined,
    );
    return () => void (alive = false);
  }, [api, clip.id, clip.truncated, clip.state]);
  const text = whole ?? clip.text;
  return (
    <div className="font-mono text-xs leading-relaxed break-words whitespace-pre-wrap select-text">
      {text.slice(0, PREVIEW_TEXT)}
      {text.length > PREVIEW_TEXT && <div className="pt-3 font-sans text-muted-foreground">길어서 앞부분만 보여요. 복사하면 전부 들어가요.</div>}
    </div>
  );
}

function PicturePreview({ clip, actions }: { clip: Clip; actions: Actions }) {
  const src = useClipImage(actions.api, clip, true);
  return src ? <img src={src} alt="복사한 이미지" className="max-h-full max-w-full self-center rounded border object-contain" /> : null;
}

/** 기록 하나: 내용, 받는 상태, 할 일 단추들 */
function Preview({ clip, actions, onCopied, onRemoved, phone }: { clip: Clip; actions: Actions; onCopied?: () => void; onRemoved?: () => void; phone?: boolean }) {
  const percent = useApp((s) => clipPercent(clip, s.clipProgress));
  const names = clip.kind === "files" ? clip.text.split("\n").filter(Boolean) : [];
  const size = phone ? "default" : "sm";
  const copy = () => void actions.copy(clip).then(onCopied);
  return (
    <>
      <div className="thm-scroll flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-4">
        {clip.kind === "text" && <TextPreview clip={clip} actions={actions} />}
        {hasPicture(clip) && <PicturePreview clip={clip} actions={actions} />}
        {names.length > 0 && (
          <ul className="flex flex-col gap-1 text-xs select-text">
            {names.map((n) => (
              <li key={n} className="flex items-start gap-2 break-all">
                <FileIcon className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" />
                {n}
              </li>
            ))}
          </ul>
        )}
        {percent !== null && (
          <div className="flex flex-col gap-1.5 text-xs text-muted-foreground">
            <div className="h-1.5 overflow-hidden rounded bg-muted">
              <div className="h-full bg-primary transition-[width]" style={{ width: `${percent}%` }} />
            </div>
            {clip.device_name}에서 받고 있어요. {bytes(clip.size)} 가운데 {percent}%
          </div>
        )}
        {clip.state === "remote" && !clip.error && <div className="text-xs text-muted-foreground">아직 받지 않은 큰 파일이에요. 받으면 바로 붙여 넣을 수 있어요.</div>}
        {clip.error && <div className="text-xs text-agent-attention">{clip.error}</div>}
      </div>
      <div className={cn("flex shrink-0 flex-wrap items-center gap-2 border-t px-4 py-3", phone && "pb-[calc(var(--thm-safe-bottom)+12px)]")}>
        {actions.canCopy(clip) && (
          <Button size={size} onClick={copy}>
            <CopyIcon />
            복사
          </Button>
        )}
        {actions.away && clip.state === "here" && (
          <Button size={size} variant={actions.canCopy(clip) ? "outline" : "default"} onClick={() => actions.send(clip)}>
            <DesktopIcon />
            컴퓨터에 넣기
          </Button>
        )}
        {clip.state === "remote" && (
          <Button size={size} onClick={() => actions.fetch(clip)}>
            <DownloadSimpleIcon />
            받기 ({bytes(clip.size)})
          </Button>
        )}
        {clip.state === "receiving" && (
          <Button size={size} variant="outline" onClick={() => actions.fetch(clip, true)}>
            <XIcon />
            받기 멈추기
          </Button>
        )}
        <span className="flex-1" />
        <Button size={size} variant="ghost" aria-pressed={clip.pinned} title="고정하면 기간이 지나거나 한도를 넘어도 남아요" onClick={() => actions.pin(clip)}>
          <PushPinIcon weight={clip.pinned ? "fill" : "regular"} />
          {clip.pinned ? "고정 해제" : "고정"}
        </Button>
        <Button
          size={size}
          variant="ghost"
          className="text-destructive hover:text-destructive"
          title="모든 컴퓨터의 기록에서 지워요"
          onClick={() => {
            actions.remove(clip);
            onRemoved?.();
          }}
        >
          <TrashIcon />
          지우기
        </Button>
      </div>
    </>
  );
}

export function ClipboardDialog({ onClose }: { onClose: () => void }) {
  const model = useModel().root;
  const st = useApp((s) => s.clipboard);
  const [q, setQ] = useState("");
  const [pinned, setPinned] = useState(false);
  const actions = useClipActions();
  const { clips, loaded, more, error } = useClips(actions.api, q, pinned);
  const now = useMinute();
  // 고른 줄. 목록이 바뀌어도 그 기록을 따라가고, 지워졌으면 그 자리의 것을 고른다
  const [sel, setSel] = useState<{ id: number; at: number } | null>(null);
  const found = sel ? clips.findIndex((c) => c.id === sel.id) : 0;
  const index = Math.min(found >= 0 ? found : (sel?.at ?? 0), clips.length - 1);
  const cur = clips[index];
  const list = useRef<HTMLDivElement>(null);
  const pick = (i: number) => clips[i] && setSel({ id: clips[i].id, at: i });
  const move = (i: number) => {
    const to = Math.max(0, Math.min(clips.length - 1, i));
    pick(to);
    list.current?.children[to]?.scrollIntoView({ block: "nearest" });
  };
  const enter = (c?: Clip) => {
    if (!c) return;
    if (actions.canCopy(c)) void actions.copy(c).then(onClose);
    else if (c.state === "remote") actions.fetch(c);
    else if (c.state === "here" && actions.away) actions.send(c);
  };
  if (!st) return null;
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent
        className="flex h-[min(560px,80vh)] flex-col gap-0 overflow-hidden p-0 sm:max-w-[860px]"
        showCloseButton={false}
        // 줄이나 단추를 눌러도 키보드는 찾기 칸에 남는다 (이어서 치면 찾고, ↑↓ · Enter 로 고른다)
        onMouseDown={(e) => (e.target as Element).closest("button, [role=option]") && e.preventDefault()}
      >
        <DialogTitle className="sr-only">클립보드 기록</DialogTitle>
        <div className="flex shrink-0 items-center gap-2 border-b px-3">
          <MagnifyingGlassIcon className="size-4 text-muted-foreground" />
          <input
            className="h-12 min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
            autoFocus
            value={q}
            placeholder="클립보드 기록에서 찾기"
            onChange={(e) => {
              setQ(e.target.value);
              setSel(null);
            }}
            onKeyDown={(e) => {
              // 한글을 조합하는 중의 Enter 는 글자를 마치는 키다
              if (e.nativeEvent.isComposing) return;
              if (e.key === "ArrowDown") move(index + 1);
              else if (e.key === "ArrowUp") move(index - 1);
              else if (e.key === "Enter") enter(cur);
              else return;
              e.preventDefault();
            }}
          />
          <Filter
            pinned={pinned}
            set={(v) => {
              setPinned(v);
              setSel(null);
            }}
          />
          <Button variant="ghost" size="icon-sm" className="text-muted-foreground" aria-label="클립보드 설정" title="클립보드 설정" onClick={() => model.setDialog({ kind: "settings", section: "clipboard" })}>
            <GearSixIcon />
          </Button>
        </div>
        <StatusBand st={st} />
        <div className="flex min-h-0 flex-1">
          <div className="thm-scroll w-80 shrink-0 overflow-y-auto border-r p-1">
            <div ref={list} role="listbox" aria-label="클립보드 기록">
              {clips.map((c, i) => (
                <div
                  key={c.id}
                  role="option"
                  aria-selected={i === index}
                  className={cn("flex cursor-pointer items-center gap-2.5 rounded-md px-2 py-1.5", i === index ? "bg-accent" : "hover:bg-accent/50")}
                  onClick={() => pick(i)}
                  onDoubleClick={() => enter(c)}
                >
                  <Thumb clip={c} actions={actions} />
                  <RowText clip={c} now={now} />
                </div>
              ))}
            </div>
            {clips.length === 0 && <Empty q={q} pinned={pinned} loaded={loaded} error={error} />}
            {more && (
              <Button variant="ghost" size="sm" className="w-full text-xs text-muted-foreground" onClick={more}>
                더 보기
              </Button>
            )}
          </div>
          <div className="flex min-w-0 flex-1 flex-col">
            {cur && (
              <>
                <div className="shrink-0 truncate border-b px-4 py-2 text-[11px] text-muted-foreground">
                  {cur.device_name}에서 {new Date(cur.at).toLocaleString("ko-KR", { month: "long", day: "numeric", hour: "numeric", minute: "2-digit" })}에 복사 · {bytes(cur.size)}
                </div>
                <Preview key={cur.id} clip={cur} actions={actions} onCopied={onClose} />
              </>
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

/** 폰 화면. id 가 있으면 그 기록 하나를 크게 본다 (목록은 그대로 남아 뒤로 가면 보던 자리다) */
export function ClipsScreen({ id, open, back, menu }: { id?: number; open: (id: number) => void; back: () => void; menu: React.ReactNode }) {
  const st = useApp((s) => s.clipboard);
  const [q, setQ] = useState("");
  const [pinned, setPinned] = useState(false);
  const actions = useClipActions();
  const { clips, loaded, more, error } = useClips(actions.api, q, pinned);
  const now = useMinute();
  const cur = id === undefined ? undefined : clips.find((c) => c.id === id);
  return (
    <>
      {id !== undefined && (
        <>
          <Header title={cur ? clipTitle(cur) : "클립보드 기록"} sub={cur && `${cur.device_name} · ${clipWhen(cur.at, now)} · ${bytes(cur.size)}`} back={back} />
          {cur ? <Preview clip={cur} actions={actions} onRemoved={back} phone /> : loaded && <Empty q="" pinned={false} loaded error="지워진 기록이에요" />}
        </>
      )}
      <div className={cn("flex min-h-0 flex-1 flex-col", id !== undefined && "hidden")}>
        <Header title="클립보드 기록" back={back} right={menu} />
        {st && <StatusBand st={st} />}
        <div className="flex shrink-0 items-center gap-2 border-b px-3">
          <MagnifyingGlassIcon className="size-4 text-muted-foreground" />
          <input className="h-11 min-w-0 flex-1 bg-transparent text-[15px] outline-none placeholder:text-muted-foreground" value={q} placeholder="찾기" onChange={(e) => setQ(e.target.value)} />
          <Filter pinned={pinned} set={setPinned} />
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto pb-[var(--thm-safe-bottom)]">
          {!st && loaded && <Empty q="" pinned={false} loaded error="이 컴퓨터의 클립보드 기록을 볼 수 없어요. 컴퓨터의 thuminal을 업데이트하고, 같은 Tailscale 계정으로 연결해 주세요." />}
          {st &&
            clips.map((c) => (
              <div key={c.id} className="flex items-center border-b border-border/60">
                <button className="flex min-h-15 min-w-0 flex-1 items-center gap-3 px-3 py-2 text-left active:bg-accent" onClick={() => open(c.id)}>
                  <Thumb clip={c} actions={actions} large />
                  <RowText clip={c} now={now} />
                </button>
                {actions.canCopy(c) && (
                  <button className="flex size-12 shrink-0 items-center justify-center text-muted-foreground active:bg-accent" aria-label="이 기기에 복사" onClick={() => void actions.copy(c)}>
                    <CopyIcon className="size-5" />
                  </button>
                )}
              </div>
            ))}
          {st && clips.length === 0 && <Empty q={q} pinned={pinned} loaded={loaded} error={error} />}
          {more && (
            <Button variant="ghost" className="h-12 w-full text-muted-foreground" onClick={more}>
              더 보기
            </Button>
          )}
        </div>
      </div>
    </>
  );
}
