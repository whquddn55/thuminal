// 설정 창: 왼쪽 칸 목록, 오른쪽 그 칸 내용. 칸은 테마, 글꼴, 단축키, 에이전트, 알림, 원격 접속(이 컴퓨터), 원격 컴퓨터(다른 컴퓨터 데몬 등록),
// 클립보드(컴퓨터끼리 공유), 권한(OS 권한 확인), 정보(버전 · 업데이트 확인). 내용은 "이름 · 설명 | 조작" 줄(Row)을 묶음(Group)으로 늘어놓는다.
// 누르면 바로 적용된다 (따로 저장 단추가 없다).

import {
  BarbellIcon,
  BellIcon,
  BroadcastIcon,
  CheckIcon,
  ClipboardTextIcon,
  CopyIcon,
  DesktopIcon,
  InfoIcon,
  KeyboardIcon,
  MagnifyingGlassIcon,
  PaletteIcon,
  RobotIcon,
  ShieldCheckIcon,
  TextAaIcon,
} from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import { renderSVG } from "uqr";

import { CLAUDE_PROFILES_PROTOCOL_MINOR, CLAUDE_PROFILE_MODELS_PROTOCOL_MINOR, DEFAULT_GROUP, FILES_PROTOCOL_MINOR, SCREEN_LOCK_PROTOCOL_MINOR, SCREEN_PROTOCOL_MINOR, APP_UPDATE_PROTOCOL_MINOR, VIRTUAL_SCREEN_PROTOCOL_MINOR } from "@thuminal/term-core";
import type { AgentSettings, AgentSettingsState, AppUpdate, ClaudeProfile, ClaudeProfileModel, ClipboardApi, RemoteApi, RemoteHost, RemoteHostsApi, RemoteStatus, ScreenLock, ScreenStatus, TailnetHost, UpdatesApi, VirtualScreen } from "@thuminal/term-core";
import { type TerminalTheme, themes } from "@thuminal/themes";

import { Dialog, DialogContent, DialogDescription, DialogTitle } from "./components/ui/dialog";
import { Switch } from "./components/ui/switch";
import { bytes } from "./clipboard/clips";
import { normalizeGroups } from "./groups";
import { previewIdleScreen } from "./gym/idle";
import { clearLock, setLockPassword, useIdleLock } from "./gym/lock";
import { PermissionsSection } from "./Permissions";
import { setDefaultAgentView, useDefaultAgentView } from "./chat/chat-state";
import { IDLE_MINUTES_MAX, IDLE_MINUTES_MIN, setIdleScreenSettings, useIdleScreenSettings } from "./gym/settings";
import { cn } from "./lib/utils";
import { IS_MAC, keyLabel } from "./platform";
import {
  clearShortcut,
  comboOf,
  isCustomized,
  keysOf,
  ownerOf,
  resetAllShortcuts,
  resetShortcut,
  SHORTCUT_ACTIONS,
  type ShortcutGroup,
  setRecordingShortcut,
  setShortcut,
  shortcutLabel,
  useShortcutOverrides,
} from "./shortcuts";
import { canOpenScreen, canUpdateHost, canWake, updateBusy, type SettingsSection, useApp, useModel, validProfileAlias, validProfileName } from "./store";
import { hostUpdateLabel } from "./update-copy";
import { newer } from "./version";
import { DEFAULT_TERMINAL_FONT, FONT_SIZE_MAX, FONT_SIZE_MIN, fontStack } from "./terminal-font";
import { currentTheme } from "./theme";

function Segmented<T extends string>({ value, options, onChange }: { value: T; options: [T, string][]; onChange: (v: T) => void }) {
  return (
    <div className="inline-flex rounded-md border p-0.5">
      {options.map(([v, l]) => (
        <button key={v} className={cn("rounded px-3 py-1 text-xs", value === v ? "bg-accent text-foreground" : "text-muted-foreground hover:text-foreground")} onClick={() => onChange(v)}>
          {l}
        </button>
      ))}
    </div>
  );
}

/** 테마로 그린 작은 터미널 (실제 엔진이 아니라 같은 색으로 흉내 낸 글) */
function Preview({ theme }: { theme: TerminalTheme }) {
  const p = theme.palette;
  return (
    <div className="overflow-hidden rounded-lg border font-mono text-xs leading-[1.6]" style={{ background: theme.background, color: theme.foreground }}>
      <div className="px-3 py-2.5">
        <div>
          <span style={{ color: p[2] }}>➜</span> <span style={{ color: p[6] }}>~/thuminal</span> <span style={{ color: p[4] }}>git:(</span>
          <span style={{ color: p[1] }}>main</span>
          <span style={{ color: p[4] }}>)</span> <span style={{ color: p[3] }}>✗</span> claude
        </div>
        <div style={{ color: p[8] }}>⏺ 파일 3개를 고쳤어요</div>
        <div>
          <span style={{ color: p[2] }}>+ 더한 줄</span> <span style={{ color: p[1] }}>- 지운 줄</span> <span style={{ color: p[5] }}>const</span>{" "}
          <span style={{ color: p[4] }}>split</span> = <span style={{ color: p[3] }}>"right"</span>
        </div>
        <div>
          <span style={{ background: theme.selectionBackground, color: theme.selectionForeground }}>고른 글자</span>{" "}
          <span style={{ background: theme.cursor, color: theme.cursorText }}>█</span>
        </div>
      </div>
      <div className="grid grid-cols-8">
        {p.map((c, i) => (
          <span key={i} className="h-4" style={{ background: c }} title={`${i} ${c}`} />
        ))}
      </div>
    </div>
  );
}

function ThemeList({ scheme, selected, onPick }: { scheme: "dark" | "light"; selected: string; onPick: (id: string) => void }) {
  const [q, setQ] = useState("");
  const list = themes.filter((t) => t.scheme === scheme && t.name.toLowerCase().includes(q.toLowerCase()));
  return (
    <div className="flex h-80 flex-col rounded-md border">
      <div className="flex items-center gap-2 border-b px-2.5">
        <MagnifyingGlassIcon className="size-3.5 text-muted-foreground" />
        <input className="h-8 flex-1 bg-transparent text-xs outline-none placeholder:text-muted-foreground" placeholder="테마 찾기" value={q} onChange={(e) => setQ(e.target.value)} />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto p-1 thm-scroll">
        {list.map((t) => (
          <button
            key={t.id}
            className={cn("flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs hover:bg-accent", t.id === selected && "bg-accent")}
            onClick={() => onPick(t.id)}
          >
            <span className="flex h-4 w-8 shrink-0 overflow-hidden rounded-sm border" style={{ background: t.background }}>
              {[1, 2, 4, 5].map((i) => (
                <span key={i} className="mt-auto h-1.5 flex-1" style={{ background: t.palette[i] }} />
              ))}
            </span>
            <span className="flex-1 truncate">{t.name}</span>
            {t.id === selected && <CheckIcon className="size-3.5" />}
          </button>
        ))}
      </div>
    </div>
  );
}

const Code = ({ children }: { children: React.ReactNode }) => <code className="rounded bg-muted px-1 font-mono text-[0.92em]">{children}</code>;

/** 설정 묶음: 작은 제목 밑에 줄(Row)들을 가는 선으로 나눠 늘어놓는다. note 는 묶음 밑에 붙는 설명 */
export function Group({ title, note, children }: { title?: string; note?: React.ReactNode; children: React.ReactNode }) {
  return (
    <section className="flex flex-col">
      {title && <h3 className="pb-1.5 text-xs font-medium text-muted-foreground">{title}</h3>}
      <div className="flex flex-col divide-y border-y">{children}</div>
      {note && <div className="pt-2 text-xs leading-relaxed text-muted-foreground">{note}</div>}
    </section>
  );
}

/** 설정 한 줄: 왼쪽 이름 · 설명, 오른쪽 조작 */
export function Row({ title, desc, children, className }: { title: React.ReactNode; desc?: React.ReactNode; children?: React.ReactNode; className?: string }) {
  return (
    <div className={cn("flex min-h-11 items-center gap-6 py-2", className)}>
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="text-sm">{title}</div>
        {desc && <div className="text-xs leading-relaxed text-muted-foreground">{desc}</div>}
      </div>
      {children !== undefined && <div className="flex shrink-0 items-center gap-2">{children}</div>}
    </div>
  );
}

export function Toggle({ checked, onChange, title, children, disabled }: { checked: boolean; onChange: (v: boolean) => void; title: React.ReactNode; children?: React.ReactNode; disabled?: boolean }) {
  return (
    <label className={cn("block cursor-pointer", disabled && "pointer-events-none opacity-50")}>
      <Row title={title} desc={children}>
        <Switch checked={checked} onCheckedChange={onChange} disabled={disabled} />
      </Row>
    </label>
  );
}

const input = "h-7 rounded border bg-background px-2 text-xs outline-none focus:border-ring";
export const button = "h-7 rounded-md border px-2.5 text-xs hover:bg-accent disabled:opacity-50";

export function ThemeSection() {
  const model = useModel();
  const theme = useApp((s) => s.theme);
  const systemDark = useApp((s) => s.systemDark);
  const now = currentTheme(theme, systemDark);
  const [editing, setEditing] = useState<"dark" | "light">(now.scheme);
  const picked = themes.find((t) => t.id === theme[editing]) ?? now;
  return (
    <>
      <Group>
        <Row title="모양">
          <Segmented
            value={theme.mode}
            options={[
              ["system", "시스템 따라"],
              ["dark", "다크"],
              ["light", "라이트"],
            ]}
            onChange={(mode) => model.setTheme({ mode })}
          />
        </Row>
        <Toggle checked={theme.matchTerminal} onChange={(v) => model.setTheme({ matchTerminal: v })} title="화면 색도 터미널 테마에 맞추기">
          사이드바와 탭 줄 색을 터미널 테마에서 가져와요.
        </Toggle>
      </Group>
      <section className="flex flex-col gap-2">
        <div className="flex items-center gap-3">
          <h3 className="flex-1 text-xs font-medium text-muted-foreground">터미널 테마</h3>
          <Segmented
            value={editing}
            options={[
              ["dark", "다크일 때"],
              ["light", "라이트일 때"],
            ]}
            onChange={setEditing}
          />
        </div>
        <div className="grid gap-4 sm:grid-cols-[1fr_1.15fr]">
          <ThemeList scheme={editing} selected={theme[editing]} onPick={(id) => model.setTheme({ [editing]: id })} />
          {/* 폰에서는 옆에 둘 자리가 없어 미리 보기를 목록 위에 둔다 */}
          <div className="order-first flex min-w-0 flex-col gap-2 sm:order-none">
            <Preview theme={picked} />
            <div className="text-xs text-muted-foreground">
              <span className="text-foreground">{picked.name}</span>
              {picked.id !== now.id && ` · 지금은 ${now.scheme === "dark" ? "다크" : "라이트"} 모양이라 ${now.name}을 써요`}
            </div>
          </div>
        </div>
      </section>
    </>
  );
}

