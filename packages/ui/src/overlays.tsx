// 창: 워크트리 만들기·지우기, ⌘J 워크트리로 가기, ⌘⇧O Markdown 열기, Orca 에서 가져오기.

import { CaretDownIcon, CaretRightIcon, FileTextIcon, MagnifyingGlassIcon } from "@phosphor-icons/react";
import { useEffect, useMemo, useState } from "react";

import { type BranchList, isWorktreeWorkspace, type OrcaScan, type OrcaSession, type WorktreeGroup, type WorktreeInfo } from "@thuminal/term-core";

import { ClipboardDialog } from "./clipboard/ClipboardHistory";
import { TransferDialog } from "./transfer/Transfers";
import { Button } from "./components/ui/button";
import { Checkbox } from "./components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "./components/ui/dialog";
import { Input } from "./components/ui/input";
import { Label } from "./components/ui/label";
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "./components/ui/select";
import { baseName, dirName, matchFiles } from "./file-match";
import { typedFilePath } from "./markdown-links";
import { SetupDialog } from "./Setup";
import { cn } from "./lib/utils";
import { type AppModel, ModelContext, type NewWorktree, useApp, useModel, worktreeTitle } from "./store";
import { GROUP_COLOR_LABEL, GROUP_COLORS, groupColorVar, nextGroupColor, repoGroups } from "./worktree-groups";

