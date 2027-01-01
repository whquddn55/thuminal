// 파일 보내기: 내 컴퓨터 · 폰끼리 파일과 폴더를 주고받는다.
//
// - 데몬이 도는 컴퓨터(데스크톱 앱): 받을 기기를 골라 끌어 놓거나 고르고, 다른 컴퓨터의 폴더를 둘러보고 가져온다.
// - 폰 · 브라우저: 지금 보고 있는 컴퓨터와 주고받는다. 안드로이드 앱이면 앱이 뒤에서 옮기고, 아니면 이 페이지가 직접 옮긴다.

import {
  ArrowClockwiseIcon,
  CaretDownIcon,
  CheckCircleIcon,
  DesktopIcon,
  DeviceMobileIcon,
  DownloadSimpleIcon,
  FolderOpenIcon,
  PaperPlaneTiltIcon,
  UploadSimpleIcon,
  WarningCircleIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useEffect, useRef, useState } from "react";

import type { FolderView, Transfer, TransferEntry, TransferPeer, TransfersApi } from "@thuminal/term-core";

import { appBridge } from "../app-bridge";
import { bytes, clipWhen } from "../clipboard/clips";
import { Button } from "../components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "../components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "../components/ui/dropdown-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "../components/ui/tooltip";
import { cn } from "../lib/utils";
import { Header } from "../mobile-parts";
import { useApp, useModel } from "../store";
import { FolderBrowser } from "./FolderBrowser";
import { ended, incoming, joinPath, type Pace, pace, transferNote, transferPercent, transferTitle } from "./transfers";

/** 사이드바 맨 아래 단추. 옮기는 중이면 그 수를 단다 */
export function TransferButton() {
  const model = useModel().root;
  const on = useApp((s) => s.transfers !== null);
  const moving = useApp((s) => s.transfers?.transfers.filter((t) => t.state === "moving").length ?? 0);
  if (!on) return null;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          variant="ghost"
          size="icon-sm"
          className={cn("relative size-7", moving ? "text-primary" : "text-muted-foreground")}
          aria-label={moving ? `파일 보내기 (${moving}개 진행 중)` : "파일 보내기"}
          onClick={() => model.setDialog({ kind: "transfers" })}
        >
          <PaperPlaneTiltIcon className="size-4" />
          {moving > 0 && <span className="absolute -top-0.5 -right-0.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-primary px-0.5 text-[9px] font-semibold text-primary-foreground">{moving}</span>}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{moving ? `파일 보내기 · ${moving}개 진행 중` : "파일 보내기"}</TooltipContent>
    </Tooltip>
  );
}

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

// ---- 주고받은 것 ----

function TransferRow({ t, me, phone }: { t: Transfer; me: string | null; phone?: boolean }) {
  const model = useModel().root;
  const { host } = model.services;
  const last = useRef<Pace | undefined>(undefined);
  last.current = t.state === "moving" ? pace(last.current, t.done, Date.now()) : undefined;
  const run = (p: Promise<unknown> | undefined) => void p?.catch(model.fail);
  const api = host.transfers;
  const inward = incoming(t, me);
  const Icon = inward ? DownloadSimpleIcon : UploadSimpleIcon;
  const size = phone ? "size-11" : "size-7";
  const canOpen = !host.isRemote && !t.outgoing && t.state === "done" && t.folder;
  const mineToTake = me !== null && t.peer === me && t.outgoing && !ended(t);
  const act = (label: string, icon: React.ReactNode, go: () => void) => (
    <Button variant="ghost" size="icon-sm" className={cn(size, "shrink-0 text-muted-foreground")} aria-label={`${label}: ${transferTitle(t)}`} title={label} onClick={go}>
      {icon}
    </Button>
  );
  return (
    <div className={cn("border-b border-border/60", phone ? "px-3 py-2" : "px-3 py-1.5")} data-transfer={t.id}>
      <div className="flex items-center gap-2.5">
        {t.state === "done" ? (
          <CheckCircleIcon weight="fill" className="size-4 shrink-0 text-primary" />
        ) : t.state === "failed" ? (
          <WarningCircleIcon weight="fill" className="size-4 shrink-0 text-destructive" />
        ) : (
          <Icon className="size-4 shrink-0 text-muted-foreground" />
        )}
        <span className="min-w-0 flex-1">
          <span className={cn("block truncate", phone ? "text-[14px]" : "text-[13px]")} title={t.names.join("\n")}>
            {transferTitle(t)}
          </span>
          <span className="block truncate text-[11px] text-muted-foreground">
            {transferNote(t, me, last.current?.speed ?? null)} · {clipWhen(t.ended_at || t.at, Date.now())}
          </span>
        </span>
        {t.state === "moving" && <span className="shrink-0 text-xs tabular-nums text-muted-foreground">{transferPercent(t)}%</span>}
        {canOpen && act("폴더 열기", <FolderOpenIcon />, () => run(host.reveal(t.names[0] ? joinPath(t.folder ?? "", t.names[0]) : (t.folder ?? ""))))}
        {(t.state === "failed" || t.state === "canceled") && !(inward && me !== null) && act("다시 보내기", <ArrowClockwiseIcon />, () => run(api?.retry(t.id)))}
        {ended(t) ? act("목록에서 지우기", <XIcon />, () => run(api?.remove(t.id))) : act("취소", <XIcon />, () => run(api?.cancel(t.id)))}
      </div>
      {t.state === "moving" && (
        <div className="mt-1.5 h-1 overflow-hidden rounded bg-muted" role="progressbar" aria-valuenow={transferPercent(t)}>
          <div className="h-full bg-primary transition-[width]" style={{ width: `${transferPercent(t)}%` }} />
        </div>
      )}
      {t.error && !(t.state === "waiting" && mineToTake) && <div className={cn("mt-1 text-[11px]", t.state === "failed" ? "text-destructive" : "text-muted-foreground")}>{t.error}</div>}
      {mineToTake && <TakeHere t={t} />}
    </div>
  );
}

