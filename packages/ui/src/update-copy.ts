import type { AppUpdate, AppUpdateStatus, RemoteHostState } from "@thuminal/term-core";

/** 업데이트 확인 창의 안내문. 데몬이 다시 시작되는지 알면 그대로 말하고, 모르면 조건부로 알린다 */
export function updateConfirmBody(update: Pick<AppUpdate, "current" | "daemon_restart">): string {
  const current = `지금 버전은 ${update.current}예요.`;
  if (update.daemon_restart === true) {
    return `${current} 업데이트하면 앱과 터미널 쪽(데몬)이 새 버전으로 다시 시작돼요. 화면 내용과 claude 대화는 이어지지만 실행 중이던 프로그램(개발 서버 등)은 다시 실행해야 해요.`;
  }
  if (update.daemon_restart === false) {
    return `${current} 업데이트하면 앱만 다시 시작돼요. 터미널 쪽(데몬)은 그대로라 열린 터미널과 실행 중이던 프로그램(개발 서버 등)도 계속 돌아가요.`;
  }
  return `${current} 업데이트하면 앱이 다시 시작돼요. 터미널 쪽(데몬)이 이번 업데이트에서 바뀌는지는 지금 확인하지 못했어요. 데몬이 바뀌면 터미널도 다시 시작되는데, 화면 내용과 claude 대화는 이어지지만 실행 중이던 프로그램(개발 서버 등)은 다시 실행해야 해요.`;
}

/** 다른 컴퓨터를 업데이트하기 전에 묻는 글. 그 컴퓨터의 데몬이 바뀌는지는 여기서 알 수 없어 조건부로 알린다 */
export function hostUpdateBody(names: string[]): string {
  const who = names.length > 1 ? `${names.join(", ")}의 thuminal 앱이 각자` : "그 컴퓨터의 thuminal 앱이";
  return `${who} 새 버전을 내려받아 설치하고 다시 켜져요. 앱이 꺼져 있으면 먼저 켜요. 터미널 쪽(데몬)도 바뀌면 터미널이 다시 시작돼요. 화면 내용과 claude 대화는 이어지지만 실행 중이던 프로그램(개발 서버 등)은 다시 실행해야 해요.`;
}

/** 다른 컴퓨터의 업데이트 진행 한 줄. 보일 것이 없으면 null */
export function hostUpdateLabel(u: AppUpdateStatus | undefined, state: RemoteHostState = "connected"): string | null {
  switch (u?.phase) {
    case "waiting":
      return "앱이 켜지기를 기다리는 중…";
    case "checking":
      return "새 버전을 확인하는 중…";
    case "downloading":
      return `${u.version ?? "새 버전"} 내려받는 중 · ${u.percent ?? 0}%`;
    case "installing":
      if (state !== "connected") return `${u.version ?? "새 버전"} 버전으로 다시 켜지는 중…`;
      return `${u.version ?? "새 버전"} 설치하는 중… 그 컴퓨터 화면에서 암호나 관리자 승인을 물을 수 있어요.`;
    case "failed":
      return `업데이트하지 못했어요: ${u.error ?? "까닭을 알 수 없어요"}`;
    default:
      return null;
  }
}
