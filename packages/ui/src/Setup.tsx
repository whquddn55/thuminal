// 처음 켰을 때 한 번 뜨는 창. 내 기기끼리 쓰는 기능은 켠 채로 시작하고(store `turnOnDefaults`), 무엇이 켜졌는지와 이 컴퓨터에서
// 허용할 권한을 한곳에서 보인다. 여기서 끈 것은 다시 켜지 않는다.

import { useEffect, useState } from "react";

import { Button } from "./components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "./components/ui/dialog";
import { PermissionList, usePermissions } from "./Permissions";
import { Group, LockScreenRow, StartupRows, Toggle, useRemote } from "./Settings";
import { useApp, useModel } from "./store";

import type { PermissionsApi, RemoteApi, RemoteHostsApi } from "@thuminal/term-core";

function Features({ remote, hosts }: { remote: RemoteApi; hosts?: RemoteHostsApi }) {
  const model = useModel().root;
  const { st, change, screen, setScreen, lock, setLock } = useRemote(remote);
  const clipboard = useApp((s) => s.clipboard);
  const [auto, setAuto] = useState<boolean | null>(null);
  useEffect(() => void hosts?.auto?.().then(setAuto, () => undefined), [hosts]);
  if (!st) return null;
  return (
    <Group title="내 기기와 함께 쓰기">
      <Toggle checked={st.enabled} onChange={(v) => change({ enabled: v })} title="원격 접속">
        폰과 다른 컴퓨터에서 이 컴퓨터의 터미널과 에이전트를 써요.
      </Toggle>
      {auto !== null && (
        <Toggle checked={auto} onChange={(v) => void hosts?.auto?.(v).then(setAuto, model.fail)} title="자동 등록">
          원격 접속을 켠 내 컴퓨터가 목록에 저절로 들어와요.
        </Toggle>
      )}
      {screen?.available && (
        <Toggle checked={screen.allowed} onChange={(v) => void remote.allowScreen(v).then(setScreen, model.fail)} title="원격 제어 허용">
          다른 컴퓨터에서 이 컴퓨터의 화면을 보고 마우스와 키보드를 써요.
        </Toggle>
      )}
      {screen?.available && lock && lock.state !== "unsupported" && <LockScreenRow remote={remote} lock={lock} setLock={setLock} allowed={screen.allowed} />}
      {clipboard && (
        <Toggle checked={clipboard.on === true} onChange={(on) => void model.setClipboard((c) => c.set({ on }))} title="클립보드 공유">
          한 컴퓨터에서 복사한 글 · 이미지 · 파일을 다른 컴퓨터에서 바로 붙여 넣어요. 복사한 것은 컴퓨터마다 {clipboard.days}일 동안 남아요. 비밀번호 관리자가 비밀로 표시한 것은 빼지만, 그 밖에 복사한 비밀번호나 토큰은 함께 남아요.
        </Toggle>
      )}
      <StartupRows remote={remote} />
      {!st.tailnet.length && <div className="py-2 text-xs text-agent-attention">Tailscale 주소를 찾지 못했어요. Tailscale을 설치하고 로그인하면 저절로 이어져요.</div>}
    </Group>
  );
}

function Permissions({ api }: { api: PermissionsApi }) {
  const state = usePermissions(api);
  // 허용할 것이 없는 OS 는 칸째로 뺀다
  if (!state.error && !state.list?.length) return null;
  return <PermissionList api={api} title="이 컴퓨터에서 허용할 권한" {...state} />;
}

export function SetupDialog({ onClose }: { onClose: () => void }) {
  const { remote, hosts, permissions } = useModel().root.services.host;
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="flex max-h-[88vh] flex-col sm:max-w-[560px]" showCloseButton={false} onInteractOutside={(e) => e.preventDefault()}>
        <DialogHeader>
          <DialogTitle>처음 설정</DialogTitle>
          <DialogDescription>같은 Tailscale 계정으로 로그인한 내 기기끼리만 이어져요. 쓰지 않을 것은 끄세요. 설정에서 언제든 바꿀 수 있어요.</DialogDescription>
        </DialogHeader>
        <div className="-mx-1 flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-1 thm-scroll">
          {remote && <Features remote={remote} hosts={hosts} />}
          {permissions && <Permissions api={permissions} />}
        </div>
        <DialogFooter>
          <Button onClick={onClose}>시작하기</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