/** 이 폰 · 브라우저로 온 것을 받는다 */
function TakeHere({ t }: { t: Transfer }) {
  const model = useModel().root;
  const wire = model.services.host.transferWire;
  const bridge = appBridge();
  const [files, setFiles] = useState<{ e: TransferEntry; i: number }[] | null>(null);
  const [got, setGot] = useState<Set<number>>(new Set());
  if (t.state === "moving" && bridge) return null;
  if (bridge?.takeFiles) {
    return (
      <Button className="mt-2 w-full" onClick={() => bridge.takeFiles?.(t.id)}>
        <DownloadSimpleIcon />
        받기 ({bytes(t.size)})
      </Button>
    );
  }
  if (bridge || !wire) return <div className="mt-1.5 text-xs text-muted-foreground">앱을 업데이트하면 여기서 받을 수 있어요</div>;
  const link = (i: number, name: string) => {
    const a = document.createElement("a");
    a.href = wire.url(t.id, i);
    a.download = name;
    a.click();
    setGot((s) => new Set(s).add(i));
  };
  const open = async () => {
    try {
      const found = (await wire.entries(t.id)).map((e, i) => ({ e, i })).filter(({ e }) => typeof e.size === "number");
      if (found.length === 1) link(found[0].i, found[0].e.path.at(-1) ?? "파일");
      else setFiles(found);
    } catch (e) {
      model.fail(e);
    }
  };
  if (!files) {
    return (
      <Button className="mt-2 w-full" onClick={() => void open()}>
        <DownloadSimpleIcon />
        받기 ({bytes(t.size)})
      </Button>
    );
  }
  // 브라우저는 파일을 하나씩만 내려받는다
  return (
    <ul className="thm-scroll mt-1.5 max-h-64 overflow-y-auto rounded-md border">
      {files.slice(0, 500).map(({ e, i }) => (
        <li key={i} className="border-b last:border-b-0">
          <button className="flex min-h-11 w-full items-center gap-2 px-3 text-left text-[13px] active:bg-accent" onClick={() => link(i, e.path.at(-1) ?? "파일")}>
            <span className="min-w-0 flex-1 truncate">{e.path.join(" / ")}</span>
            <span className="text-[11px] text-muted-foreground">{bytes(e.size ?? 0)}</span>
            {got.has(i) ? <CheckCircleIcon className="size-4 text-primary" /> : <DownloadSimpleIcon className="size-4 text-muted-foreground" />}
          </button>
        </li>
      ))}
    </ul>
  );
}

function TransferList({ phone }: { phone?: boolean }) {
  const st = useApp((s) => s.transfers);
  const model = useModel().root;
  if (!st) return null;
  const me = model.services.host.isRemote ? (st.me ?? null) : null;
  // 하는 중인 것이 위에 온다
  const list = [...st.transfers.filter((t) => !ended(t)), ...st.transfers.filter(ended)];
  if (!list.length) return <div className="px-6 py-8 text-center text-xs text-muted-foreground">아직 주고받은 파일이 없어요</div>;
  return list.map((t) => <TransferRow key={t.id} t={t} me={me} phone={phone} />);
}