const FONT_SUGGESTIONS = ["SF Mono", "MesloLGLDZ Nerd Font Mono", "Menlo", "JetBrains Mono", "D2Coding", "Fira Code"];
const WEIGHTS: [number, string][] = [
  [300, "300 가늘게"],
  [400, "400 보통"],
  [500, "500 중간"],
  [600, "600"],
  [700, "700 굵게"],
  [800, "800"],
];

/** 터미널 글꼴 (이 앱에 남는다). 데스크톱 · 웹 · 폰 터미널이 같이 바뀐다 (폰은 글자 크기만 폰 화면 값을 쓴다) */
/**
 * 터미널 글꼴. 폰은 글자 크기를 따로 두므로(`size`) 크기 줄을 그 값으로 바꾸고 단축키 안내를 뺀다
 */
export function FontSection({ size }: { size?: { value: number; min: number; max: number; set: (n: number) => void } } = {}) {
  const model = useModel();
  const font = useApp((s) => s.terminalFont);
  const zoom = useApp((s) => s.zoom);
  const [family, setFamily] = useState(font.family);
  useEffect(() => setFamily(font.family), [font.family]);
  const apply = (patch: Parameters<typeof model.setTerminalFont>[0]) => void model.setTerminalFont(patch).catch(model.fail);
  const theme = currentTheme(useApp((s) => s.theme), useApp((s) => s.systemDark));
  const isDefault =
    font.family === DEFAULT_TERMINAL_FONT.family && font.size === DEFAULT_TERMINAL_FONT.size && font.weight === DEFAULT_TERMINAL_FONT.weight && font.weightBold === DEFAULT_TERMINAL_FONT.weightBold;
  const weightSelect = (value: number, set: (w: number) => void) => (
    <select className={input} value={value} onChange={(e) => set(Number(e.target.value))}>
      {WEIGHTS.map(([w, l]) => (
        <option key={w} value={w}>
          {l}
        </option>
      ))}
    </select>
  );
  return (
    <>
      <div
        className="overflow-hidden rounded-md border px-4 py-3 leading-[1.3] whitespace-pre"
        style={{ background: theme.background, color: theme.foreground, fontFamily: fontStack(font.family), fontSize: font.size, fontWeight: font.weight }}
      >
        {"❯ claude --resume 90e31298\n"}
        <span style={{ fontWeight: font.weightBold }}>{"● 굵은 글자: 스크롤이 굼뜨던 원인을 찾았어요\n"}</span>
        {"  fn readable(&self, wait_ms: i32) -> bool { 0O 1lI }\n"}
        {"  한글과 English가 섞인 줄 ─── │ ✔ ↻"}
      </div>
      <Group
        note={
          <>
            {IS_MAC ? "SF Mono는 macOS에 들어 있어요." : "SF Mono는 macOS 글꼴이라 이 컴퓨터에서는 기본 고정폭 글꼴로 보여요."} 다른 글꼴은 설치된 이름을 그대로 적어 주세요. 그 글꼴에 없는 글자(프롬프트 아이콘 등)는{" "}
            <Code>MesloLGLDZ Nerd Font Mono</Code>로 채워요.
          </>
        }
      >
        <Row title="글꼴">
          <input
            className={cn(input, "w-60 font-mono")}
            value={family}
            list="thm-font-suggestions"
            onChange={(e) => setFamily(e.target.value)}
            onBlur={() => family.trim() && family !== font.family && apply({ family: family.trim() })}
            onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
          />
          <datalist id="thm-font-suggestions">
            {FONT_SUGGESTIONS.map((f) => (
              <option key={f} value={f} />
            ))}
          </datalist>
        </Row>
        {size ? (
          <Row title="크기" desc="이 폰 터미널의 글자 크기예요. 터미널 화면 메뉴에서도 바꿔요.">
            <input
              className={cn(input, "w-16 font-mono")}
              type="number"
              min={size.min}
              max={size.max}
              value={size.value}
              onChange={(e) => Number(e.target.value) && size.set(Math.min(size.max, Math.max(size.min, Number(e.target.value))))}
            />
          </Row>
        ) : (
          <Row
            title="크기"
            desc={
              <>
                터미널에서 <Code>{shortcutLabel("zoomIn")}</Code> <Code>{shortcutLabel("zoomOut")}</Code>로 잠시 키우고 줄이고, <Code>{shortcutLabel("zoomReset")}</Code>로 되돌려요.
                {zoom.terminal !== 0 && ` 지금 ${zoom.terminal > 0 ? "+" : ""}${zoom.terminal}px (${font.size + zoom.terminal}px).`}
              </>
            }
          >
            <input
              className={cn(input, "w-16 font-mono")}
              type="number"
              min={FONT_SIZE_MIN}
              max={FONT_SIZE_MAX}
              value={font.size}
              onChange={(e) => Number(e.target.value) && apply({ size: Number(e.target.value) })}
            />
          </Row>
        )}
        <Row title="굵기">{weightSelect(font.weight, (weight) => apply({ weight }))}</Row>
        <Row title="굵은 글자 굵기">{weightSelect(font.weightBold, (weightBold) => apply({ weightBold }))}</Row>
        <Row title="기본값" desc="SF Mono 14px · 굵기 500 (Orca와 같아요)">
          <button className={button} disabled={isDefault} onClick={() => apply({ ...DEFAULT_TERMINAL_FONT })}>
            되돌리기
          </button>
        </Row>
      </Group>
      {!size && zoom.ui !== 1 && <p className="text-xs text-muted-foreground">지금 앱 화면 배율은 {Math.round(zoom.ui * 100)}%예요. 터미널 밖에서 {shortcutLabel("zoomReset")}을 누르면 되돌아가요.</p>}
    </>
  );
}

/** 에이전트 설정. 데몬이 들고 있어 앱을 꺼도 CLI·셸에서 띄우는 claude 에 그대로 쓰인다 */
function AgentSection() {
  const model = useModel();
  const host = model.services.host;
  const [state, setState] = useState<AgentSettingsState | null>(null);
  const [oldDaemon, setOldDaemon] = useState(false);
  const [oldProfiles, setOldProfiles] = useState(false);
  const [oldProfileModels, setOldProfileModels] = useState(true);
  const agentView = useDefaultAgentView();
  useEffect(() => {
    void host.getAgentSettings().then(setState, model.fail);
    void host.daemon().then((d) => {
      const minor = d.protocol?.[1] ?? 0;
      setOldDaemon(minor < FILES_PROTOCOL_MINOR);
      setOldProfiles(minor < CLAUDE_PROFILES_PROTOCOL_MINOR);
      setOldProfileModels(minor < CLAUDE_PROFILE_MODELS_PROTOCOL_MINOR);
    }, () => undefined);
  }, [host, model]);
  if (!state) return null;
  const { settings, skills } = state;
  const change = (next: AgentSettings) => {
    setState({ settings: next, skills });
    void host.setAgentSettings(next).then(
      (saved) => {
        setState(saved);
        model.refreshAgents();
      },
      model.fail,
    );
  };
  const disabled = settings.claude.disabled_skills ?? [];
  const setSkill = (name: string, on: boolean) =>
    change({ ...settings, claude: { ...settings.claude, disabled_skills: on ? disabled.filter((n) => n !== name) : [...disabled, name] } });
  const profiles = settings.profiles ?? [];
  const setProfiles = (next: ClaudeProfile[]) => change({ ...settings, profiles: next });
  const updateProfile = (i: number, patch: Partial<ClaudeProfile>) => setProfiles(profiles.map((p, j) => (j === i ? { ...p, ...patch } : p)));
  const addProfile = () => {
    let n = 1;
    while (profiles.some((p) => p.name === `profile${n}`)) n += 1;
    setProfiles([...profiles, blankProfile(`profile${n}`)]);
  };
  const removeProfile = (i: number) => setProfiles(profiles.filter((_, j) => j !== i));
  return (
    <>
      <Group title="화면">
        <Toggle checked={agentView === "chat"} onChange={(v) => setDefaultAgentView(v ? "chat" : "terminal")} title="대화로 보기">
          claude 칸을 터미널 화면 대신 메시지와 도구 줄로 그려요. 칸의 [원본] 단추나 {shortcutLabel("toggleAgentView")}로 터미널 화면과 오가요. 팀원은 원본으로 열리고, 팀원 팝업의 [대화] 단추로 그 팀원만 대화로 볼 수 있어요. 이 창의 설정이에요.
        </Toggle>
      </Group>
      <Group title="claude">
        <Toggle checked={settings.claude.skip_permissions} onChange={(v) => change({ ...settings, claude: { ...settings.claude, skip_permissions: v } })} title="권한 확인 없이 실행">
          <Code>--dangerously-skip-permissions</Code>를 붙여요. 파일 수정이나 명령 실행을 묻지 않아요.
        </Toggle>
        <Toggle checked={settings.claude.teams} onChange={(v) => change({ ...settings, claude: { ...settings.claude, teams: v } })} title="에이전트 팀">
          팀을 만들라고 시키면 팀원 claude를 실행해요. 리더 칸의 [팀원 N]을 누르면 팀원 터미널을 볼 수 있어요.
        </Toggle>
        <Toggle checked={settings.claude.structured !== false} onChange={(v) => change({ ...settings, claude: { ...settings.claude, structured: v } })} title="구조화 채팅">
          claude 칸을 터미널 TUI 대신 stream-json 구조화 세션으로 띄워요. 토큰이 오는 대로 실시간으로 그리고, 권한 · 질문 · 모델 · 사용량을 카드와 상태 줄로 다뤄요. 끄면 지금처럼 터미널 TUI 로 돌고 기록을 읽어 대화를 그려요. 이 설정을 지원하지 않는 옛 데몬은 그대로 터미널 TUI 로 돌아요.
        </Toggle>
      </Group>
      {!oldProfiles && (
        <Group
          title="claude 프로파일"
          note="별칭 명령(필수)으로 띄워요. 새 탭 메뉴에도 별칭이 보이고, 설정 폴더는 `~/.claude` 하나를 같이 써요."
        >
          {profiles.map((p, i) => (
            <ProfileCard
              key={`${i}:${p.name}`}
              profile={p}
              others={profiles.filter((_, j) => j !== i)}
              canFetchModels={!oldProfileModels && typeof host.claudeProfileModels === "function"}
              onFetchModels={() => host.claudeProfileModels!(p)}
              onChange={(patch) => updateProfile(i, patch)}
              onRemove={() => removeProfile(i)}
            />
          ))}
          <div className="flex items-center gap-2 py-1">
            <button className={button} onClick={addProfile}>
              프로파일 추가
            </button>
            <span className="text-xs text-muted-foreground">
              예: 이름 <Code>go</Code>, 별칭 <Code>qgo</Code> 또는 <Code>ocgo</Code>, base URL <Code>https://opencode.ai/inference/go/anthropic</Code>, 토큰 파일 <Code>~/.config/ocgo/api-key</Code>
            </span>
          </div>
        </Group>
      )}
      <Group title="thuminal 스킬" note="바꾸면 다음에 실행하는 claude부터 적용돼요. 이미 열린 셸에서 치는 claude도 마찬가지예요.">
        {skills.length === 0 ? (
          <Row title={<span className="text-muted-foreground">{oldDaemon ? "데몬이 이전 버전이라 고를 수 없어요. 데몬을 다시 시작하면 여기서 골라요." : "플러그인에 스킬이 없어요."}</span>} />
        ) : (
          skills.map((k) => (
            <Toggle key={k.name} checked={!disabled.includes(k.name)} onChange={(v) => setSkill(k.name, v)} title={<span className="font-mono text-xs">thuminal:{k.name}</span>}>
              <span className="line-clamp-2" title={k.description}>
                {k.description}
              </span>
            </Toggle>
          ))
        )}
      </Group>
    </>
  );
}