/** 이름에서 브랜치 이름을 만든다: 공백은 -, git 이 받지 않는 글자는 뺀다 */
export function branchFromName(name: string): string {
  return name
    .trim()
    .toLowerCase()
    .replace(/\s+/g, "-")
    .replace(/[~^:?*[\]\\@{}'"`!$&|;<>()#,]+/g, "")
    .replace(/\.{2,}/g, ".")
    .replace(/^[-.]+|[-.]+$/g, "")
    .replace(/\/{2,}/g, "/");
}

/** 지금 열린 창 하나를 그린다. 창을 연 호스트(`dialogHost`)의 모델 안에서 그린다 */
export function Dialogs() {
  const root = useModel().root;
  const host = useApp((s) => s.dialogHost);
  const model = root.hostModel(host) ?? root;
  return (
    <ModelContext.Provider value={model}>
      <HostDialogs />
    </ModelContext.Provider>
  );
}

function HostDialogs() {
  const dialog = useApp((s) => s.dialog);
  const model = useModel();
  const close = () => model.setDialog(null);
  if (!dialog) return null;
  switch (dialog.kind) {
    case "new-worktree":
      return <NewWorktreeDialog initialRepo={dialog.repo} parent={dialog.parent} ticketKey={dialog.ticketKey} ticketTitle={dialog.ticketTitle} onClose={close} />;
    case "delete-worktree":
      return <DeleteWorktreeDialog worktree={dialog.worktree} onClose={close} />;
    case "worktree-group":
      return <WorktreeGroupDialog repo={dialog.repo} group={dialog.group} add={dialog.add} onClose={close} />;
    case "jump":
      return <JumpPalette onClose={close} />;
    case "clipboard":
      return <ClipboardDialog onClose={close} />;
    case "transfers":
      return <TransferDialog peer={dialog.peer} onClose={close} />;
    case "open-markdown":
      return <MarkdownPalette onClose={close} />;
    case "import-orca":
      return <ImportOrcaDialog onClose={close} />;
    case "setup":
      return <SetupDialog onClose={model.closeSetup} />;
    case "confirm": {
      const back = () => model.setDialog(dialog.back ?? null);
      const cancel = () => {
        back();
        dialog.cancel?.run();
      };
      return (
        <Dialog open onOpenChange={(o) => !o && cancel()}>
          <DialogContent className="sm:max-w-[420px]" showCloseButton={false}>
            <DialogHeader>
              <DialogTitle>{dialog.title}</DialogTitle>
              <DialogDescription className="whitespace-pre-line">{dialog.body}</DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button variant="outline" onClick={cancel}>
                {dialog.cancel?.label ?? "취소"}
              </Button>
              <Button
                variant={dialog.gentle ? "default" : "destructive"}
                autoFocus
                onClick={() => {
                  back();
                  dialog.run();
                }}
              >
                {dialog.action}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      );
    }
    default:
      return null;
  }
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="grid gap-1.5">
      <Label className="text-xs text-muted-foreground">{label}</Label>
      {children}
    </div>
  );
}

/** 단추 옆 키 안내. 손가락으로 쓰는 화면에는 보이지 않는다 */
function EnterHint() {
  return <span className="pointer-coarse:hidden"> (Enter)</span>;
}

function NewWorktreeDialog({
  initialRepo,
  parent,
  ticketKey,
  ticketTitle,
  onClose,
}: {
  initialRepo: string;
  parent?: string;
  ticketKey?: string;
  ticketTitle?: string;
  onClose: () => void;
}) {
  const model = useModel();
  const repos = useApp((s) => s.repos);
  const parentWt = useApp((s) => (parent ? s.worktrees.find((w) => w.path === parent) : undefined));
  const [repo, setRepo] = useState(initialRepo);
  const [name, setName] = useState("");
  const [branch, setBranch] = useState("");
  const [branchEdited, setBranchEdited] = useState(false);
  const [base, setBase] = useState("");
  const [start, setStart] = useState<NewWorktree["start"]>("claude");
  const [advanced, setAdvanced] = useState(false);
  const [branches, setBranches] = useState<BranchList | null>(null);

  useEffect(() => {
    let alive = true;
    setBranches(null);
    void model.services.host.git.branches(repo).then((b) => {
      if (!alive) return;
      setBranches(b);
      // 하위 워크트리는 부모 브랜치에서 시작한다
      setBase((parentWt?.branch && b.local.includes(parentWt.branch) ? parentWt.branch : null) ?? b.default ?? b.current ?? b.local[0] ?? "");
    });
    return () => {
      alive = false;
    };
  }, [repo, model, parentWt?.branch]);

  const effectiveBranch = branchEdited ? branch : branchFromName(name);
  const taken = !!branches?.local.includes(effectiveBranch);
  const ok = effectiveBranch.length > 0 && !taken;
  const submit = () => {
    if (!ok) return;
    void model.newWorktree({
      repo,
      name: name.trim(),
      branch: effectiveBranch,
      base: base || undefined,
      start,
      parent: parentWt && parentWt.repo === repo ? parentWt.path : undefined,
      ticketKey,
    });
    onClose();
  };

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-[460px]">
        <DialogHeader>
          <DialogTitle>{parentWt ? "하위 워크트리" : "새 워크트리"}</DialogTitle>
          <DialogDescription>
            {parentWt
              ? `"${worktreeTitle(parentWt)}" 밑에 하위 워크트리를 만들어요. 부모 브랜치에서 시작하고, 사이드바에서는 부모 밑에 들여 써서 보여요.`
              : "새 브랜치를 저장소 옆 폴더에 꺼내고 터미널을 열어요."}
            {ticketKey && (
              <>
                {" "}
                만들면 <span className="font-mono">{ticketKey}</span> 티켓{ticketTitle ? ` "${ticketTitle}"` : ""}에 연결해요.
              </>
            )}
          </DialogDescription>
        </DialogHeader>
        <div className="grid gap-3">
          <Field label="이름">
            <Input autoFocus value={name} placeholder="예: 로그인 화면 고치기" onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && submit()} />
          </Field>
          <Field label="프로젝트">
            <Select value={repo} onValueChange={setRepo}>
              <SelectTrigger className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {repos.map((r) => (
                  <SelectItem key={r.id} value={r.id}>
                    {r.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field label="시작 브랜치">
            <Select value={base} onValueChange={setBase} disabled={!branches}>
              <SelectTrigger className="w-full">
                <SelectValue placeholder="불러오는 중…" />
              </SelectTrigger>
              <SelectContent>
                {branches && branches.remote.length > 0 && (
                  <SelectGroup>
                    <SelectLabel>원격</SelectLabel>
                    {branches.remote.map((b) => (
                      <SelectItem key={b} value={b}>
                        {b}
                        {b === branches.default ? " (기본)" : ""}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                )}
                {branches && (
                  <SelectGroup>
                    <SelectLabel>로컬</SelectLabel>
                    {branches.local.map((b) => (
                      <SelectItem key={b} value={b}>
                        {b}
                        {b === branches.current ? " (지금)" : ""}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                )}
              </SelectContent>
            </Select>
          </Field>
          <Field label="처음 실행할 것">
            <div className="inline-flex w-fit rounded-md border p-0.5">
              {(
                [
                  ["claude", "claude"],
                  ["shell", "터미널"],
                  ["none", "없음"],
                ] as const
              ).map(([v, l]) => (
                <button
                  key={v}
                  className={cn("rounded px-3 py-1 text-xs", start === v ? "bg-accent text-foreground" : "text-muted-foreground hover:text-foreground")}
                  onClick={() => setStart(v)}
                >
                  {l}
                </button>
              ))}
            </div>
          </Field>
          <button className="flex w-fit items-center gap-1 text-xs text-muted-foreground hover:text-foreground" onClick={() => setAdvanced(!advanced)}>
            {advanced ? <CaretDownIcon className="size-3" /> : <CaretRightIcon className="size-3" />} 고급
          </button>
          {advanced && (
            <Field label="브랜치 이름">
              <Input
                value={effectiveBranch}
                onChange={(e) => {
                  setBranchEdited(true);
                  setBranch(e.target.value);
                }}
              />
            </Field>
          )}
          <div className="text-xs text-muted-foreground">
            {effectiveBranch ? (
              taken ? (
                <span className="text-destructive">이미 있는 브랜치예요: {effectiveBranch}</span>
              ) : (
                <>
                  <code className="font-mono text-foreground">{base || "HEAD"}</code>에서 브랜치를 만들어요:{" "}
                  <code className="font-mono text-foreground">{effectiveBranch}</code>
                </>
              )
            ) : (
              "이름을 적으면 브랜치 이름을 만들어요"
            )}
          </div>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            취소
          </Button>
          <Button disabled={!ok} onClick={submit}>
            만들기<EnterHint />
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** 워크트리 그룹 만들기(`add` 워크트리를 넣는다) · 이름과 색 바꾸기(`group`). 색은 크롬 탭 그룹과 같은 아홉 개 */
function WorktreeGroupDialog({ repo, group, add, onClose }: { repo: string; group?: WorktreeGroup; add?: string; onClose: () => void }) {
  const model = useModel();
  const groups = useApp((s) => repoGroups(s.repos, repo));
  const addWt = useApp((s) => (add ? s.worktrees.find((w) => w.path === add) : undefined));
  const [name, setName] = useState(group?.name ?? "");
  const [color, setColor] = useState<string>(() => group?.color ?? nextGroupColor(groups));
  const ok = name.trim().length > 0;
  const submit = () => {
    if (!ok) return;
    if (group) model.editWorktreeGroup(repo, group.id, { name, color });
    else void model.createWorktreeGroup(repo, name, color, add);
    onClose();
  };
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-[380px]">
        <DialogHeader>
          <DialogTitle>{group ? "그룹 이름 · 색 바꾸기" : "새 워크트리 그룹"}</DialogTitle>
          <DialogDescription>
            {group ? "사이드바에 보일 그룹 이름과 색을 바꿔요." : addWt ? `"${worktreeTitle(addWt)}" 워크트리를 넣어 새 그룹을 만들어요.` : "새 그룹을 만들어요."}
          </DialogDescription>
        </DialogHeader>
        <div className="grid gap-3">
          <Field label="이름">
            <Input autoFocus value={name} placeholder="예: 리뷰 대기" onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && submit()} />
          </Field>
          <Field label="색">
            <div className="flex flex-wrap gap-2" role="radiogroup" aria-label="그룹 색">
              {GROUP_COLORS.map((c) => (
                <button
                  key={c}
                  role="radio"
                  aria-checked={color === c}
                  aria-label={GROUP_COLOR_LABEL[c]}
                  title={GROUP_COLOR_LABEL[c]}
                  className="size-6 rounded-full outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  style={{ background: groupColorVar(c), boxShadow: color === c ? `0 0 0 2px var(--background), 0 0 0 4px ${groupColorVar(c)}` : undefined }}
                  onClick={() => setColor(c)}
                />
              ))}
            </div>
          </Field>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            취소
          </Button>
          <Button disabled={!ok} onClick={submit}>
            {group ? "저장" : "만들기"}
            <EnterHint />
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function DeleteWorktreeDialog({ worktree, onClose }: { worktree: WorktreeInfo; onClose: () => void }) {
  const model = useModel();
  const files = useApp((s) => s.status[worktree.path]?.files);
  const dirty = files?.length ?? 0;
  const terminals = useApp((s) => s.layouts[worktree.path]?.tabs.length ?? 0);
  const [force, setForce] = useState(false);
  const [deleteBranch, setDeleteBranch] = useState(true);
  const [forceBranch, setForceBranch] = useState(false);
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-[460px]">
        <DialogHeader>
          <DialogTitle>워크트리 지우기: {worktreeTitle(worktree)}</DialogTitle>
          <DialogDescription className="break-all">
            <code className="font-mono">{worktree.path}</code> 폴더를 지워요.
            {terminals > 0 && <> 이 워크트리의 탭 {terminals}개도 닫아요.</>}
          </DialogDescription>
        </DialogHeader>
        {dirty > 0 && (
          <div className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
            커밋하지 않은 변경이 {dirty}개 있어요. 지우면 사라져요.
            <div className="mt-1 font-mono break-all">
              {files!.slice(0, 5).map((f) => (
                <div key={f.path}>{f.path}</div>
              ))}
              {dirty > 5 && <div>외 {dirty - 5}개</div>}
            </div>
          </div>
        )}
        <label className="flex items-center gap-2 text-sm">
          <Checkbox checked={force} onCheckedChange={(v) => setForce(v === true)} />
          바뀐 파일이 있어도 지우기
        </label>
        <label className="flex items-center gap-2 text-sm">
          <Checkbox checked={deleteBranch} onCheckedChange={(v) => setDeleteBranch(v === true)} />
          브랜치 <code className="font-mono">{worktree.branch}</code>도 지우기
        </label>
        {deleteBranch && (
          <label className="ml-6 flex items-center gap-2 text-sm text-muted-foreground">
            <Checkbox checked={forceBranch} onCheckedChange={(v) => setForceBranch(v === true)} />
            합치지 않은 커밋이 있어도 지우기 (끄면 그런 브랜치는 남겨요)
          </label>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            취소
          </Button>
          <Button
            variant="destructive"
            autoFocus
            disabled={dirty > 0 && !force}
            onClick={() => {
              void model.removeWorktree(worktree, { force, deleteBranch, forceBranch: deleteBranch && forceBranch });
              onClose();
            }}
          >
            지우기
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** ⌘J 한 줄: 어느 호스트의 어느 워크트리인지 */
interface JumpItem {
  model: AppModel;
  w: WorktreeInfo;
  key: string;
  repo: string;
  /** 원격 컴퓨터 이름 (로컬은 "") */
  host: string;
}

/** 모든 호스트의 워크트리 (로컬 먼저). 창을 여는 동안은 그때 목록으로 둔다 */
export function jumpItems(root: AppModel): JumpItem[] {
  return root.models().flatMap((m) => {
    const s = m.get();
    const host = m.hostName(s);
    return s.worktrees.map((w) => ({ model: m, w, key: m.placeKey(w.path), repo: s.repos.find((r) => r.id === w.repo)?.name ?? "", host }));
  });
}

/** ⌘J 목록: 빈 검색이면 지금 곳을 빼고 최근 순서, 아니면 이름·브랜치·프로젝트·컴퓨터 이름으로 거른다 */
export function jumpList(items: JumpItem[], q: string, recent: string[], current: string): JumpItem[] {
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) {
    const rank = (x: JumpItem) => {
      const i = recent.indexOf(x.key);
      return i < 0 ? recent.length : i;
    };
    return items.filter((x) => x.key !== current).sort((a, b) => rank(a) - rank(b));
  }
  return items.filter((x) => {
    const hay = `${worktreeTitle(x.w)} ${x.w.branch ?? ""} ${x.repo} ${x.host}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/** ⌘J: 워크트리 이름, 브랜치, 프로젝트로 찾아 간다 (원격 컴퓨터 것도) */
function JumpPalette({ onClose }: { onClose: () => void }) {
  const root = useModel().root;
  const [items] = useState(() => jumpItems(root));
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  const recent = useApp((s) => s.recent);
  // 빈 검색: 지금 워크트리를 빼고 최근에 고른 순서. Enter 한 번이면 바로 전 워크트리로 돌아간다
  const list = useMemo(() => jumpList(items, q, recent, root.currentPlace()), [items, q, recent, root]);
  const pick = (x?: JumpItem) => {
    if (!x) return;
    x.model.select(x.w.path);
    onClose();
  };
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="top-[20%] translate-y-0 gap-0 p-0 sm:max-w-[520px]" showCloseButton={false}>
        <DialogTitle className="sr-only">워크트리로 가기</DialogTitle>
        <div className="flex items-center gap-2 border-b px-3">
          <MagnifyingGlassIcon className="size-4 text-muted-foreground" />
          <input
            className="h-11 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
            autoFocus
            value={q}
            placeholder={items.some((x) => x.host) ? "이름, 브랜치, 프로젝트, 컴퓨터" : "이름, 브랜치, 프로젝트"}
            onChange={(e) => {
              setQ(e.target.value);
              setSel(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") setSel((s) => Math.min(list.length - 1, s + 1));
              else if (e.key === "ArrowUp") setSel((s) => Math.max(0, s - 1));
              else if (e.key === "Enter") pick(list[sel]);
              else return;
              e.preventDefault();
            }}
          />
        </div>
        <div className="max-h-80 overflow-y-auto p-1 thm-scroll">
          {list.map((x, i) => (
            <div
              key={x.key}
              className={cn("flex cursor-pointer items-baseline justify-between gap-3 rounded-md px-3 py-2", i === sel && "bg-accent")}
              onMouseEnter={() => setSel(i)}
              onClick={() => pick(x)}
            >
              <span className="truncate">{worktreeTitle(x.w)}</span>
              <span className="shrink-0 text-xs text-muted-foreground">
                {x.host && <span className="mr-1 rounded border px-1 text-[10px]">{x.host}</span>}
                {x.repo} · {x.w.branch ?? "(detached)"}
              </span>
            </div>
          ))}
          {list.length === 0 && <div className="px-3 py-6 text-center text-muted-foreground">맞는 워크트리가 없어요</div>}
        </div>
      </DialogContent>
    </Dialog>
  );
}

const MARKDOWN = /\.(md|markdown|mdx)$/i;

/** ⌘⇧O: 지금 워크트리의 Markdown 파일을 이름으로 찾거나, 전체 경로 · file:// 주소로 아무 Markdown 파일이나 연다 */
function MarkdownPalette({ onClose }: { onClose: () => void }) {
  const model = useModel();
  const worktree = useApp((s) => s.active);
  const inWorktree = isWorktreeWorkspace(worktree);
  const [files, setFiles] = useState<string[] | null>(null);
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  useEffect(() => {
    if (!inWorktree) {
      setFiles([]);
      return;
    }
    let alive = true;
    void model.services.host.files.all(worktree).then(
      (r) => alive && setFiles(r.files.filter((f) => MARKDOWN.test(f)).sort((a, b) => a.length - b.length || a.localeCompare(b))),
      (e) => {
        if (alive) setFiles([]);
        model.fail(e);
      },
    );
    return () => {
      alive = false;
    };
  }, [model, worktree, inWorktree]);
  const direct = typedFilePath(q);
  const list = useMemo(
    () => (!files ? [] : q.trim() ? matchFiles(files, q.trim(), 200) : files.slice(0, 200)).filter((f) => f !== direct),
    [files, q, direct],
  );
  const count = (direct ? 1 : 0) + list.length;
  const pick = (f?: string) => {
    if (!f) return;
    model.openDoc({ kind: "file", file: f });
    onClose();
  };
  const pickAt = (i: number) => (direct && i === 0 ? direct : list[i - (direct ? 1 : 0)]);
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="top-[20%] translate-y-0 gap-0 p-0 sm:max-w-[520px]" showCloseButton={false}>
        <DialogTitle className="sr-only">Markdown 열기</DialogTitle>
        <div className="flex items-center gap-2 border-b px-3">
          <MagnifyingGlassIcon className="size-4 text-muted-foreground" />
          <input
            className="h-11 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
            autoFocus
            value={q}
            placeholder="Markdown 파일 이름 또는 전체 경로"
            onChange={(e) => {
              setQ(e.target.value);
              setSel(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") setSel((s) => Math.min(count - 1, s + 1));
              else if (e.key === "ArrowUp") setSel((s) => Math.max(0, s - 1));
              else if (e.key === "Enter") pick(pickAt(sel));
              else return;
              e.preventDefault();
            }}
          />
        </div>
        <div className="max-h-80 overflow-y-auto p-1 thm-scroll">
          {direct && (
            <div
              key={`direct:${direct}`}
              className={cn("flex cursor-pointer items-center gap-2 rounded-md px-3 py-1.5", sel === 0 && "bg-accent")}
              title={direct}
              onMouseEnter={() => setSel(0)}
              onClick={() => pick(direct)}
            >
              <FileTextIcon className="size-4 shrink-0 text-muted-foreground" />
              <span className="shrink-0">{baseName(direct)}</span>
              <span className="min-w-0 flex-1 truncate text-left text-xs text-muted-foreground">{direct}</span>
            </div>
          )}
          {list.map((f, i) => {
            const at = i + (direct ? 1 : 0);
            return (
              <div
                key={f}
                className={cn("flex cursor-pointer items-center gap-2 rounded-md px-3 py-1.5", at === sel && "bg-accent")}
                title={f}
                onMouseEnter={() => setSel(at)}
                onClick={() => pick(f)}
              >
                <FileTextIcon className="size-4 shrink-0 text-muted-foreground" />
                <span className="shrink-0">{baseName(f)}</span>
                <span className="min-w-0 flex-1 truncate text-left text-xs text-muted-foreground [direction:rtl]">{dirName(f)}</span>
              </div>
            );
          })}
          {files && count === 0 && (
            <div className="px-3 py-6 text-center text-muted-foreground">
              {!inWorktree
                ? "Markdown 파일의 전체 경로를 넣어 주세요"
                : q.trim()
                  ? "맞는 Markdown 파일이 없어요. 전체 경로를 넣으면 어디든 열어요"
                  : files.length
                    ? "맞는 Markdown 파일이 없어요"
                    : "이 워크트리에 Markdown 파일이 없어요. 전체 경로를 넣으면 어디든 열어요"}
            </div>
          )}
          {inWorktree && !files && <div className="px-3 py-6 text-center text-muted-foreground">파일 목록을 읽는 중…</div>}
        </div>
      </DialogContent>
    </Dialog>
  );
}

/** "3분 전" 같은 지난 시간 */
function ago(ms: number): string {
  const m = Math.max(0, Math.round((Date.now() - ms) / 60000));
  if (m < 1) return "방금";
  if (m < 60) return `${m}분 전`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h}시간 전`;
  return `${Math.round(h / 24)}일 전`;
}

/** Orca 에 등록한 저장소·워크트리 이름·claude 세션을 골라 가져온다 */
function ImportOrcaDialog({ onClose }: { onClose: () => void }) {
  const model = useModel();
  const worktrees = useApp((s) => s.worktrees);
  const [scan, setScan] = useState<OrcaScan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [repos, setRepos] = useState<Set<string>>(new Set());
  const [names, setNames] = useState(true);
  const [lineage, setLineage] = useState(true);
  // 떠 있는 claude 도 가져올지, 가져온다면 복사본(fork)으로 갈지 옮겨 올지(Orca 쪽은 끈다)
  const [takeRunning, setTakeRunning] = useState(false);
  const [runningMode, setRunningMode] = useState<"fork" | "move">("fork");
  const [sessions, setSessions] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    model.services.host.scanOrca().then(
      (s) => {
        setScan(s);
        setRepos(new Set(s.repos.filter((r) => r.exists && !r.registered).map((r) => r.path)));
      },
      (e) => setError(String(e)),
    );
  }, [model]);

  const named = (scan?.worktrees ?? []).filter((w) => w.name);
  const children = (scan?.worktrees ?? []).filter((w) => w.parent);
  const place = (s: OrcaSession) => {
    if (s.floating) return "플로팅 터미널";
    const w = worktrees.find((x) => x.path === s.worktree);
    const o = scan?.worktrees.find((x) => x.path === s.worktree);
    return w ? worktreeTitle(w) : o?.name || (s.worktree && baseName(s.worktree)) || s.cwd;
  };
  const toggle = (set: Set<string>, v: string, on: boolean) => {
    const next = new Set(set);
    if (on) next.add(v);
    else next.delete(v);
    return next;
  };
  const free = (scan?.sessions ?? []).filter((s) => takeRunning || !s.running);
  const runningCount = (scan?.sessions ?? []).filter((s) => s.running).length;
  const run = async () => {
    if (!scan) return;
    setBusy(true);
    await model.importOrca({
      repos: [...repos],
      names: names ? named.map((w) => ({ path: w.path, name: w.name! })) : [],
      parents: lineage ? children.map((w) => ({ path: w.path, parent: w.parent! })) : [],
      sessions: scan.sessions.filter((s) => sessions.has(s.session_id) && (takeRunning || !s.running)),
      running: runningMode,
    });
    setBusy(false);
    onClose();
  };
  const section = "text-xs font-medium text-muted-foreground";
  const row = "flex items-center gap-2 rounded-md px-2 py-1.5 text-xs hover:bg-accent";

  return (
    <Dialog open onOpenChange={(o) => !o && !busy && onClose()}>
      <DialogContent className="flex max-h-[85vh] flex-col gap-3 sm:max-w-[620px]">
        <DialogHeader>
          <DialogTitle>Orca에서 가져오기</DialogTitle>
          <DialogDescription>Orca에 등록한 프로젝트, 워크트리 이름, 탭의 claude 세션을 골라서 가져와요. Orca 쪽은 바꾸지 않아요.</DialogDescription>
        </DialogHeader>
        {error ? (
          <p className="text-sm text-destructive">{error}</p>
        ) : !scan ? (
          <p className="text-sm text-muted-foreground">Orca 데이터를 읽는 중…</p>
        ) : (
          <div className="-mx-1 flex min-h-0 flex-col gap-3 overflow-y-auto px-1 thm-scroll">
            <div className="flex flex-col gap-0.5">
              <div className={section}>프로젝트 {scan.repos.length}</div>
              {scan.repos.map((r) => (
                <label key={r.path} className={cn(row, (!r.exists || r.registered) && "opacity-60")}>
                  <Checkbox
                    checked={r.registered || repos.has(r.path)}
                    disabled={!r.exists || r.registered}
                    onCheckedChange={(v) => setRepos((s) => toggle(s, r.path, v === true))}
                  />
                  <span className="font-medium">{r.name}</span>
                  <span className="min-w-0 flex-1 truncate text-muted-foreground">{r.path}</span>
                  {r.registered && <span className="text-muted-foreground">이미 있음</span>}
                  {!r.exists && <span className="text-muted-foreground">폴더 없음</span>}
                </label>
              ))}
            </div>
            {named.length > 0 && (
              <label className={row}>
                <Checkbox checked={names} onCheckedChange={(v) => setNames(v === true)} />
                <span>
                  워크트리 이름 {named.length}개 가져오기 <span className="text-muted-foreground">thuminal에서 이름을 붙이지 않은 워크트리만 가져와요. Orca 메모는 아직 넣을 자리가 없어서 가져오지 않아요.</span>
                </span>
              </label>
            )}
            {children.length > 0 && (
              <label className={row}>
                <Checkbox checked={lineage} onCheckedChange={(v) => setLineage(v === true)} />
                <span>
                  하위 워크트리 관계 {children.length}개 가져오기 <span className="text-muted-foreground">thuminal에서 부모를 정하지 않은 워크트리만 가져와요. 사이드바에서 부모 워크트리 밑에 들여 써서 보여요.</span>
                </span>
              </label>
            )}
            <div className="flex flex-col gap-0.5">
              <div className="flex items-center">
                <span className={cn(section, "flex-1")}>claude 세션 {scan.sessions.length} <span className="font-normal">고른 세션은 새 탭에서 claude --resume으로 이어져요</span></span>
                <Button
                  variant="ghost"
                  size="xs"
                  disabled={free.length === 0}
                  onClick={() => setSessions((s) => (s.size === free.length ? new Set() : new Set(free.map((x) => x.session_id))))}
                >
                  {free.length > 0 && sessions.size === free.length ? "모두 풀기" : "모두 고르기"}
                </Button>
              </div>
              {scan.sessions.map((x) => {
                return (
                  <label
                    key={x.session_id}
                    className={cn(row, x.running && !takeRunning && "opacity-60")}
                    title={x.running && !takeRunning ? "Orca 등에서 이 세션으로 claude가 지금 실행 중이에요. 아래 \"실행 중인 claude도 가져오기\"를 켜면 고를 수 있어요" : undefined}
                  >
                    <Checkbox
                      checked={sessions.has(x.session_id)}
                      disabled={x.running && !takeRunning}
                      onCheckedChange={(v) => setSessions((s) => toggle(s, x.session_id, v === true))}
                    />
                    <span className="min-w-0 flex-1 truncate">{x.title || x.session_id}</span>
                    {x.running && <span className="shrink-0 rounded bg-amber-500/15 px-1 text-amber-600 dark:text-amber-400">실행 중</span>}
                    <span className="max-w-44 shrink-0 truncate text-muted-foreground">{place(x)}</span>
                    <span className="w-14 shrink-0 text-right text-muted-foreground tabular-nums">{ago(x.updated_at)}</span>
                  </label>
                );
              })}
            </div>
            {runningCount > 0 && (
              <div className="flex flex-col gap-2 rounded-md bg-amber-500/10 px-3 py-2 text-xs">
                <label className="flex items-center gap-2">
                  <Checkbox
                    checked={takeRunning}
                    onCheckedChange={(v) => {
                      setTakeRunning(v === true);
                      if (v !== true) setSessions((s) => new Set([...s].filter((id) => !scan.sessions.find((x) => x.session_id === id)?.running)));
                    }}
                  />
                  <span>
                    실행 중인 claude도 가져오기 <span className="text-muted-foreground">"실행 중" 세션이 {runningCount}개 있어요. 이 대화를 하는 claude도 들어 있을 수 있어요.</span>
                  </span>
                </label>
                {takeRunning && (
                  <div className="ml-6 flex flex-col gap-1.5">
                    <label className="flex items-start gap-2">
                      <input type="radio" className="mt-0.5" checked={runningMode === "fork"} onChange={() => setRunningMode("fork")} />
                      <span>
                        복사본으로 이어 가기: <span className="text-muted-foreground">대화 기록을 복사한 새 세션으로 열어요 (claude --fork-session). Orca 쪽 claude는 그대로 돌고, 이제부터 두 대화가 따로 진행돼요.</span>
                      </span>
                    </label>
                    <label className="flex items-start gap-2">
                      <input type="radio" className="mt-0.5" checked={runningMode === "move"} onChange={() => setRunningMode("move")} />
                      <span>
                        옮겨 오기: <span className="text-muted-foreground">Orca 쪽 claude를 끝내고 같은 세션을 이어서 열어요. 기록은 남지만 하던 일이 있으면 멈춰요.</span>
                      </span>
                    </label>
                  </div>
                )}
                {!takeRunning && <span className="text-amber-700 dark:text-amber-300">켜지 않으면 "실행 중" 세션은 고를 수 없어요. 두 claude가 한 세션을 같이 쓰지 않게 하려는 거예요.</span>}
              </div>
            )}
          </div>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose} disabled={busy}>
            취소
          </Button>
          <Button disabled={!scan || busy || (repos.size === 0 && sessions.size === 0 && !(names && named.length) && !(lineage && children.length))} onClick={() => void run()}>
            {busy ? "가져오는 중…" : `가져오기 (프로젝트 ${repos.size} · 세션 ${sessions.size})`}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
