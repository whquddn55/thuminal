// 이 컴퓨터의 OS 권한: 첫 실행 때 한 번 뜨는 창과 설정의 "권한" 이 같은 목록을 그린다.
// 상태는 읽기만 하고, OS 가 묻는 창과 시스템 설정은 단추를 눌렀을 때만 띄운다.

import { CheckCircleIcon } from "@phosphor-icons/react";
import { useCallback, useEffect, useRef, useState } from "react";

import type { Permission, PermissionId, PermissionsApi } from "@thuminal/term-core";

import { Button } from "./components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "./components/ui/dialog";
import { IS_MAC, TEST_EDITION } from "./platform";
import { button, Group, Row } from "./Settings";
import { useModel } from "./store";

/** 시스템 설정에서 켠 것을 알아보려고 다시 읽는 간격. 모두 허용됐으면 창에 돌아올 때만 읽는다 */
const POLL_MS = 3000;

/** 시스템 설정에 보이는 이름 */
const APP = TEST_EDITION ? "thuminal test" : "thuminal";

/** 이름, 쓰는 곳, 꺼져 있을 때 켜는 법 */
const TEXT: Record<PermissionId, { title: string; why: string; fix: string }> = {
  notify: {
    title: "알림",
    why: "에이전트가 일을 마치거나 물어볼 때 알려요.",
    fix: IS_MAC ? `시스템 설정 > 알림에서 ${APP}의 알림 허용을 켜 주세요.` : `Windows 설정 > 시스템 > 알림에서 맨 위 알림과 목록의 ${APP}을 모두 켜 주세요.`,
  },
  screen: {
    title: "화면 기록",
    why: "다른 컴퓨터에서 이 맥의 화면을 보고 소리를 들을 때 필요해요.",
    fix: `시스템 설정 > 개인정보 보호 및 보안 > 화면 및 시스템 오디오 녹음에서 "${APP} 원격 제어"를 켜 주세요.`,
  },
  input: {
    title: "손쉬운 사용",
    why: "다른 컴퓨터에서 이 맥의 마우스와 키보드를 쓸 때, 이 맥에서 원격 제어하며 ⌘Tab 같은 시스템 단축키를 넘길 때 필요해요.",
    fix: `시스템 설정 > 개인정보 보호 및 보안 > 손쉬운 사용에서 "${APP} 원격 제어"를 켜 주세요.`,
  },
  inbound: {
    title: "방화벽",
    why: "다른 컴퓨터에서 이 컴퓨터를 원격 제어할 때, 들어오는 연결을 받아야 해요.",
    fix: "처음 연결할 때 Windows가 물으면 허용해 주세요. 이미 막았다면 허용되는 앱 목록에서 thuminal-screen.exe를 켜 주세요.",
  },
  clipboard: {
    title: "다른 앱에서 붙여넣기",
    why: "이 맥에서 복사한 것을 다른 컴퓨터와 나눌 때 필요해요.",
    fix: `시스템 설정 > 개인정보 보호 및 보안 > 다른 앱에서 붙여넣기에서 "${APP} 원격 제어"를 허용으로 바꿔 주세요.`,
  },
};

/** 권한 목록. 창에 돌아올 때, 그리고 허용할 것이 남은 동안 다시 읽는다 */
function usePermissions(api: PermissionsApi) {
  const [list, setList] = useState<Permission[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const reading = useRef(false);
  const read = useCallback(async () => {
    if (reading.current) return;
    reading.current = true;
    try {
      setList(await api.list());
      setError(null);
    } catch (e) {
      setError(String(e));
    } finally {
      reading.current = false;
    }
  }, [api]);
  useEffect(() => {
    void read();
    window.addEventListener("focus", read);
    return () => window.removeEventListener("focus", read);
  }, [read]);
  const waiting = !!list?.some((p) => p.state !== "granted");
  useEffect(() => {
    if (!waiting) return;
    const t = window.setInterval(() => document.visibilityState === "visible" && void read(), POLL_MS);
    return () => window.clearInterval(t);
  }, [waiting, read]);
  return { list, error, read };
}

function PermissionRow({ permission: { id, state }, api, read }: { permission: Permission; api: PermissionsApi; read: () => Promise<void> }) {
  const model = useModel();
  const [asked, setAsked] = useState(false);
  const text = TEXT[id];
  const granted = state === "granted";
  // 한 번 물었는데도 꺼져 있으면 OS 가 다시 묻지 않을 수 있어 설정으로 보낸다
  const canAsk = state === "unasked" && !asked;
  const ask = async () => {
    try {
      await api.ask(id);
    } catch (e) {
      model.fail(e);
    }
    setAsked(true);
    await read();
  };
  return (
    <Row
      title={text.title}
      desc={
        <>
          {text.why}
          {state === "unknown" ? <div className="pt-1">Tailscale이 꺼져 있어 확인하지 못했어요.</div> : !granted && !canAsk && <div className="pt-1 text-agent-attention">{text.fix}</div>}
        </>
      }
    >
      {granted ? (
        <span className="flex items-center gap-1 text-xs text-agent-done">
          <CheckCircleIcon weight="fill" className="size-4" />
          허용됨
        </span>
      ) : canAsk ? (
        <button className={button} onClick={() => void ask()}>
          허용하기
        </button>
      ) : (
        <button className={button} onClick={() => void api.openSettings(id).catch(model.fail)}>
          설정 열기
        </button>
      )}
    </Row>
  );
}

function PermissionList({ api, list, error, read }: { api: PermissionsApi } & ReturnType<typeof usePermissions>) {
  return (
    <>
      {error && <div className="text-xs text-agent-attention">{error}</div>}
      {list && list.length > 0 && (
        <Group>
          {list.map((p) => (
            <PermissionRow key={p.id} permission={p} api={api} read={read} />
          ))}
        </Group>
      )}
      {list?.length === 0 && <div className="text-xs text-muted-foreground">이 컴퓨터에서는 따로 허용할 권한이 없어요.</div>}
    </>
  );
}

/** 설정 → 권한 */
export function PermissionsSection({ api }: { api: PermissionsApi }) {
  return (
    <div className="flex flex-col gap-3">
      <PermissionList api={api} {...usePermissions(api)} />
    </div>
  );
}

/** 처음 실행했을 때 한 번 */
export function PermissionsDialog({ api, onClose }: { api: PermissionsApi; onClose: () => void }) {
  const state = usePermissions(api);
  const done = !!state.list?.every((p) => p.state === "granted");
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-[520px]" showCloseButton={false} onInteractOutside={(e) => e.preventDefault()}>
        <DialogHeader>
          <DialogTitle>권한 확인</DialogTitle>
          <DialogDescription>
            {done ? "필요한 권한이 모두 허용돼 있어요." : "thuminal이 하는 일에 필요한 권한이에요. 쓰지 않을 기능의 권한은 허용하지 않아도 돼요."} 설정 → 권한에서 언제든 다시 볼 수 있어요.
          </DialogDescription>
        </DialogHeader>
        <PermissionList api={api} {...state} />
        <DialogFooter>
          <Button variant={done ? "default" : "outline"} onClick={onClose}>
            {done ? "완료" : "나중에"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
