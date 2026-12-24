// 원격 접속(웹 화면)에서 데몬과 끊겼을 때 위에 띄우는 띠. 폰 화면과 넓은 화면이 같이 쓴다.
// 데스크톱 앱은 로컬 데몬에 붙어 있어 쓰지 않는다 (등록한 원격 컴퓨터는 App.tsx 의 HostBand 가 알린다)

import { useEffect, useState } from "react";

import { cn } from "./lib/utils";

/** 원격 연결 상태를 알려 주는 껍데기 (웹 HostApi) */
export interface RemoteConnection {
  state: string;
  onState(cb: (s: string) => void): () => void;
  reconnectNow(): void;
}

export function ConnectionBand({ conn, className }: { conn: RemoteConnection; className?: string }) {
  const [state, setState] = useState(conn.state);
  useEffect(() => conn.onState(setState), [conn]);
  if (state === "open") return null;
  return (
    <button className={cn("shrink-0 bg-agent-attention/15 px-3 py-1.5 text-left text-[12px] text-foreground", className)} role="status" onClick={() => conn.reconnectNow()}>
      {state === "unauthorized"
        ? "데스크톱이 이 기기를 확인하지 못했어요. 두 기기가 같은 Tailscale 계정으로 로그인돼 있는지 확인하고, 여기를 눌러 다시 연결해 주세요."
        : state === "connecting"
          ? "데스크톱에 연결하는 중…"
          : "데스크톱과 연결이 끊겼어요. 다시 연결하는 중이에요. 누르면 바로 연결해요."}
    </button>
  );
}
