// 붙인 그림: 이 칸 claude 대화(지금 기록)에서 사용자가 붙인 그림(`[Image #N]`)을 칸 위 팝업으로 모아 본다.
//
// 보낸 그림은 데몬이 대화 기록 안 base64 에서 꺼낸다 (daemon images.rs). 입력창에 붙였지만 아직 보내지 않은 그림은
// 데몬이 붙여 넣은 파일과 화면의 `[Image #N]` 을 짝지어 더한다 (`pending`). 입력창에서 지우면 빠진다.
// 단추의 수는 `AgentInfo.image_count` 이고, 데몬이 1초 안에 세어 알린다. /clear 로 새 기록이 되면 0 이 되어 단추가 사라진다.
// 팝업은 썸네일 바둑판(보이는 것만 받는다, 데몬이 줄여 보낸다), 누르면 원본을 크게 보는 라이트박스다.
// 라이트박스는 Radix Dialog 라 브라우저 칸 위에 그대로 그려진다 (웹뷰가 메인 웹뷰 밑에 깔린다, browser-layer.tsx).

import { CaretLeftIcon, CaretRightIcon, ImageIcon, MagnifyingGlassMinusIcon, MagnifyingGlassPlusIcon, XIcon } from "@phosphor-icons/react";
import { Dialog as DialogPrimitive } from "radix-ui";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import type { AgentImage, HostApi, SessionId } from "@thuminal/term-core";

import { cn } from "./lib/utils";
import { PopupHead, ResizablePopup } from "./PanePopup";
import { useApp, useModel } from "./store";

/** 칸의 붙인 그림 수와 팝업이 열렸는지 */
export function useGallery(session: SessionId): { count: number; open: boolean } {
  const count = useApp((s) => s.sessions[session]?.agent?.image_count ?? 0);
  const open = useApp((s) => !!s.gallery[session]) && count > 0;
  return { count, open };
}

/** [그림 N] 단추. floating 이면 칸 오른쪽 위에 뜨는 모양, 아니면 칸 머리 줄 모양 */
export function GalleryButton({ session, floating }: { session: SessionId; floating?: boolean }) {
  const model = useModel();
  const { count, open } = useGallery(session);
  if (count === 0) return null;
  return (
    <button
      className={
        floating
          ? "flex h-5 items-center gap-1 rounded-md border bg-popover/90 px-1.5 text-[10px] text-popover-foreground shadow-sm hover:bg-accent"
          : "flex h-4 items-center gap-1 rounded bg-primary/15 px-1.5 text-[10px] text-foreground hover:bg-primary/25"
      }
      title={`claude 에 붙인 그림 ${count}장. 눌러서 ${open ? "닫기" : "보기"}`}
      onClick={() => model.toggleGallery(session)}
    >
      <ImageIcon className="size-3" />
      그림 {count}
    </button>
  );
}

// ---- 그림 받기: 썸네일은 기록·자리마다 한 번만 받는다 ----

const thumbs = new Map<string, Promise<string>>();
const THUMB_KEEP = 400;

function thumbOf(host: HostApi, session: SessionId, transcript: string, id: string): Promise<string> {
  const key = `${session}\n${transcript}\n${id}`;
  let p = thumbs.get(key);
  if (!p) {
    p = host.agentImage(session, id, true).then(
      (r) => `data:${r.mediaType};base64,${r.data}`,
      (e) => {
        thumbs.delete(key);
        throw e;
      },
    );
    thumbs.set(key, p);
    // 오래된 것부터 지운다 (Map 은 넣은 차례를 지킨다)
    for (const k of thumbs.keys()) {
      if (thumbs.size <= THUMB_KEEP) break;
      thumbs.delete(k);
    }
  }
  return p;
}

const dateFmt = new Intl.DateTimeFormat("ko-KR", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });

function describe(img: AgentImage): string {
  const parts = [`#${img.n}`];
  if (img.width && img.height) parts.push(`${img.width}×${img.height}`);
  parts.push(img.bytes >= 1024 * 1024 ? `${(img.bytes / 1024 / 1024).toFixed(1)}MB` : `${Math.max(1, Math.round(img.bytes / 1024))}KB`);
  if (img.pending) parts.push("보내기 전");
  else if (img.at) parts.push(dateFmt.format(img.at));
  return parts.join(" · ");
}

