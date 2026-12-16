// 탭 · 칸 제목. 탭 줄과 안 읽음 목록이 같은 이름을 쓰게 한 곳에 둔다.

import { baseName, type Pane, type SessionInfo, type Tab } from "@thuminal/term-core";

import { type PageState, pageKey } from "./browser-state";
import { focusedPane, panesOf } from "./layout";

/** 탭 제목: 사용자가 붙인 이름 > 포커스 칸 내용 */
export function tabTitle(tab: Tab, sessions: Record<number, SessionInfo>, pages: Record<string, PageState>, host: string): string {
  if (tab.title) return tab.title;
  const p = focusedPane(tab) ?? panesOf(tab.root)[0];
  return p ? paneTitle(p, sessions, pages, host) : "";
}

/** 칸 제목. host 는 칸이 든 호스트 (브라우저 칸 페이지를 찾을 때 쓴다) */
export function paneTitle(p: Pane, sessions: Record<number, SessionInfo>, pages: Record<string, PageState>, host: string): string {
  if (p.type === "doc" && p.doc.kind === "browser") {
    const page = pages[pageKey(host, p.id)];
    if (page?.title) return page.title;
    const url = page?.url || p.doc.url || "";
    try {
      return new URL(url).host || url || "새 탭";
    } catch {
      return url || "새 탭";
    }
  }
  if (p.type === "doc") return p.doc.file ? baseName(p.doc.file) : "문서";
  return sessions[p.session]?.title ?? `세션 ${p.session}`;
}