// ---- 데스크톱 ----

const peerState = (p: TransferPeer) => (p.outdated ? "업데이트 필요" : p.online ? (p.phone ? "폰" : "켜짐") : p.phone ? "연결 안 됨" : "꺼짐");

export function TransferDialog({ peer, onClose }: { peer?: string; onClose: () => void }) {
  const model = useModel().root;
  const away = !!model.services.host.isRemote;
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="flex h-[min(640px,85vh)] flex-col gap-0 overflow-hidden p-0 sm:max-w-[860px]" aria-describedby={undefined}>
        <DialogTitle className="shrink-0 border-b px-4 py-3 text-sm">파일 보내기</DialogTitle>
        {away ? <AwayPanel /> : <DeskPanel first={peer} />}
      </DialogContent>
    </Dialog>
  );
}

function DeskPanel({ first }: { first?: string }) {
  const model = useModel().root;
  const peers = useApp((s) => s.transfers?.peers ?? []);
  const hosts = useApp((s) => s.remoteHosts);
  const [picked, setPicked] = useState(first);
  const [mode, setMode] = useState<"send" | "get">("send");
  const peer = peers.find((p) => p.node === picked) ?? peers.find((p) => p.online) ?? peers[0];
  if (!peer) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center text-sm text-muted-foreground">
        <p>보낼 수 있는 기기가 없어요. 같은 Tailscale 계정의 다른 컴퓨터에 thuminal을 설치하거나, 폰에서 Tailscale을 켜 주세요.</p>
        <Button variant="outline" size="sm" onClick={() => model.setDialog({ kind: "settings", section: "hosts" })}>
          원격 컴퓨터 설정
        </Button>
      </div>
    );
  }
  const host = hosts.find((h) => h.node === peer.node && h.state === "connected");
  const there = host && !peer.phone && !peer.outdated ? model.services.host.hosts?.forHost(host.id).transfers : undefined;
  return (
    <div className="flex min-h-0 flex-1">
      <div className="thm-scroll w-56 shrink-0 overflow-y-auto border-r p-1.5" role="listbox" aria-label="기기">
        {peers.map((p) => {
          const Icon = p.phone ? DeviceMobileIcon : DesktopIcon;
          return (
            <button
              key={p.node}
              role="option"
              aria-selected={p === peer}
              {...(!p.outdated && { "data-drop-files": p.node })}
              className={cn("flex w-full items-center gap-2.5 rounded-md px-2 py-1.5 text-left", p === peer ? "bg-accent" : "hover:bg-accent/50")}
              onClick={() => {
                setPicked(p.node);
                if (p.phone) setMode("send");
              }}
            >
              <Icon className={cn("size-5 shrink-0", p.online ? "text-foreground" : "text-muted-foreground")} />
              <span className="min-w-0 flex-1">
                <span className="block truncate text-[13px]">{p.name}</span>
                <span className="block text-[11px] text-muted-foreground">{peerState(p)}</span>
              </span>
            </button>
          );
        })}
      </div>
      <div className="flex min-w-0 flex-1 flex-col">
        {!peer.phone && (
          <div className="flex shrink-0 gap-1 border-b px-3 py-2 text-xs">
            {(["send", "get"] as const).map((m) => (
              <button key={m} aria-pressed={m === mode} className={cn("rounded-md px-2.5 py-1", m === mode ? "bg-accent" : "text-muted-foreground hover:bg-accent/50")} onClick={() => setMode(m)}>
                {m === "send" ? "보내기" : "가져오기"}
              </button>
            ))}
          </div>
        )}
        {mode === "send" || peer.phone ? <SendPanel key={peer.node} peer={peer} there={there} /> : <GetPanel key={peer.node} peer={peer} there={there} />}
        {(mode === "send" || peer.phone) && (
          <>
            <div className="shrink-0 border-y bg-muted/40 px-3 py-1 text-[11px] text-muted-foreground">주고받은 파일</div>
            <div className="thm-scroll min-h-0 flex-1 overflow-y-auto">
              <TransferList />
            </div>
          </>
        )}
      </div>
    </div>
  );
}