/** 붙인 그림 팝업: 썸네일 바둑판(보낸 차례, 새 그림이 아래) */
export function ImageGallery({ session }: { session: SessionId }) {
  const model = useModel();
  const host = model.services.host;
  const count = useApp((s) => s.sessions[session]?.agent?.image_count ?? 0);
  // 보내면 보내기 전 그림이 보낸 그림으로 바뀌어 수가 그대로일 수 있다. 그때도 목록을 다시 받는다
  const drafts = useApp((s) => s.sessions[session]?.agent?.draft_images ?? 0);
  const transcript = useApp((s) => s.sessions[session]?.agent?.transcript ?? "");
  const [list, setList] = useState<AgentImage[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [view, setView] = useState<number | null>(null);
  const scroller = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let live = true;
    host.agentImages(session).then(
      (l) => live && (setList(l), setError(null)),
      (e) => live && setError(String(e instanceof Error ? e.message : e)),
    );
    return () => {
      live = false;
    };
  }, [host, session, count, drafts, transcript]);

  // 새 그림이 아래에 붙으므로 처음 열 때와 늘었을 때 맨 아래로
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [list?.length]);

  return (
    <ResizablePopup sizeKey="thuminal.imagePopupSize" defaultSize={{ w: 460, h: 380 }} className="border bg-popover text-popover-foreground">
      <PopupHead onClose={() => model.toggleGallery(session, false)}>
        <ImageIcon className="size-3.5 text-primary" />
        <span className="font-medium">붙인 그림 {count}</span>
      </PopupHead>
      <div ref={scroller} className="min-h-0 flex-1 overflow-y-auto p-1.5 thm-scroll">
        {error ? (
          <div className="p-2 text-xs text-destructive">그림 목록을 읽지 못했어요: {error}</div>
        ) : list === null ? (
          <div className="p-2 text-xs text-muted-foreground">읽는 중…</div>
        ) : (
          <div className="grid grid-cols-[repeat(auto-fill,minmax(96px,1fr))] gap-1.5">
            {list.map((img, i) => (
              <Thumb key={img.id} host={host} session={session} transcript={transcript} img={img} onOpen={() => setView(i)} />
            ))}
          </div>
        )}
      </div>
      {list && view !== null && list[view] && (
        <Lightbox session={session} transcript={transcript} images={list} index={view} onIndex={setView} onClose={() => setView(null)} />
      )}
    </ResizablePopup>
  );
}

/** 썸네일 하나. 화면에 보일 때 받는다 */
function Thumb({ host, session, transcript, img, onOpen }: { host: HostApi; session: SessionId; transcript: string; img: AgentImage; onOpen: () => void }) {
  const ref = useRef<HTMLButtonElement>(null);
  const [src, setSrc] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    let live = true;
    const io = new IntersectionObserver((entries) => {
      if (!entries.some((e) => e.isIntersecting)) return;
      io.disconnect();
      thumbOf(host, session, transcript, img.id).then(
        (url) => live && setSrc(url),
        () => live && setFailed(true),
      );
    });
    io.observe(el);
    return () => {
      live = false;
      io.disconnect();
    };
  }, [host, session, transcript, img.id]);
  return (
    <button
      ref={ref}
      className="group relative aspect-square overflow-hidden rounded-md border bg-muted/60 outline-none hover:ring-2 hover:ring-primary/60 focus-visible:ring-2 focus-visible:ring-ring"
      title={describe(img)}
      onClick={onOpen}
    >
      {src ? (
        <img src={src} alt={`붙인 그림 #${img.n}`} className="size-full object-cover" draggable={false} />
      ) : (
        <span className="flex size-full items-center justify-center text-[10px] text-muted-foreground">{failed ? "읽기 실패" : ""}</span>
      )}
      <span className="absolute bottom-0.5 left-0.5 rounded bg-black/60 px-1 text-[10px] leading-4 text-white">
        #{img.n}
        {img.pending && " · 보내기 전"}
      </span>
    </button>
  );
}

/** 그림 확대 범위와 한 단계 */
const ZOOM_MIN = 1;
const ZOOM_MAX = 8;
const ZOOM_STEP = 1.25;

/** 크게 볼 그림 하나 */
export interface LightboxPhoto {
  title: string;
  /** 제목 옆에 붙는 크기 · 날짜 같은 설명 */
  meta?: string;
  src: string | null;
  /** 원본이 오기 전 썸네일을 살짝 흐리게 */
  blur?: boolean;
  /** 아직 받는 중 */
  loading?: boolean;
  error?: string | null;
}

/**
 * 그림 하나를 화면 가득 띄운다. ←→ 로 넘기고, + - 0(휠 · 핀치 · 끌기)으로 확대 · 이동하고 Esc 로 닫는다.
 * 붙인 그림 팝업과 대화 입력창의 미리 보기가 같이 쓴다
 */
