// 목록을 다시 읽는 동안(`AppModel.reloadAll`) 온 세션 · 배치 이벤트를 읽은 목록에 다시 입힌다.
// 데몬은 요청마다 따로 답하므로, 옛 목록이 담긴 답이 그 뒤에 생긴 일의 이벤트보다 늦게 올 수 있다. 그대로 덮으면 새 탭이 사라져 보인다.
// 답보다 오래된 이벤트를 입혀도 괜찮다: 그 뒤에 바뀐 것이 있으면 그 이벤트가 이어서 온다.

import type { DaemonEvent, SessionInfo, WorkspaceLayout } from "@thuminal/term-core";

export interface Listed {
  sessions: Record<number, SessionInfo>;
  layouts: Record<string, WorkspaceLayout>;
}

export function replayEvents(sessions: SessionInfo[], layouts: WorkspaceLayout[], events: DaemonEvent[]): Listed {
  const out: Listed = { sessions: Object.fromEntries(sessions.map((s) => [s.id, s])), layouts: Object.fromEntries(layouts.map((l) => [l.workspace, l])) };
  for (const e of events) {
    if (e.type === "session_created" || e.type === "session_updated") out.sessions[e.session.id] = e.session;
    else if (e.type === "session_exited") {
      const cur = out.sessions[e.session];
      if (cur) out.sessions[e.session] = { ...cur, state: { state: "exited", code: e.code } };
    } else if (e.type === "session_removed") delete out.sessions[e.session];
    else if (e.type === "layout_changed") out.layouts[e.layout.workspace] = e.layout;
    else if (e.type === "layout_removed") delete out.layouts[e.workspace];
  }
  return out;
}