/** 받을 폴더. 받는 컴퓨터의 자주 쓰는 곳에서 고른다 */
function FolderChoice({ api, folder, set }: { api: TransfersApi; folder: string | null; set: (f: string | null) => void }) {
  const [places, setPlaces] = useState<FolderView["places"]>([]);
  useEffect(() => {
    let alive = true;
    api.browse(null, false).then(
      (v) => alive && setPlaces(v.places),
      () => undefined,
    );
    return () => void (alive = false);
  }, [api]);
  const downloads = "다운로드";
  return (
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <button className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-foreground hover:bg-accent">
          {places.find((p) => p.path === folder)?.name ?? downloads}
          <CaretDownIcon className="size-3" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start">
        {places
          .filter((p) => p.path !== "/")
          .map((p) => (
            <DropdownMenuItem key={p.path} onSelect={() => set(p.name === downloads ? null : p.path)}>
              {p.name}
              <span className="ml-auto pl-4 text-[11px] text-muted-foreground">{p.path}</span>
            </DropdownMenuItem>
          ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function SendPanel({ peer, there }: { peer: TransferPeer; there?: TransfersApi }) {
  const model = useModel().root;
  const { host } = model.services;
  const [folder, setFolder] = useState<string | null>(null);
  if (peer.outdated) return <p className="px-6 py-10 text-center text-xs text-muted-foreground">{peer.name}의 thuminal을 업데이트하면 파일을 보낼 수 있어요</p>;
  const pick = (folders: boolean) =>
    void host.pickPaths?.(folders).then(
      (paths) => model.sendFiles(paths, peer.node, folder),
      (e: unknown) => model.fail(e),
    );
  return (
    <div data-drop-files={peer.node} data-drop-folder={folder ?? ""} className="m-3 flex shrink-0 flex-col items-center gap-3 rounded-lg border border-dashed px-4 py-7 text-center">
      <UploadSimpleIcon className="size-7 text-muted-foreground" />
      <div className="text-sm">{peer.name}에 보낼 파일이나 폴더를 여기에 끌어 놓으세요</div>
      <div className="flex gap-2">
        <Button size="sm" onClick={() => pick(false)}>
          파일 고르기
        </Button>
        <Button size="sm" variant="outline" onClick={() => pick(true)}>
          폴더 고르기
        </Button>
      </div>
      <div className="flex items-center text-xs text-muted-foreground">
        {there ? (
          <>
            받을 폴더
            <FolderChoice api={there} folder={folder} set={setFolder} />
          </>
        ) : (
          "상대의 다운로드 폴더에 저장돼요"
        )}
        {!peer.online && (peer.phone ? " · 폰이 Tailscale에 연결되면 보내요" : " · 지금 꺼져 있어, 켜지면 보내요")}
      </div>
    </div>
  );
}

function GetPanel({ peer, there }: { peer: TransferPeer; there?: TransfersApi }) {
  const model = useModel().root;
  const own = model.services.host.transfers;
  const [path, setPath] = useState<string | null>(null);
  const [folder, setFolder] = useState<string | null>(null);
  if (!there) {
    const why = peer.outdated ? `${peer.name}의 thuminal을 업데이트하면 파일을 가져올 수 있어요` : peer.online ? `${peer.name}에 연결되면 파일을 둘러볼 수 있어요. 설정 → 원격 컴퓨터에 있는지 확인해 주세요` : `${peer.name}이 켜지면 파일을 둘러볼 수 있어요`;
    return <p className="px-6 py-10 text-center text-xs text-muted-foreground">{why}</p>;
  }
  const take = async (paths: string[]) => {
    try {
      await there.send(paths, null, folder);
      model.notice(`${peer.name}에서 가져오고 있어요. 다 받으면 알려 드려요`);
    } catch (e) {
      model.fail(e);
    }
  };
  return (
    <>
      {own && (
        <div className="flex shrink-0 items-center border-b px-3 py-1 text-xs text-muted-foreground">
          이 컴퓨터의 받을 폴더
          <FolderChoice api={own} folder={folder} set={setFolder} />
        </div>
      )}
      <FolderBrowser api={there} path={path} onPath={setPath} onTake={take} action="가져오기" />
    </>
  );
}

// ---- 폰 · 브라우저 ----

/** 고르거나 놓은 파일을 지금 컴퓨터로 올린다. 진행은 목록에 보인다 */
function useUpload() {
  const model = useModel().root;
  const wire = model.services.host.transferWire;
  return (files: File[]) => {
    if (!wire || !files.length) return;
    const list = files.map((file) => ({ file, path: file.webkitRelativePath ? file.webkitRelativePath.split("/") : [file.name] }));
    wire.upload(list, null).catch((e: unknown) => model.fail(errorText(e)));
  };
}

function SendHere({ phone }: { phone?: boolean }) {
  const upload = useUpload();
  const input = useRef<HTMLInputElement>(null);
  const bridge = appBridge();
  const [over, setOver] = useState(false);
  return (
    <div
      className={cn("shrink-0", phone ? "p-3" : "m-3 flex flex-col items-center gap-3 rounded-lg border border-dashed px-4 py-7", over && "border-primary bg-accent/50")}
      onDragOver={(e) => {
        e.preventDefault();
        setOver(true);
      }}
      onDragLeave={() => setOver(false)}
      onDrop={(e) => {
        e.preventDefault();
        setOver(false);
        upload([...e.dataTransfer.files]);
      }}
    >
      {!phone && <div className="text-sm">컴퓨터로 보낼 파일을 여기에 끌어 놓으세요</div>}
      <Button className={cn(phone && "h-12 w-full")} size={phone ? "default" : "sm"} onClick={() => (bridge?.sendFiles ? bridge.sendFiles() : input.current?.click())}>
        <UploadSimpleIcon />
        {phone ? "이 폰의 파일 보내기" : "파일 고르기"}
      </Button>
      <input
        ref={input}
        type="file"
        multiple
        hidden
        aria-label="보낼 파일"
        onChange={(e) => {
          upload([...(e.target.files ?? [])]);
          e.target.value = "";
        }}
      />
      <div className={cn("text-xs text-muted-foreground", phone && "pt-2 text-center break-keep")}>
        컴퓨터의 다운로드 폴더에 저장돼요{!bridge?.sendFiles && ". 다 보낼 때까지 이 화면을 열어 두세요"}
      </div>
    </div>
  );
}

/** 컴퓨터의 파일을 골라 이 기기로 가져온다 */
function useTakeFrom(after: () => void) {
  const model = useModel().root;
  const api = model.services.host.transfers;
  return async (paths: string[]) => {
    try {
      const t = await api?.send(paths, null);
      if (t) appBridge()?.takeFiles?.(t.id);
      after();
    } catch (e) {
      model.fail(e);
    }
  };
}

function AwayPanel() {
  const model = useModel().root;
  const api = model.services.host.transfers;
  const [path, setPath] = useState<string | null>(null);
  const [browsing, setBrowsing] = useState(false);
  const take = useTakeFrom(() => setBrowsing(false));
  if (browsing && api) {
    return (
      <>
        <button className="shrink-0 border-b px-4 py-2 text-left text-xs text-muted-foreground hover:bg-accent/50" onClick={() => setBrowsing(false)}>
          ← 주고받은 파일로
        </button>
        <FolderBrowser api={api} path={path} onPath={setPath} onTake={take} action="이 기기로 받기" />
      </>
    );
  }
  return (
    <>
      <SendHere />
      <Button variant="outline" size="sm" className="mx-3 mb-3 self-center" onClick={() => setBrowsing(true)}>
        <FolderOpenIcon />
        컴퓨터의 파일 둘러보기
      </Button>
      <div className="thm-scroll min-h-0 flex-1 overflow-y-auto border-t">
        <TransferList />
      </div>
    </>
  );
}

/** 폰 화면. path 가 있으면 그 폴더를 둘러본다 (폴더마다 화면 하나라 뒤로 가면 앞 폴더다) */
export function FilesScreen({ path, open, back, menu }: { path?: string; open: (path: string) => void; back: () => void; menu: React.ReactNode }) {
  const model = useModel().root;
  const api = model.services.host.transfers;
  const on = useApp((s) => s.transfers !== null);
  const take = useTakeFrom(() => model.notice(appBridge()?.takeFiles ? "받고 있어요. 진행은 알림에 보여요" : "파일 보내기 화면에서 받을 수 있어요"));
  if (path !== undefined && api) {
    return (
      <>
        <Header title="컴퓨터의 파일" back={back} right={menu} />
        <FolderBrowser api={api} path={path || null} onPath={open} onTake={take} action="이 폰으로 받기" phone />
      </>
    );
  }
  return (
    <>
      <Header title="파일 보내기" back={back} right={menu} />
      {!on ? (
        <p className="px-6 py-10 text-center text-[13px] text-muted-foreground">이 컴퓨터와는 파일을 주고받을 수 없어요. 컴퓨터의 thuminal을 업데이트하고, 같은 Tailscale 계정으로 연결해 주세요.</p>
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto pb-[var(--thm-safe-bottom)]">
          <SendHere phone />
          <div className="px-3 pb-3">
            <Button variant="outline" className="h-12 w-full" onClick={() => open("")}>
              <FolderOpenIcon />
              컴퓨터의 파일 가져오기
            </Button>
          </div>
          <div className="border-y bg-muted/40 px-3 py-1.5 text-[11px] text-muted-foreground">주고받은 파일</div>
          <TransferList phone />
        </div>
      )}
    </>
  );
}
