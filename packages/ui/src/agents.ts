// 새 탭 메뉴에서 띄울 수 있는 에이전트 명령.
import type { SessionInfo } from "@thuminal/term-core";


/** 새 탭 메뉴에 보일 수 있는 에이전트. 로그인 셸 PATH 에 있는 것만 보인다. name 은 새 탭 메뉴에 쓰는 짧은 이름이다 (Orca 와 같다) */
export const AGENTS: { cmd: string; label: string; name: string }[] = [
  { cmd: "claude", label: "Claude Code", name: "Claude" },
  { cmd: "codex", label: "Codex", name: "Codex" },
  // Gemini CLI 는 구글이 접었고 Antigravity CLI(`agy`)가 그 자리를 잇는다
  { cmd: "agy", label: "Antigravity", name: "Antigravity" },
  { cmd: "opencode", label: "OpenCode", name: "OpenCode" },
  { cmd: "cursor-agent", label: "Cursor Agent", name: "Cursor" },
];

/** 끝난 구조화 claude 세션의 대화를 이어 가는 명령. 이어 갈 수 없으면 null. 그 세션에서 고른 모델 · 강도도 잇는다 */
export function resumeLine(s: SessionInfo): string | null {
  const id = s.resume_id;
  if (s.state.state !== "exited" || !id || !/^[\w-]+$/.test(id)) return null;
  const keep = ["--model", "--effort"].flatMap((k) => {
    const v = s.command[s.command.indexOf(k) + 1];
    return s.command.includes(k) && v && /^[\w.[\]-]+$/.test(v) ? [k, `'${v}'`] : [];
  });
  const program = s.command[0] && /^[\w-]+$/.test(s.command[0]) ? s.command[0] : "claude";
  return [program, "--resume", id, ...keep].join(" ");
}