function blankProfile(name: string): ClaudeProfile {
  return {
    name,
    label: "",
    alias: name,
    base_url: "",
    model: "",
    auth_token: "",
    auth_token_file: "",
    statusline: "",
    models_url: "",
    usage_url: "",
    models: [],
    env: {},
    args: [],
  };
}

function envText(env: Record<string, string>): string {
  return Object.entries(env ?? {})
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
}

function parseEnv(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const i = trimmed.indexOf("=");
    if (i <= 0) continue;
    out[trimmed.slice(0, i).trim()] = trimmed.slice(i + 1);
  }
  return out;
}

function argsText(args: string[]): string {
  return (args ?? []).join("\n");
}

function parseArgs(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
}

/** claude 프로파일 하나 편집. 글자 칸은 포커스를 잃을 때 저장한다 (타자마다 데몬을 부르지 않게) */
function ProfileCard({
  profile,
  others,
  canFetchModels,
  onFetchModels,
  onChange,
  onRemove,
}: {
  profile: ClaudeProfile;
  others: ClaudeProfile[];
  canFetchModels: boolean;
  onFetchModels: () => Promise<ClaudeProfileModel[]>;
  onChange: (patch: Partial<ClaudeProfile>) => void;
  onRemove: () => void;
}) {
  const [fetching, setFetching] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const models = profile.models ?? [];
  const fetchModels = async () => {
    setFetching(true);
    setFetchError(null);
    try {
      const list = await onFetchModels();
      onChange({ models: list, ...(profile.model.trim() || !list.length ? {} : { model: list[0].id }) });
    } catch (e) {
      setFetchError(e instanceof Error ? e.message : String(e));
    } finally {
      setFetching(false);
    }
  };
  const nameOk = validProfileName(profile.name);
  const alias = profile.alias.trim();
  const aliasOk = validProfileAlias(alias) && !others.some((p) => p.alias.trim() === alias);
  const field = (label: string, key: keyof ClaudeProfile, placeholder: string, mono = true) => (
    <label className="flex min-w-0 flex-col gap-1 text-xs">
      <span className="text-muted-foreground">{label}</span>
      <input
        className={cn(input, mono && "font-mono")}
        defaultValue={String(profile[key] ?? "")}
        placeholder={placeholder}
        spellCheck={false}
        onBlur={(e) => {
          if (e.target.value !== String(profile[key] ?? "")) onChange({ [key]: e.target.value });
        }}
        onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
      />
    </label>
  );
  return (
    <div className="flex flex-col gap-2 rounded-lg border p-3">
      <div className="flex items-center gap-2">
        <span className="shrink-0 text-xs text-muted-foreground">프로파일 이름</span>
        <input
          className={cn(input, "w-36 font-mono", !nameOk && "border-destructive")}
          defaultValue={profile.name}
          placeholder="go"
          spellCheck={false}
          onBlur={(e) => {
            const name = e.target.value.trim();
            if (name !== profile.name) onChange({ name });
          }}
          onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
        />
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground">{alias ? `명령: ${alias}` : ""}</span>
        <span className="truncate text-xs text-muted-foreground">
          {!nameOk ? "이름은 영문·숫자·-·_ 로 32자까지" : others.some((p) => p.name === profile.name) ? "같은 이름이 이미 있어요" : ""}
        </span>
        <button className={button} onClick={onRemove}>
          삭제
        </button>
      </div>
      <div className="grid grid-cols-2 gap-2">
        {field("표시 이름", "label", "새 탭 메뉴에 보일 이름", false)}
        {field("별칭 명령 (필수)", "alias", "qlaude")}
        {field("base URL", "base_url", "https://… (ANTHROPIC_BASE_URL)", true)}
        {field("모델", "model", "모델 id (비우면 그대로)", true)}
        {field("API 토큰", "auth_token", "비우면 토큰 파일을 읽음", true)}
        {field("토큰 파일", "auth_token_file", "예: ~/.config/ocgo/api-key (토큰 비웠을 때)", true)}
        {field("상태줄 명령", "statusline", "비우면 ~/.claude/settings.json", true)}
        {field("모델 목록 URL (선택)", "models_url", "비우면 base URL 에서 추측", true)}
        {field("사용량 조회 URL (선택)", "usage_url", "비우면 OpenCode Go 를 추측", true)}
      </div>
      {!aliasOk && <p className="text-xs text-destructive">별칭 명령은 필수예요. 글자나 밑줄로 시작하고 claude · agy 가 아니면서 다른 프로파일과 겹치면 안 돼요.</p>}
      <div className="flex flex-wrap items-center gap-2">
        <button className={button} disabled={!canFetchModels || fetching} onClick={fetchModels}>
          {fetching ? "모델 불러오는 중…" : "모델 불러오기"}
        </button>
        {models.length > 0 && (
          <button className={button} onClick={() => onChange({ models: [] })}>
            목록 지우기
          </button>
        )}
        <span className="min-w-0 flex-1 text-xs text-muted-foreground">
          {!canFetchModels
            ? "데몬을 다시 시작하면 공급자 모델 목록을 불러올 수 있어요."
            : models.length > 0
              ? `모델 ${models.length}개. /model 에 기본 4종 대신 이 목록이 보여요`
              : "모델 목록을 불러오면 /model 에 기본 Fable·Opus·Sonnet·Haiku 대신 그 모델들만 보여요"}
        </span>
      </div>
      {fetchError && <p className="text-xs text-destructive">모델 목록을 불러오지 못했어요: {fetchError}</p>}
      {models.length > 0 && (
        <details className="text-xs">
          <summary className="cursor-pointer text-muted-foreground">불러온 모델 {models.length}개 보기</summary>
          <ul className="mt-1 max-h-36 overflow-y-auto rounded border p-1 font-mono text-2xs thm-scroll">
            {models.map((m) => (
              <li key={m.id} className="truncate" title={m.description || m.name || m.id}>
                {m.name || m.id}
                <span className="text-muted-foreground"> ({m.id})</span>
              </li>
            ))}
          </ul>
        </details>
      )}
      <div className="grid grid-cols-2 gap-2">
        <label className="flex flex-col gap-1 text-xs">
          <span className="text-muted-foreground">추가 인자 (한 줄에 하나)</span>
          <textarea
            className={cn(input, "h-auto min-h-14 resize-y py-1 font-mono leading-5")}
            defaultValue={argsText(profile.args)}
            placeholder={"--mcp-config /path/mcp.json\n--disallowedTools WebSearch"}
            spellCheck={false}
            onBlur={(e) => {
              const next = parseArgs(e.target.value);
              if (JSON.stringify(next) !== JSON.stringify(profile.args ?? [])) onChange({ args: next });
            }}
          />
        </label>
        <label className="flex flex-col gap-1 text-xs">
          <span className="text-muted-foreground">환경 변수 (KEY=VALUE, 한 줄에 하나)</span>
          <textarea
            className={cn(input, "h-auto min-h-14 resize-y py-1 font-mono leading-5")}
            defaultValue={envText(profile.env)}
            placeholder={"CLAUDE_CODE_MAX_CONTEXT_TOKENS=470000"}
            spellCheck={false}
            onBlur={(e) => {
              const next = parseEnv(e.target.value);
              if (JSON.stringify(next) !== JSON.stringify(profile.env ?? {})) onChange({ env: next });
            }}
          />
        </label>
      </div>
    </div>
  );
}

const SHORTCUT_GROUPS: ShortcutGroup[] = ["화면", "탭 · 칸", "글자 크기"];

