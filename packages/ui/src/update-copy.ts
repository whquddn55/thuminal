import type { AppUpdate } from "@thuminal/term-core";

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