export function PhotoLightbox({
  photo,
  index,
  count,
  onIndex,
  onClose,
  onClosed,
}: {
  photo: LightboxPhoto;
  index: number;
  count: number;
  onIndex: (i: number) => void;
  onClose: () => void;
  /** 닫은 뒤 키보드를 돌려줄 곳 (터미널 칸 등) */
  onClosed?: () => void;
}) {
  // 확대 · 옮긴 자리. 1 이면 화면에 맞춘 크기다
  const [zoom, setZoom] = useState(1);
  const [offset, setOffset] = useState({ x: 0, y: 0 });
  const box = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number; ox: number; oy: number } | null>(null);
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const pinch = useRef<{ dist: number; zoom: number } | null>(null);

  const reset = useCallback(() => {
    setZoom(ZOOM_MIN);
    setOffset({ x: 0, y: 0 });
  }, []);
  const zoomBy = useCallback((f: number) => setZoom((z) => Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, z * f))), []);
  // 다른 그림으로 넘기면 처음 크기로
  useEffect(() => reset(), [index, reset]);
  useEffect(() => {
    if (zoom === ZOOM_MIN) setOffset({ x: 0, y: 0 });
  }, [zoom]);
  // 휠 · 트랙패드 두 손가락(핀치)으로 확대한다 (React 의 wheel 은 수동적이라 직접 건다)
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      zoomBy(Math.exp(-e.deltaY * 0.0015));
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [zoomBy]);

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if ((e.target as HTMLElement).closest("button")) return;
    // 그림 밖(검은 바탕)을 한 손가락으로 누르면 닫는다. 두 번째 손가락이 바탕에 닿아도 닫지 않는다 (핀치)
    if (e.target === e.currentTarget && pointers.current.size === 0) return onClose();
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.current.size === 2) {
      const [a, b] = [...pointers.current.values()];
      pinch.current = { dist: Math.hypot(a.x - b.x, a.y - b.y) || 1, zoom };
      drag.current = null;
    } else if (pointers.current.size === 1 && zoom > ZOOM_MIN) {
      drag.current = { x: e.clientX, y: e.clientY, ox: offset.x, oy: offset.y };
      e.currentTarget.setPointerCapture(e.pointerId);
    }
  };
  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!pointers.current.has(e.pointerId)) return;
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pinch.current && pointers.current.size >= 2) {
      const [a, b] = [...pointers.current.values()];
      setZoom(Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, pinch.current.zoom * (Math.hypot(a.x - b.x, a.y - b.y) / pinch.current.dist))));
      return;
    }
    if (drag.current) setOffset({ x: drag.current.ox + (e.clientX - drag.current.x), y: drag.current.oy + (e.clientY - drag.current.y) });
  };
  const onPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    pointers.current.delete(e.pointerId);
    if (pointers.current.size < 2) pinch.current = null;
    if (pointers.current.size === 0) drag.current = null;
  };

  const go = (d: number) => {
    const next = index + d;
    if (next >= 0 && next < count) onIndex(next);
  };
  const navBtn = "absolute top-1/2 flex size-10 -translate-y-1/2 items-center justify-center rounded-full bg-black/50 text-white hover:bg-black/70 disabled:invisible";
  const ctl = "flex size-9 items-center justify-center rounded-md text-sm text-white/80 hover:bg-white/15 disabled:opacity-40 sm:size-7";

  return (
    <DialogPrimitive.Root open onOpenChange={(o) => !o && onClose()}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-50 bg-black/80" />
        <DialogPrimitive.Content
          aria-describedby={undefined}
          className="fixed inset-0 z-50 flex flex-col outline-none"
          onKeyDown={(e) => {
            if (e.key === "ArrowLeft") (e.preventDefault(), go(-1));
            else if (e.key === "ArrowRight") (e.preventDefault(), go(1));
            else if (e.key === "+" || e.key === "=") (e.preventDefault(), zoomBy(ZOOM_STEP));
            else if (e.key === "-" || e.key === "_") (e.preventDefault(), zoomBy(1 / ZOOM_STEP));
            else if (e.key === "0") (e.preventDefault(), reset());
          }}
          onCloseAutoFocus={(e) => (e.preventDefault(), onClosed?.())}
          // 그림 밖(검은 바탕)을 누르면 닫는다
          onPointerDown={(e) => e.target === e.currentTarget && onClose()}
        >
          <div className="flex h-12 shrink-0 items-center gap-2 px-3 text-xs text-white/80 sm:h-10 sm:gap-3 sm:px-4">
            <DialogPrimitive.Title className="min-w-0 truncate font-medium text-white">{photo.title}</DialogPrimitive.Title>
            <span className="shrink-0">
              {index + 1} / {count}
            </span>
            {photo.meta && <span className="hidden min-w-0 truncate text-white/60 sm:inline">{photo.meta}</span>}
            <div className="ml-auto flex shrink-0 items-center gap-0.5">
              <button className={ctl} aria-label="축소" title="축소 (−)" disabled={zoom <= ZOOM_MIN} onClick={() => zoomBy(1 / ZOOM_STEP)}>
                <MagnifyingGlassMinusIcon className="size-4" />
              </button>
              <span className="w-10 text-center text-[11px] tabular-nums text-white/70">{Math.round(zoom * 100)}%</span>
              <button className={ctl} aria-label="확대" title="확대 (+)" disabled={zoom >= ZOOM_MAX} onClick={() => zoomBy(ZOOM_STEP)}>
                <MagnifyingGlassPlusIcon className="size-4" />
              </button>
              <button className={cn(ctl, "w-auto px-2 text-[11px]")} title="맞춤 (0)" disabled={zoom === ZOOM_MIN && offset.x === 0 && offset.y === 0} onClick={reset}>
                맞춤
              </button>
              <DialogPrimitive.Close className="ml-1 flex size-9 items-center justify-center rounded-md hover:bg-white/15 sm:size-7" title="닫기 (Esc)">
                <XIcon className="size-4" />
              </DialogPrimitive.Close>
            </div>
          </div>
          <div
            ref={box}
            className="relative flex min-h-0 flex-1 touch-none items-center justify-center overflow-hidden px-4 pb-4 select-none sm:px-16 sm:pb-6"
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerCancel={onPointerUp}
          >
            {photo.loading ? (
              <span className="text-sm text-white/60">불러오는 중…</span>
            ) : photo.src ? (
              <img
                src={photo.src}
                alt={photo.title}
                className={cn("max-h-full max-w-full object-contain shadow-2xl", photo.blur && "blur-[1px]")}
                style={{ transform: `translate(${offset.x}px, ${offset.y}px) scale(${zoom})`, cursor: zoom > ZOOM_MIN ? "grab" : "default" }}
                onDoubleClick={() => (zoom > ZOOM_MIN ? reset() : setZoom(2))}
                draggable={false}
              />
            ) : photo.error ? (
              <span className="text-sm text-white/80">그림을 읽지 못했어요: {photo.error}</span>
            ) : null}
            {photo.error && photo.src && (
              <span className="pointer-events-none absolute top-2 left-1/2 z-10 -translate-x-1/2 rounded bg-black/60 px-2 py-1 text-xs text-white/80">
                원본을 읽지 못했어요
              </span>
            )}
            <button className={cn(navBtn, "left-1 sm:left-3")} title="앞 그림 (←)" disabled={index === 0} onClick={() => go(-1)}>
              <CaretLeftIcon className="size-5" />
            </button>
            <button className={cn(navBtn, "right-1 sm:right-3")} title="다음 그림 (→)" disabled={index === count - 1} onClick={() => go(1)}>
              <CaretRightIcon className="size-5" />
            </button>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

/** 붙인 그림 팝업의 큰 보기: 원본을 받아 PhotoLightbox 로 그린다 */
function Lightbox({
  session,
  transcript,
  images,
  index,
  onIndex,
  onClose,
}: {
  session: SessionId;
  transcript: string;
  images: AgentImage[];
  index: number;
  onIndex: (i: number) => void;
  onClose: () => void;
}) {
  const model = useModel();
  const host = model.services.host;
  const img = images[index];
  const [full, setFull] = useState<{ id: string; url: string } | null>(null);
  const [thumb, setThumb] = useState<{ id: string; url: string } | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setError(null);
    // 원본이 오기 전에는 썸네일을 늘려 보인다
    void thumbOf(host, session, transcript, img.id).then(
      (url) => live && setThumb({ id: img.id, url }),
      () => undefined,
    );
    host.agentImage(session, img.id, false).then(
      (r) => live && setFull({ id: img.id, url: `data:${r.mediaType};base64,${r.data}` }),
      (e) => live && setError(String(e instanceof Error ? e.message : e)),
    );
    return () => {
      live = false;
    };
  }, [host, session, transcript, img.id]);

  const src = full?.id === img.id ? full.url : thumb?.id === img.id ? thumb.url : null;
  return (
    <PhotoLightbox
      photo={{ title: `붙인 그림 #${img.n}`, meta: describe(img).split(" · ").slice(1).join(" · "), src, blur: src !== full?.url && !error, loading: !src && !error, error }}
      index={index}
      count={images.length}
      onIndex={onIndex}
      onClose={onClose}
      onClosed={() => model.controller(session).focus()}
    />
  );
}