/** 단축키 (이 앱에 남는다). [변경] 을 누르고 새 키를 누르면 바뀐다. 같은 키를 쓰던 동작에서는 그 키가 빠진다 */
function ShortcutsSection() {
  useShortcutOverrides();
  const [recording, setRecording] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  useEffect(() => {
    if (!recording) return;
    setRecordingShortcut(true);
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") return setRecording(null);
      const c = comboOf(e);
      if (!c) return;
      // 수정키 없이 누르는 키는 글자 입력과 겹친다
      if (!/[⌃⌥⌘]/.test(c.mods)) return setMessage(IS_MAC ? "⌘ ⌃ ⌥ 중 하나와 같이 눌러 주세요." : "Ctrl이나 Alt와 같이 눌러 주세요.");
      const action = SHORTCUT_ACTIONS.find((a) => a.id === recording);
      if (!action) return setRecording(null);
      if (action.digits && !c.digit) return setMessage("이 동작은 수정키와 1~9 중 하나를 같이 눌러 주세요.");
      const key = action.digits ? `${c.mods}1~9` : c.combo;
      const owner = ownerOf(key, action.id);
      setShortcut(action.id, key);
      setMessage(owner ? `${keyLabel(key)} 키를 "${owner.label}"에서 빼서 "${action.label}"에 넣었어요.` : null);
      setRecording(null);
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      setRecordingShortcut(false);
    };
  }, [recording]);
  const btn = "rounded px-1.5 py-0.5 text-xs text-muted-foreground hover:bg-accent hover:text-foreground";
  return (
    <>
      <div className="flex items-center gap-3 text-xs">
        <span className={cn("min-w-0 flex-1", message ? "text-agent-attention" : "text-muted-foreground")}>
          {message ?? `[변경]을 누르고 새 키를 눌러요. 브라우저 칸에 포커스가 있으면 ${IS_MAC ? "⌘" : "Ctrl"} 조합만 앱으로 와요.`}
        </span>
        <button className={button} onClick={() => (resetAllShortcuts(), setMessage(null))}>
          모두 기본값으로
        </button>
      </div>
      {SHORTCUT_GROUPS.map((g) => (
        <Group key={g} title={g}>
          {SHORTCUT_ACTIONS.filter((a) => a.group === g).map((a) => {
            const keys = keysOf(a.id);
            return (
              <div key={a.id} className="group flex h-9 items-center gap-2 text-sm">
                <span className="min-w-0 flex-1 truncate">{a.label}</span>
                <span className="flex items-center gap-1 opacity-0 group-hover:opacity-100 has-[:focus-visible]:opacity-100">
                  <button className={cn(btn, !isCustomized(a.id) && "hidden")} onClick={() => resetShortcut(a.id)}>
                    기본값
                  </button>
                  <button className={cn(btn, !keys.length && "hidden")} onClick={() => clearShortcut(a.id)}>
                    지우기
                  </button>
                </span>
                {recording === a.id ? (
                  <span className="text-xs text-agent-attention">새 키를 눌러 주세요 (Esc 취소)</span>
                ) : keys.length ? (
                  keys.map((k) => (
                    <kbd key={k} className="rounded border bg-muted px-1.5 py-0.5 font-mono text-2xs">
                      {keyLabel(k)}
                    </kbd>
                  ))
                ) : (
                  <span className="text-xs text-muted-foreground">없음</span>
                )}
                <button className={btn} onClick={() => (setMessage(null), setRecording(recording === a.id ? null : a.id))}>
                  {recording === a.id ? "취소" : "변경"}
                </button>
              </div>
            );
          })}
        </Group>
      ))}
    </>
  );
}

/** 알림 설정 (이 앱에 남는다) */
function NotifySection() {
  const model = useModel();
  const n = useApp((s) => s.notify);
  return (
    <>
      <Group note="지금 보고 있는 칸 일은 알리지 않아요. 알림을 누르면 그 칸으로 가요.">
        <Toggle checked={n.enabled} onChange={(v) => model.setNotify({ enabled: v })} title="알림">
          {IS_MAC ? "macOS 알림을 보내고, Dock에 안 읽은 워크트리 수를 띄워요." : "데스크톱 알림을 보내요."}
        </Toggle>
      </Group>
      <Group title="알릴 때">
        <Toggle disabled={!n.enabled} checked={n.done} onChange={(v) => model.setNotify({ done: v })} title="에이전트가 일을 마쳤을 때">
          마지막 답과 함께 알려요.
        </Toggle>
        <Toggle disabled={!n.enabled} checked={n.attention} onChange={(v) => model.setNotify({ attention: v })} title="에이전트가 묻거나 오류로 끝났을 때">
          권한 확인처럼 사용자를 부를 때 알려요.
        </Toggle>
        <Toggle disabled={!n.enabled} checked={n.bell} onChange={(v) => model.setNotify({ bell: v })} title="터미널 벨과 터미널 알림">
          벨이나 OSC 9 · 777 알림을 보내면 알려요.
        </Toggle>
        <Toggle disabled={!n.enabled} checked={n.sound} onChange={(v) => model.setNotify({ sound: v })} title="소리" />
      </Group>
      <Group title="사이드바">
        <Toggle checked={n.pinUnread} onChange={(v) => model.setNotify({ pinUnread: v })} title="안 읽음 묶음">
          안 읽은 워크트리를 맨 위에 늦게 온 차례로 모아요. 원격 컴퓨터 것도 모아요.
        </Toggle>
      </Group>
    </>
  );
}

function ago(ms: number): string {
  if (!ms) return "연결한 적 없음";
  const s = Math.round((Date.now() - ms) / 1000);
  if (s < 60) return "방금";
  if (s < 3600) return `${Math.round(s / 60)}분 전`;
  if (s < 86400) return `${Math.round(s / 3600)}시간 전`;
  return `${Math.round(s / 86400)}일 전`;
}

function CopyButton({ text }: { text: string }) {
  const [done, setDone] = useState(false);
  return (
    <button
      className="shrink-0 rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
      title="복사"
      onClick={() => void navigator.clipboard.writeText(text).then(() => (setDone(true), setTimeout(() => setDone(false), 1200)))}
    >
      {done ? <CheckIcon className="size-3.5" /> : <CopyIcon className="size-3.5" />}
    </button>
  );
}

/** 복사 단추가 붙은 주소 한 줄 */
function Address({ text }: { text: string }) {
  return (
    <div className="flex min-w-0 items-center gap-1">
      <code className="min-w-0 flex-1 truncate rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] select-all">{text}</code>
      <CopyButton text={text} />
    </div>
  );
}

const qr = (text: string) => <div className="size-32 shrink-0 rounded bg-white p-1.5 [&>svg]:size-full" dangerouslySetInnerHTML={{ __html: renderSVG(text, { pixelSize: 4 }) }} />;

/** 이 컴퓨터 이름 = 기본 워크스페이스 이름. 다른 컴퓨터 · 폰이 이 이름으로 보고, 바꾸면 거기도 같이 바뀐다 */
function ComputerName() {
  const model = useModel();
  const saved = useApp((s) => normalizeGroups(s.groups, s.repos).find((g) => g.id === DEFAULT_GROUP)?.name ?? "");
  const [name, setName] = useState(saved);
  useEffect(() => setName(saved), [saved]);
  const save = () => {
    if (name.trim() && name.trim() !== saved) model.renameGroup(DEFAULT_GROUP, name);
    else setName(saved);
  };
  return (
    <Row title="이 컴퓨터 이름" desc="다른 컴퓨터와 폰에 이 이름으로 보여요. 기본 워크스페이스 이름이기도 해서, 바꾸면 모두 같이 바뀌어요.">
      <input
        className={cn(input, "w-52 text-sm")}
        value={name}
        maxLength={60}
        onChange={(e) => setName(e.target.value)}
        onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
        onBlur={save}
      />
    </Row>
  );
}

/** Windows 잠금 화면 · 관리자 승인 창까지 제어하기. 켜고 끌 때마다 이 컴퓨터에 관리자 승인 창이 뜬다 */
export function LockScreenRow({ remote, lock, setLock, allowed }: { remote: RemoteApi; lock: ScreenLock; setLock: (l: ScreenLock) => void; allowed: boolean }) {
  const model = useModel();
  const [busy, setBusy] = useState(false);
  // 까닭은 도우미가 `problem` 으로 준다. 다시 켜면 이 앱의 것으로 새로 깐다
  const again = lock.state === "outdated" ? "업데이트" : lock.state === "broken" ? "다시 켜기" : null;
  const set = async (on: boolean) => {
    setBusy(true);
    try {
      setLock(await remote.setScreenLock(on));
    } catch (e) {
      model.fail(e);
      // 승인하지 않았거나 하다 만 때도 지금 상태를 다시 보인다
      await remote.screenLock().then(setLock, () => undefined);
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <Toggle checked={lock.state !== "off"} disabled={busy || (!allowed && lock.state === "off")} onChange={(v) => void set(v)} title="잠금 화면도 제어">
        이 컴퓨터가 잠겨 있거나 관리자 승인 창이 떠 있어도 제어해요. 켜고 끌 때 이 컴퓨터에서 관리자 승인이 필요해요.
        {lock.notice && ` ${lock.notice}.`}
      </Toggle>
      {busy ? (
        <div className="pb-2 text-xs text-muted-foreground">이 컴퓨터에 뜬 관리자 승인 창에서 답해 주세요…</div>
      ) : (
        lock.problem && (
          <div className="flex items-center gap-3 pb-2 text-xs text-agent-attention">
            <span className="min-w-0 flex-1 whitespace-pre-wrap">{lock.problem}</span>
            {again && (
              <button className={cn(button, "shrink-0 text-foreground")} onClick={() => void set(true)}>
                {again}
              </button>
            )}
          </div>
        )
      )}
    </>
  );
}

/** 이 컴퓨터를 껐다 켜도 원격으로 들어올 수 있게 하는 것: 앱 자동 실행과, 모니터가 없을 때의 가상 화면 */
export function StartupRows({ remote }: { remote: RemoteApi }) {
  const model = useModel();
  const { autostart } = model.root.services.host;
  const [auto, setAuto] = useState<boolean | null>(null);
  const [screen, setScreen] = useState<VirtualScreen | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    void autostart?.get().then(setAuto, () => undefined);
    void model.root.services.host.daemon().then((d) => {
      if ((d.protocol?.[1] ?? 0) >= VIRTUAL_SCREEN_PROTOCOL_MINOR) remote.virtualScreen().then(setScreen, () => undefined);
    }, () => undefined);
  }, [autostart, remote, model]);
  const setVirtual = async (on: boolean) => {
    setBusy(true);
    try {
      setScreen(await remote.setVirtualScreen(on));
    } catch (e) {
      model.fail(e);
      await remote.virtualScreen().then(setScreen, () => undefined);
    } finally {
      setBusy(false);
    }
  };
  const on = screen?.state === "on";
  return (
    <>
      {auto !== null && (
        <Toggle checked={auto} onChange={(v) => void autostart?.set(v).then(setAuto, model.fail)} title="자동 실행">
          이 컴퓨터에 로그인하면 thuminal을 켜요. 꺼 두면 컴퓨터를 다시 켠 뒤 원격으로 들어올 수 없어요.
        </Toggle>
      )}
      {screen && screen.state !== "unsupported" && (on || screen.headless) && (
        <>
          <Toggle checked={on} disabled={busy} onChange={(v) => void setVirtual(v)} title="가상 화면">
            모니터가 없어도 원격 제어를 할 수 있게 화면을 만들어요. 쓸 수 있는 화면이 이미 있으면 만들지 않아요.
            {screen.display != null && (on ? ` 지금 가상 화면 :${screen.display}을 쓰고 있어요.` : " 지금 떠 있는 가상 화면은 컴퓨터를 다시 켤 때까지 남아요.")}
          </Toggle>
          {screen.problem && <div className="pb-2 text-xs whitespace-pre-wrap text-agent-attention">{screen.problem}</div>}
        </>
      )}
    </>
  );
}

