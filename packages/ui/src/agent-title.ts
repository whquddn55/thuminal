// 에이전트 세션을 목록에 보일 이름 (데스크톱 사이드바 · 폰 첫 화면이 같이 쓴다).

import type { SessionInfo } from "@thuminal/term-core";

/**
 * claude 가 터미널 제목으로 정한 주제. 앞의 상태 표시(✳, 점자 스피너)를 떼고, 주제를 아직 못 정한 기본 제목이나 셸 이름이면 null.
 * claude 는 `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` 가 켜져 있으면 주제를 만들지 않아 기본 제목에 머문다
 */
export function agentTopic(title: string): string | null {
  const t = title.replace(/^[⠀-⣿✳✻✽✶✢·*\s]+/, "").trim();
  return t && !/^(claude code|claude|agy|zsh|bash|fish|sh|pwsh|powershell)$/i.test(t) ? t : null;
}

/**
 * 에이전트 이름: claude 가 정한 주제, 없으면 마지막 프롬프트. 백그라운드 작업 알림(`<task-notification>…`)처럼
 * claude 가 스스로 넣은 프롬프트는 이름으로 쓰지 않는다. 그림만 보낸 글은 프롬프트가 `[Image #1]` 뿐이라
 * 이름으로 쓰지 않는다 (글이 있으면 그림 자리만 빼고 쓴다)
 */
export function agentLabel(s: SessionInfo): string | null {
  const prompt = (s.agent?.prompt ?? (s.agent && s.last_prompt))?.replace(/\[Image #\d+\]/g, " ").replace(/\s+/g, " ").trim();
  return agentTopic(s.title) || (prompt && !prompt.startsWith("<") ? prompt : null);
}

/** 답 · 프롬프트를 목록 한 줄로: 마크다운 기호(굵게, 코드, 제목, 목록, 링크)를 떼고 줄바꿈을 잇는다 */
export function plainLine(text: string): string {
  return text
    .replace(/^\s*(#{1,6}|[-*+]|>|\d+\.)\s+/gm, "")
    .replace(/```[\w-]*/g, " ")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\*\*|__|`/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

/** 워크트리 이름과 브랜치가 사실상 같은가 (`feat/장바구니 비우기` 와 `feat/장바구니-비우기`). 같으면 한 번만 보인다 */
export function sameName(title: string, branch: string | null | undefined): boolean {
  const key = (s: string) => s.toLowerCase().replace(/[\s\-_/]+/g, "-");
  return !!branch && key(title) === key(branch);
}

/** 세션 폴더를 워크트리에서 본 자리로. 워크트리 폴더 그대로면 빈 글 (화면 머리가 이미 그 이름이다), 밖이면 절대 경로 */
export function insideWorktree(cwd: string | null | undefined, worktree: string): string {
  if (!cwd || cwd === worktree) return "";
  const next = cwd[worktree.length];
  return cwd.startsWith(worktree) && (next === "/" || next === "\\") ? cwd.slice(worktree.length + 1) : cwd;
}