/** 원격 접속: 폰·다른 컴퓨터 브라우저가 Tailscale 로 이 컴퓨터 데몬에 붙는다. 설정은 데몬이 들고 있어 앱을 꺼도 받는다 */
/** 이 컴퓨터의 원격 접속 · 원격 제어 상태 (설정과 처음 설정 창이 같이 쓴다) */
export function useRemote(remote: RemoteApi) {
  const model = useModel();
  const [st, setSt] = useState<RemoteStatus | null>(null);
  const [screen, setScreen] = useState<ScreenStatus | null>(null);
  const [lock, setLock] = useState<ScreenLock | null>(null);
  useEffect(() => {
    // 옛 데몬은 이 요청들을 모른다
    void model.root.services.host.daemon().then((d) => {
      const minor = d.protocol?.[1] ?? 0;
      if (minor >= SCREEN_PROTOCOL_MINOR) remote.screen().then(setScreen, () => undefined);
      if (minor >= SCREEN_LOCK_PROTOCOL_MINOR) remote.screenLock().then(setLock, () => undefined);
    }, () => undefined);
  }, [remote, model]);
  const canScreen = screen !== null;
  useEffect(() => {
    let alive = true;
    const load = () => {
      void remote.status().then((r) => alive && setSt(r), model.fail);
      // 보고 있는 컴퓨터가 모니터를 더하거나 지우기도 한다
      if (canScreen) void remote.screen().then((s) => alive && setScreen(s), () => undefined);
    };
    load();
    // 붙어 있는 기기 수가 바뀌는 것을 보인다
    const t = window.setInterval(load, 3000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [remote, model, canScreen]);
  const change = (c: { enabled?: boolean; port?: number; lan?: boolean }) => void remote.set(c).then(setSt, model.fail);
  return { st, setSt, change, screen, setScreen, lock, setLock };
}

function RemoteSection({ remote }: { remote: RemoteApi }) {
  const model = useModel();
  const { st, setSt, change, screen, setScreen, lock, setLock } = useRemote(remote);
  const [port, setPort] = useState("");
  useEffect(() => {
    if (st) setPort((p) => p || String(st.port));
  }, [st]);
  if (!st) return null;
  // 예전 데몬(부 버전 8 전)은 상태에 주소가 없다 (앱과 데몬은 함께 업데이트된다)
  const urls = st.urls ?? [];
  const host = st.tailnet.find((a) => !a.includes(":")) ?? st.tailnet[0];
  const address = host ? `http://${host.includes(":") ? `[${host}]` : host}:${st.port}` : null;
  const apkUrl = address && st.apk && st.enabled ? `${address}/download/thuminal.apk` : null;
  const problems = [
    !st.tailnet.length && "Tailscale 주소를 찾지 못했어요. Tailscale을 켜면 15초 안에 그 주소에서도 받아요.",
    // 주소가 있는데 계정을 읽지 못한 것 (주소도 없으면 위 줄로 충분하다)
    st.tailnet.length > 0 && st.tailnet_error && `Tailscale 계정을 읽지 못해 다른 기기가 토큰 없이 연결할 수 없어요. ${st.tailnet_error}`,
    st.error,
    !st.web && "웹 화면 파일이 없어 브라우저로 열면 빈 화면이 나와요. 개발 중이면 pnpm -C apps/web build를 실행해 주세요.",
  ].filter(Boolean);

  return (
    <>
      <Group>
        <ComputerName />
      </Group>
      <Group title="원격 접속">
        <Toggle checked={st.enabled} onChange={(v) => change({ enabled: v })} title="원격 접속">
          같은 Tailscale 계정으로 로그인한 폰 · 다른 컴퓨터에서 이 컴퓨터의 터미널과 에이전트를 써요. 앱을 꺼도 데몬이 받아요.
        </Toggle>
        <Row title="포트" desc={st.listening.length ? `받는 주소 ${st.listening.join(", ")}` : "지금 받고 있지 않아요"}>
          <input
            className={cn(input, "w-20 font-mono")}
            value={port}
            inputMode="numeric"
            onChange={(e) => setPort(e.target.value.replace(/\D/g, ""))}
            onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
            onBlur={() => Number(port) && Number(port) !== st.port && change({ port: Number(port) })}
          />
        </Row>
        {screen?.available && (
          <Toggle checked={screen.allowed} onChange={(v) => void remote.allowScreen(v).then(setScreen, model.fail)} title="원격 제어 허용">
            같은 Tailscale 계정으로 로그인한 다른 컴퓨터에서 이 컴퓨터의 화면을 보고 마우스와 키보드를 써요. 보고 있는 동안 앱 위에 띠로 알려요.
          </Toggle>
        )}
        {!!screen?.monitors && (
          <Row title={`가상 모니터 ${screen.monitors}개`} desc="다른 컴퓨터에서 더한 모니터라 이 컴퓨터에서는 보이지 않아요. 지우면 그 위의 창이 남은 모니터로 옮겨져요. 메뉴 막대의 모니터 아이콘에서도 지울 수 있어요.">
            <button className={cn(button, "text-destructive hover:bg-destructive/10")} onClick={() => void remote.removeScreenMonitors().then(setScreen, model.fail)}>
              모두 지우기
            </button>
          </Row>
        )}
        {screen?.available && lock && lock.state !== "unsupported" && <LockScreenRow remote={remote} lock={lock} setLock={setLock} allowed={screen.allowed} />}
        <StartupRows remote={remote} />
        {problems.map((p) => (
          <div key={String(p)} className="py-2 text-xs whitespace-pre-wrap text-agent-attention">
            {p}
          </div>
        ))}
      </Group>

      <Group title="폰에서 열기" note="같은 Tailscale 계정으로 로그인한 폰이면 돼요. 카메라나 thuminal 앱의 [QR 찍기]로 찍으면 바로 연결돼요. 다른 컴퓨터는 저절로 등록돼서 주소가 필요 없어요.">
        {address ? (
          <div className="flex gap-4 py-3">
            {qr(address)}
            <div className="flex min-w-0 flex-1 flex-col gap-1.5 text-xs">
              {!st.enabled && <div className="text-agent-attention">원격 접속이 꺼져 있어요. 켜야 이 주소로 연결할 수 있어요.</div>}
              <Address text={address} />
              <div className="text-muted-foreground">{st.connected ? `지금 연결 ${st.connected}` : st.last_seen ? `마지막 연결 ${ago(st.last_seen)}` : "아직 연결한 기기가 없어요"}</div>
            </div>
          </div>
        ) : (
          <div className="py-2 text-xs text-agent-attention">폰이 닿을 주소가 없어요. Tailscale을 켜 주세요.</div>
        )}
      </Group>

      {apkUrl && (
        <Group title="안드로이드 앱">
          <div className="flex items-center gap-4 py-3">
            {qr(apkUrl)}
            <div className="flex min-w-0 flex-1 flex-col gap-1.5 text-xs">
              <div className="text-muted-foreground">QR을 찍어 내려받아요. 폰이 Tailscale에 연결돼 있어야 해요.</div>
              <Address text={apkUrl} />
            </div>
          </div>
        </Group>
      )}

      <details className="group">
        <summary className="cursor-pointer text-xs font-medium text-muted-foreground hover:text-foreground">예전 방식 (토큰)</summary>
        <div className="pt-3">
          <Group note="0.3.4 이하 버전의 앱은 토큰이 든 주소로 연결해요. 모든 기기를 업데이트하면 쓸 일이 없고, 다음 버전에서 없어질 기능이에요.">
            {urls.length > 0 && (
              <div className="flex gap-4 py-3">
                {qr(urls[0])}
                <div className="flex min-w-0 flex-1 flex-col gap-1.5 text-xs">
                  {urls.map((u) => (
                    <Address key={u} text={u} />
                  ))}
                </div>
              </div>
            )}
            <Toggle checked={st.lan} onChange={(v) => change({ lan: v })} title="같은 Wi‑Fi에서도 받기">
              Tailscale 밖 연결이라 암호화되지 않고, 토큰이 있어야 연결돼요.
            </Toggle>
            <Row title="토큰 바꾸기" desc="지금 연결된 폰 · 컴퓨터가 모두 끊겨요. 같은 Tailscale 계정이면 곧 다시 연결되고, 토큰으로 쓰던 기기는 새 주소로 다시 연결해야 해요.">
              <button
                className={cn(button, "text-destructive hover:bg-destructive/10")}
                onClick={() =>
                  model.setDialog({
                    kind: "confirm",
                    title: "토큰을 바꿀까요?",
                    body: "지금 연결된 폰 · 다른 컴퓨터가 모두 끊겨요. 같은 Tailscale 계정이면 곧 다시 연결되고, 토큰으로 쓰던 기기는 새 주소(QR)로 다시 연결해야 해요. 예전에 기기마다 만든 토큰도 함께 지워져요.",
                    action: "토큰 바꾸기",
                    run: () => void remote.rotate().then(setSt, model.fail),
                    back: { kind: "settings", section: "remote" },
                  })
                }
              >
                토큰 바꾸기
              </button>
            </Row>
          {st.devices.length > 0 && (
            <>
              {st.devices.map((d) => (
                <Row
                  key={d.id}
                  title={
                    <span className="flex items-center gap-2">
                      <span className={cn("size-2 rounded-full", d.connected ? "bg-agent-done" : "bg-muted-foreground/40")} />
                      {d.name}
                    </span>
                  }
                  desc={`예전 기기 토큰 · ${d.connected ? `연결 ${d.connected}` : ago(d.last_seen)}`}
                >
                  <button
                    className={cn(button, "text-destructive hover:bg-destructive/10")}
                    onClick={() =>
                      model.setDialog({
                        kind: "confirm",
                        title: "기기 토큰을 지울까요?",
                        body: `${d.name} 기기가 연결돼 있으면 바로 끊겨요.`,
                        action: "지우기",
                        run: () => void remote.removeDevice(d.id).then(setSt, model.fail),
                        back: { kind: "settings", section: "remote" },
                      })
                    }
                  >
                    지우기
                  </button>
                </Row>
              ))}
            </>
          )}
          </Group>
        </div>
      </details>
    </>
  );
}

const HOST_STATE: Record<RemoteHost["state"], string> = {
  connecting: "연결 중",
  connected: "연결됨",
  disconnected: "끊김",
  unauthorized: "확인 안 됨",
  version_mismatch: "버전이 다름",
};

/** 찾았지만 등록하지 않은 컴퓨터: 상태 이름과 설명 */
const FOUND_STATE: Record<TailnetHost["state"], [string, string]> = {
  ready: ["등록 안 함", "추가하면 바로 연결돼요."],
  outdated: ["업데이트 필요", "그 컴퓨터의 thuminal을 업데이트하면 저절로 등록돼요."],
  denied: ["확인 안 됨", "그 컴퓨터가 이 컴퓨터를 확인하지 못했어요. 그 컴퓨터에서 Tailscale 로그인을 확인해 주세요."],
  silent: ["응답 없음", "thuminal이 없거나 설정 → 원격 접속이 꺼져 있어요."],
  offline: ["꺼짐", "켜지고 Tailscale에 연결되면 다시 찾아요."],
};

/** 찾은 컴퓨터 목록과 자동 등록 스위치. 목록이 바뀌면 데몬이 알려 다시 읽는다 */
function useFoundHosts(hosts: RemoteHostsApi) {
  const model = useModel();
  const [found, setFound] = useState<{ hosts: TailnetHost[]; error: string | null } | null>(null);
  const [auto, setAuto] = useState(true);
  const [busy, setBusy] = useState(false);
  const refresh = async (now: boolean) => {
    setBusy(now);
    try {
      setFound((await hosts.found?.(now)) ?? null);
    } catch (e) {
      setFound({ hosts: [], error: e instanceof Error ? e.message : String(e) });
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    void refresh(true);
    void hosts.auto?.().then(setAuto, () => undefined);
    return model.root.services.host.onEvent((e) => e.type === "tailnet_hosts_changed" && void refresh(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hosts, model]);
  const changeAuto = (on: boolean) => void hosts.auto?.(on).then(setAuto, model.fail);
  return { found, auto, changeAuto, busy, refresh };
}

/**
 * 원격 컴퓨터: 같은 Tailscale 계정에서 thuminal 원격 접속을 켠 컴퓨터가 저절로 들어온다. 아직 들어오지 못한 컴퓨터는 까닭과 함께 보인다.
 * 목록은 이 앱(hosts.json)에 남고, 끊기면 스스로 다시 붙는다
 */
function HostsSection({ hosts }: { hosts: RemoteHostsApi }) {
  const model = useModel();
  const [list, setList] = useState<RemoteHost[]>([]);
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { found, auto, changeAuto, busy: finding, refresh } = useFoundHosts(hosts);
  useEffect(() => hosts.onChange(setList), [hosts]);
  const appUpdates = useApp((s) => s.appUpdates);
  const update = useApp((s) => s.update);
  const appVersion = useApp((s) => s.appVersion);
  const updatable = list.filter((h) => canUpdateHost({ update, appVersion, appUpdates }, h));
  const updateHosts = (ids: string[]) => model.root.confirmHostUpdates(ids, { kind: "settings", section: "hosts" });
  const registered = (f: TailnetHost) => list.some((h) => h.node === f.node || h.address === f.address);
  const others = (found?.hosts ?? []).filter((f) => !registered(f));
  const wakeable = (h: RemoteHost) => !!hosts.wake && !!h.node && !!found?.hosts.some((f) => f.node === h.node && canWake(f));
  const stateOf = (h: RemoteHost) => found?.hosts.find((f) => f.node === h.node || f.address === h.address)?.state;
  const add = async (address: string) => {
    setBusy(true);
    setError(null);
    try {
      await hosts.add(address);
      setUrl("");
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Group>
        <Toggle checked={auto} onChange={changeAuto} title="자동 등록">
          같은 Tailscale 계정으로 로그인하고 thuminal 원격 접속을 켠 컴퓨터를 저절로 등록해요.
        </Toggle>
        <Row title="지금 찾기" desc={found?.error ? <span className="text-agent-attention">{found.error}</span> : "15초마다 저절로 찾아요."}>
          <button className={button} disabled={finding} onClick={() => void refresh(true)}>
            {finding ? "찾는 중…" : "다시 찾기"}
          </button>
        </Row>
        {updatable.length > 1 && (
          <Row title="업데이트" desc={`컴퓨터 ${updatable.length}대에 새 버전을 설치할 수 있어요.`}>
            <button className={button} onClick={() => updateHosts(updatable.map((h) => h.id))}>
              모두 업데이트
            </button>
          </Row>
        )}
      </Group>

      <Group title="내 컴퓨터">
        {list.length + others.length === 0 && (
          <Row title={<span className="text-muted-foreground">{finding || !found ? "찾는 중…" : "같은 Tailscale 계정에서 다른 컴퓨터를 찾지 못했어요"}</span>} />
        )}
        {list.map((h) => {
          const bad = h.state === "unauthorized" || h.state === "version_mismatch";
          const dot = h.state === "connected" ? "bg-agent-done" : h.state === "connecting" ? "bg-agent-working" : bad ? "bg-destructive" : "bg-muted-foreground/40";
          const state = `${HOST_STATE[h.state]}${h.state === "disconnected" && h.retryInMs ? ` · ${Math.ceil(h.retryInMs / 1000)}초 뒤 다시 연결` : ""}`;
          return (
            <Row
              key={h.id}
              title={
                <span className="flex items-center gap-2">
                  <span className={cn("size-2 shrink-0 rounded-full", dot)} />
                  <span className="truncate">{h.name}</span>
                  <span className={cn("text-xs", bad ? "text-destructive" : "text-muted-foreground")}>{state}</span>
                </span>
              }
              desc={
                <>
                  <span className="font-mono">{h.address}</span>
                  {h.daemonVersion && <span title="데몬 버전 · 프로토콜 버전"> · thuminal {h.daemonVersion}{h.protocol ? ` (${h.protocol[0]}.${h.protocol[1]})` : ""}</span>}
                  {stateOf(h) === "outdated" ? (
                    <div className="text-agent-attention">예전 버전이라 토큰으로 연결돼 있어요. 그 컴퓨터의 thuminal을 업데이트해 주세요.</div>
                  ) : (
                    h.warning && <div className="text-agent-attention">{h.warning}</div>
                  )}
                  {/* 업데이트하느라 끊긴 것은 오류가 아니다 */}
                  {h.state !== "connected" && h.error && !updateBusy(appUpdates[h.id]) && <div className="whitespace-pre-wrap">{h.error}</div>}
                  {hostUpdateLabel(appUpdates[h.id], h.state) && (
                    <div className={cn("tabular-nums", appUpdates[h.id].phase === "failed" ? "whitespace-pre-wrap text-agent-attention" : "text-foreground")}>{hostUpdateLabel(appUpdates[h.id], h.state)}</div>
                  )}
                  {h.state === "connected" && stateOf(h) !== "outdated" && (h.protocol?.[1] ?? 0) < APP_UPDATE_PROTOCOL_MINOR && newer(update?.version ?? appVersion, h.daemonVersion) && (
                    <div className="text-agent-attention">새 버전이 있어요. 이번에는 그 컴퓨터에서 직접 업데이트해 주세요. 다음부터는 여기서 할 수 있어요.</div>
                  )}
                </>
              }
            >
              {(updatable.includes(h) || updateBusy(appUpdates[h.id])) && (
                <button className={button} disabled={!updatable.includes(h)} onClick={() => updateHosts([h.id])}>
                  업데이트
                </button>
              )}
              {h.state === "connected" && hosts.openScreen && canOpenScreen(h) && (
                <button className={button} onClick={() => void hosts.openScreen?.(h.id).catch(model.fail)}>
                  원격 제어
                </button>
              )}
              {h.state !== "connected" && wakeable(h) && (
                <button className={button} title="잠자거나 꺼진 컴퓨터를 켜는 신호를 보내요" onClick={() => void model.wake(h.node!, h.name)}>
                  깨우기
                </button>
              )}
              {h.state !== "connected" && (
                <button className={button} onClick={() => void hosts.reconnect(h.id).catch(model.fail)}>
                  다시 연결
                </button>
              )}
              <button
                className={cn(button, "text-destructive hover:bg-destructive/10")}
                onClick={() =>
                  model.setDialog({
                    kind: "confirm",
                    title: `${h.name} 컴퓨터를 지울까요?`,
                    body: "이 앱의 목록에서 지우고 저절로 다시 등록하지 않아요. 다시 쓰려면 이 화면에서 [추가]를 누르면 돼요.",
                    action: "지우기",
                    run: () => void hosts.remove(h.id).catch(model.fail),
                    back: { kind: "settings", section: "hosts" },
                  })
                }
              >
                지우기
              </button>
            </Row>
          );
        })}
        {others.map((f) => {
          const [state, desc] = FOUND_STATE[f.state];
          return (
            <Row
              key={f.node}
              title={
                <span className="flex items-center gap-2 text-muted-foreground">
                  <span className="size-2 shrink-0 rounded-full border border-muted-foreground/60" />
                  <span className="truncate">{f.name}</span>
                  <span className={cn("text-xs", (f.state === "outdated" || f.state === "denied") && "text-agent-attention")}>{state}</span>
                </span>
              }
              desc={
                <>
                  <span className="font-mono">{f.address}</span>
                  {f.version && <span> · thuminal {f.version}</span>}
                  <div>{desc}</div>
                </>
              }
            >
              {hosts.wake && canWake(f) && (
                <button className={button} title="잠자거나 꺼진 컴퓨터를 켜는 신호를 보내요" onClick={() => void model.wake(f.node, f.name)}>
                  깨우기
                </button>
              )}
              {f.state === "ready" && (
                <button className={button} disabled={busy} onClick={() => void add(f.address)}>
                  추가
                </button>
              )}
            </Row>
          );
        })}
      </Group>

      <Group title="주소로 추가" note="원격 접속 포트를 바꾼 컴퓨터처럼 저절로 찾지 못할 때 써요. Tailscale 주소(100.x.y.z)만 돼요.">
        <div className="flex items-center gap-2 py-2.5">
          <input
            className={cn(input, "h-8 min-w-0 flex-1 font-mono")}
            aria-label="컴퓨터 주소"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && url.trim() && !busy && void add(url)}
            placeholder="100.x.y.z:6780"
          />
          <button className={cn(button, "h-8 shrink-0")} disabled={!url.trim() || busy} onClick={() => void add(url)}>
            {busy ? "연결해 보는 중…" : "추가"}
          </button>
        </div>
        {error && <div className="py-2 text-xs whitespace-pre-wrap text-destructive">{error}</div>}
      </Group>
    </>
  );
}

/** 정보: 앱 · 데몬 버전과 업데이트 확인 */
const LIMITS: [number, string][] = [
  [500 * 1024 ** 2, "500MB"],
  [1024 ** 3, "1GB"],
  [2 * 1024 ** 3, "2GB"],
  [5 * 1024 ** 3, "5GB"],
];

/** 컴퓨터끼리 클립보드 공유. 켜고 끈 것은 모든 컴퓨터에 퍼지고, 잠시 멈춤과 한도는 이 데몬 것이다 */
export function ClipboardSection() {
  const model = useModel().root;
  const st = useApp((s) => s.clipboard);
  const { remote, isRemote } = model.services.host;
  if (!st) return null;
  const set = (c: Parameters<ClipboardApi["set"]>[0]) => void model.setClipboard((api) => api.set(c));
  const on = st.on === true;
  const until = st.paused_until ? `${new Date(st.paused_until).toLocaleTimeString("ko-KR", { hour: "numeric", minute: "2-digit" })}까지` : "다시 시작할 때까지";
  const low = st.limit < st.limit_set;
  const limits = LIMITS.some(([n]) => n === st.limit_set) ? LIMITS : [...LIMITS, [st.limit_set, bytes(st.limit_set)] as [number, string]].sort((a, b) => a[0] - b[0]);
  return (
    <>
      <Group>
        <Toggle checked={on} onChange={(v) => set({ on: v })} title={isRemote ? "이 컴퓨터의 클립보드 공유" : "클립보드 공유"}>
          글 · 이미지 · 파일을 같은 Tailscale 계정의 컴퓨터끼리 직접 주고받아요. 비밀번호 관리자가 비밀로 표시한 것은 빼지만, 그 밖에 복사한 비밀번호나 토큰은 컴퓨터마다 {st.days}일 동안 남아요.
        </Toggle>
        {on && !st.available && <Row title={<span className="text-xs text-agent-attention">이 컴퓨터에서는 아직 클립보드에 저절로 넣지 못해요. 기록에서 보고 글만 복사할 수 있어요.</span>} />}
        {on && st.offline && (
          <Row title={<span className="text-xs text-agent-attention">{st.offline}</span>}>
            {remote && (
              <button className={button} onClick={() => model.setDialog({ kind: "settings", section: "remote" })}>
                원격 접속 설정
              </button>
            )}
          </Row>
        )}
        {on && st.notice && <Row title={<span className="text-xs text-agent-attention">{st.notice}</span>} />}
        {on && (
          <Row title="잠시 멈춤" desc={st.paused ? `${until} 이 컴퓨터에서 복사한 것을 보내지 않고, 다른 컴퓨터 것을 넣지 않아요.` : "비밀번호처럼 남기고 싶지 않은 것을 복사하기 전에 멈춰요."} className="flex-wrap">
            {st.paused ? (
              <button className={button} onClick={() => set({ paused: false })}>
                다시 시작
              </button>
            ) : (
              <>
                <button className={button} onClick={() => set({ paused: true, pauseMinutes: 10 })}>
                  10분
                </button>
                <button className={button} onClick={() => set({ paused: true, pauseMinutes: 60 })}>
                  1시간
                </button>
                <button className={button} onClick={() => set({ paused: true })}>
                  다시 시작할 때까지
                </button>
              </>
            )}
          </Row>
        )}
      </Group>

      <Group title="함께 쓰는 컴퓨터" note="컴퓨터를 끄고 켠 것은 모든 컴퓨터에 똑같이 적용돼요. 꺼져 있던 컴퓨터는 켜지면 그동안의 기록을 받아 와요.">
        {st.devices.map((d) => {
          const [dot, state] =
            d.link === "outdated" ? ["bg-agent-attention", "업데이트 필요"] : d.me ? ["bg-agent-done", "이 컴퓨터"] : d.on !== true ? ["bg-muted-foreground/40", ""] : d.link === "connected" ? ["bg-agent-done", "연결됨"] : ["bg-muted-foreground/40", "연결 안 됨"];
          return (
            <Row
              key={d.id || d.name}
              title={
                <span className="flex items-center gap-2">
                  <span className={cn("size-2 shrink-0 rounded-full", dot)} />
                  <span className="truncate">{d.name}</span>
                  <span className={cn("text-xs", d.link === "outdated" ? "text-agent-attention" : "text-muted-foreground")}>{state}</span>
                </span>
              }
              desc={d.link === "outdated" ? "그 컴퓨터의 thuminal을 업데이트하면 함께 쓸 수 있어요." : undefined}
            >
              {d.id && <Switch checked={d.on === true} aria-label={`${d.name} 클립보드 공유`} onCheckedChange={(v) => void model.setClipboard((api) => api.setDevice(d.id, v))} />}
            </Row>
          );
        })}
        {st.devices.length < 2 && <Row title={<span className="text-xs text-muted-foreground">함께 쓸 다른 컴퓨터를 아직 찾지 못했어요. 그 컴퓨터에서 thuminal의 원격 접속을 켜 주세요.</span>} />}
      </Group>

      <Group title="기록">
        <Row title={`기록 ${st.count.toLocaleString()}개 · ${bytes(st.used)}`} desc={`${st.days}일이 지나거나 용량을 넘으면 오래된 것부터 지워요. 고정한 것은 남아요.`}>
          {!isRemote && (
            <button className={button} onClick={() => model.setDialog({ kind: "clipboard" })}>
              기록 보기 ({shortcutLabel("clipboard")})
            </button>
          )}
        </Row>
        <Row title="이 컴퓨터에서 쓸 용량" desc={low ? <span className="text-agent-attention">디스크 여유가 적어 지금은 {bytes(st.limit)}까지만 써요.</span> : undefined}>
          <select className={input} value={st.limit_set} onChange={(e) => set({ limit: Number(e.target.value) })}>
            {limits.map(([n, label]) => (
              <option key={n} value={n}>
                {label}
              </option>
            ))}
          </select>
        </Row>
        <Row title="모두 지우기" desc="고정하지 않은 기록을 모든 컴퓨터에서 지워요.">
          <button
            className={cn(button, "text-destructive hover:bg-destructive/10")}
            disabled={st.count === 0}
            onClick={() =>
              model.setDialog({
                kind: "confirm",
                title: "클립보드 기록을 모두 지울까요?",
                body: "고정하지 않은 기록을 함께 쓰는 모든 컴퓨터에서 지워요. 꺼져 있는 컴퓨터에서는 켜질 때 지워져요. 되돌릴 수 없어요.",
                action: "모두 지우기",
                run: () => void model.services.host.clipboard?.clear().catch(model.fail),
                back: isRemote ? null : { kind: "settings", section: "clipboard" },
              })
            }
          >
            모두 지우기
          </button>
        </Row>
      </Group>
    </>
  );
}

function AboutSection({ updates }: { updates?: UpdatesApi }) {
  const model = useModel();
  const update = useApp((s) => s.update);
  const [app, setApp] = useState<string | null>(null);
  const [daemon, setDaemon] = useState<{ version: string; engine: string } | null>(null);
  // idle: 아직 안 눌렀다, checking, latest: 최신, 오류 글
  const [check, setCheck] = useState<"idle" | "checking" | "latest" | { error: string }>("idle");
  useEffect(() => {
    void updates?.version().then(setApp, () => undefined);
    void model.services.host.daemon().then(setDaemon, () => undefined);
  }, [updates, model]);
  const run = async () => {
    setCheck("checking");
    try {
      const found: AppUpdate | null = await model.checkUpdate(false);
      setCheck(found ? "idle" : "latest");
    } catch (e) {
      setCheck({ error: e instanceof Error ? e.message : String(e) });
    }
  };
  const restartNote =
    update?.daemon_restart === true ? " · 터미널도 다시 시작해요" : update?.daemon_restart === false ? " · 터미널은 그대로 이어져요" : "";
  const status =
    check === "checking"
      ? "확인하는 중…"
      : update
        ? `새 버전이 있어요: ${update.version}${restartNote}`
        : check === "latest"
          ? "최신 버전이에요."
          : typeof check === "object"
            ? `확인하지 못했어요: ${check.error}`
            : "6시간마다 저절로 확인해요.";
  return (
    <>
      <Group>
        <Row title="앱" desc={app ? `thuminal ${app}` : "웹 화면"} />
        <Row title="데몬" desc={daemon ? `thuminal ${daemon.version} · 엔진 ${daemon.engine}` : "읽는 중…"} />
      </Group>
      {updates && (
        <Group note={update?.notes ? <span className="whitespace-pre-wrap">{update.notes}</span> : undefined}>
          <Row title="업데이트" desc={<span className={cn(typeof check === "object" && "text-destructive", update && "text-foreground")}>{status}</span>}>
            <button className={button} disabled={check === "checking"} onClick={() => void run()}>
              업데이트 확인
            </button>
            {update && (
              <button className="h-7 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:opacity-90" onClick={() => model.confirmUpdate()}>
                업데이트 설치
              </button>
            )}
          </Row>
        </Group>
      )}
    </>
  );
}

/** 화면 보호기 (이 앱에 남는다) */
function IdleScreenSection() {
  const model = useModel();
  const { enabled, minutes } = useIdleScreenSettings();
  const lock = useIdleLock((s) => s.on);
  // 암호를 정하는 칸: 잠금을 켤 때와 암호를 바꿀 때 연다
  const [setting, setSetting] = useState(false);
  return (
    <>
      <Group note="아무 키나 누르거나 빈 곳을 누르면 닫혀요. 사람을 누르면 그 칸으로 가요. B를 누르면 쉬는 사람들이 있는 숙소를 펼쳐요.">
        <Toggle checked={enabled} onChange={(v) => setIdleScreenSettings({ enabled: v })} title="화면 보호기">
          창에서 한동안 입력이 없으면 claude 세션을 헬스장 사람으로 보여 줘요. 일하는 세션은 운동하고, 기다리는 세션은 쉬어요.
        </Toggle>
        <Row title="대기 시간" desc="이 시간 동안 thuminal 창에서 키보드나 마우스를 쓰지 않으면 띄워요.">
          <input
            className={cn(input, "w-16 font-mono")}
            type="number"
            min={IDLE_MINUTES_MIN}
            max={IDLE_MINUTES_MAX}
            disabled={!enabled}
            value={minutes}
            onChange={(e) => Number(e.target.value) && setIdleScreenSettings({ minutes: Number(e.target.value) })}
          />
          <span className="text-xs text-muted-foreground">분</span>
        </Row>
        <Row title="미리 보기">
          <button
            className={button}
            onClick={() => {
              model.setDialog(null);
              previewIdleScreen();
            }}
          >
            지금 보기
          </button>
        </Row>
      </Group>
      <Group note="잠금은 thuminal 창만 가려요. 터미널은 데몬에서 계속 돌아서 다른 터미널의 thuminal 명령이나 등록한 폰으로는 볼 수 있어요. 자리를 비울 때 컴퓨터 전체를 지키려면 OS 화면 잠금을 쓰세요.">
        <Toggle
          checked={lock || setting}
          onChange={(v) => {
            if (v) setSetting(true);
            else {
              setSetting(false);
              clearLock();
            }
          }}
          title="잠금"
        >
          화면 보호기를 닫을 때 암호를 물어요. 잠긴 채 앱을 끄면 다시 켤 때도 잠긴 화면으로 시작해요.
        </Toggle>
        {setting ? (
          <LockPasswordForm
            onDone={(password) => {
              setLockPassword(password);
              setSetting(false);
            }}
            onCancel={() => setSetting(false)}
          />
        ) : (
          lock && (
            <Row title="암호">
              <button className={button} onClick={() => setSetting(true)}>
                암호 바꾸기
              </button>
            </Row>
          )
        )}
      </Group>
    </>
  );
}

/** 화면 보호기 잠금 암호를 정한다 (두 번 입력) */
function LockPasswordForm({ onDone, onCancel }: { onDone: (password: string) => void; onCancel: () => void }) {
  const [a, setA] = useState("");
  const [b, setB] = useState("");
  const mismatch = b !== "" && a !== b;
  const ok = a.length >= 4 && a === b;
  return (
    <form
      className="flex flex-col gap-2 py-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (ok) onDone(a);
      }}
    >
      <Row title="새 암호" desc="4자 이상">
        <input className={cn(input, "w-40")} type="password" autoComplete="new-password" autoFocus value={a} onChange={(e) => setA(e.target.value)} />
      </Row>
      <Row title="한 번 더">
        <input className={cn(input, "w-40")} type="password" autoComplete="new-password" value={b} onChange={(e) => setB(e.target.value)} />
      </Row>
      <div className="flex items-center justify-end gap-2">
        {mismatch && <span className="mr-auto text-xs text-destructive">두 암호가 달라요</span>}
        <button type="button" className={button} onClick={onCancel}>
          취소
        </button>
        <button type="submit" className={button} disabled={!ok}>
          저장
        </button>
      </div>
    </form>
  );
}

type Section = SettingsSection;

const SECTIONS: { id: Section; label: string; icon: React.ReactNode; desc: string }[] = [
  { id: "theme", label: "테마", icon: <PaletteIcon />, desc: "누르면 바로 바뀌어요. 터미널 안 프로그램도 새 색을 받아요." },
  { id: "font", label: "터미널 글꼴", icon: <TextAaIcon />, desc: "모든 터미널에 바로 적용되고 이 앱에 남아요." },
  { id: "keys", label: "단축키", icon: <KeyboardIcon />, desc: "바꾸면 바로 적용되고 이 앱에 남아요." },
  { id: "agent", label: "에이전트", icon: <RobotIcon />, desc: "thuminal에서 실행하는 claude에 붙일 옵션이에요. 데몬에 남아 CLI에서 실행해도 같아요." },
  { id: "notify", label: "알림", icon: <BellIcon />, desc: "언제 알릴지 골라요." },
  { id: "idle", label: "화면 보호기", icon: <BarbellIcon />, desc: "자리를 비우면 창을 덮는 화면이에요. 바꾸면 바로 적용되고 이 앱에 남아요." },
  { id: "remote", label: "원격 접속", icon: <BroadcastIcon />, desc: "폰이나 다른 컴퓨터에서 Tailscale로 이 컴퓨터에 연결해요. 설정은 데몬에 남아요." },
  { id: "hosts", label: "원격 컴퓨터", icon: <DesktopIcon />, desc: "다른 컴퓨터의 thuminal에 연결해요. 끊기면 알아서 다시 연결해요." },
  { id: "clipboard", label: "클립보드", icon: <ClipboardTextIcon />, desc: "한 컴퓨터에서 복사한 것을 내 다른 컴퓨터에서 바로 붙여 넣어요. 설정은 데몬에 남아요." },
  { id: "permissions", label: "권한", icon: <ShieldCheckIcon />, desc: "이 컴퓨터에서 허용해야 하는 권한이에요. 켜면 여기에 바로 보여요." },
  { id: "about", label: "정보", icon: <InfoIcon />, desc: "버전과 업데이트" },
];

export function SettingsDialog() {
  const model = useModel();
  const open = useApp((s) => s.dialog?.kind === "settings");
  const want = useApp((s) => (s.dialog?.kind === "settings" ? s.dialog.section : undefined));
  const update = useApp((s) => s.update);
  const clipboard = useApp((s) => s.clipboard !== null);
  const [section, setSection] = useState<Section>("theme");
  // 칸을 정해 열면 (새 탭 메뉴의 "에이전트 설정…") 그 칸으로 간다
  useEffect(() => {
    if (open && want) setSection(want);
  }, [open, want]);
  const { remote, hosts, updates, permissions } = model.services.host;
  // 이 껍데기 · 데몬에 없는 기능의 칸은 감춘다
  const has: Partial<Record<Section, unknown>> = { remote, hosts, clipboard, permissions };
  const shown = SECTIONS.filter((s) => !(s.id in has) || has[s.id]);
  const cur = shown.find((s) => s.id === section) ?? shown[0];

  return (
    <Dialog open={open} onOpenChange={(o) => !o && model.setDialog(null)}>
      <DialogContent className="flex h-[min(680px,88vh)] gap-0 overflow-hidden p-0 select-text sm:max-w-[880px]" onOpenAutoFocus={(e) => e.preventDefault()}>
        <nav className="flex w-48 shrink-0 flex-col gap-0.5 border-r bg-sidebar p-2">
          <DialogTitle className="px-2 pt-2 pb-3 text-sm">설정</DialogTitle>
          {shown.map((s) => (
            <button
              key={s.id}
              className={cn(
                "flex h-8 items-center gap-2.5 rounded-md px-2 text-left text-sm [&_svg]:size-4 [&_svg]:shrink-0",
                s.id === cur.id ? "bg-sidebar-accent text-foreground" : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground",
              )}
              onClick={() => setSection(s.id)}
            >
              {s.icon}
              <span className="flex-1 truncate">{s.label}</span>
              {s.id === "about" && update && <span className="size-1.5 rounded-full bg-primary" title={`새 버전 ${update.version}`} />}
            </button>
          ))}
        </nav>
        <div className="flex min-w-0 flex-1 flex-col">
          <header className="shrink-0 px-7 pt-5 pb-4 pr-12">
            <h2 className="text-base font-semibold">{cur.label}</h2>
            <DialogDescription className="text-xs">{cur.desc}</DialogDescription>
          </header>
          <div key={cur.id} className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto px-7 pb-7 thm-scroll">
            {cur.id === "remote" && remote ? (
              <RemoteSection remote={remote} />
            ) : cur.id === "hosts" && hosts ? (
              <HostsSection hosts={hosts} />
            ) : cur.id === "permissions" && permissions ? (
              <PermissionsSection api={permissions} />
            ) : cur.id === "font" ? (
              <FontSection />
            ) : cur.id === "keys" ? (
              <ShortcutsSection />
            ) : cur.id === "agent" ? (
              <AgentSection />
            ) : cur.id === "notify" ? (
              <NotifySection />
            ) : cur.id === "idle" ? (
              <IdleScreenSection />
            ) : cur.id === "clipboard" ? (
              <ClipboardSection />
            ) : cur.id === "about" ? (
              <AboutSection updates={updates} />
            ) : (
              <ThemeSection />
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
