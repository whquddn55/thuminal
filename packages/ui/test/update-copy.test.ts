import { describe, expect, it } from "vitest";

import { updateConfirmBody } from "../src/update-copy";

describe("업데이트 확인 안내문", () => {
  it("데몬이 그대로면 앱만 다시 시작한다고 알린다", () => {
    const body = updateConfirmBody({ current: "0.1.40", daemon_restart: false });
    expect(body).toContain("지금 버전은 0.1.40예요.");
    expect(body).toContain("앱만 다시 시작돼요");
    expect(body).toContain("터미널 쪽(데몬)은 그대로");
    expect(body).not.toContain("새 버전으로 다시 시작");
  });

  it("데몬이 바뀌면 터미널도 다시 시작한다고 알린다", () => {
    const body = updateConfirmBody({ current: "0.1.40", daemon_restart: true });
    expect(body).toContain("앱과 터미널 쪽(데몬)이 새 버전으로 다시 시작돼요");
    expect(body).toContain("실행 중이던 프로그램(개발 서버 등)은 다시 실행해야 해요");
    expect(body).not.toContain("앱만");
  });

  it("판별하지 못하면 확인하지 못했다고 알린다", () => {
    const body = updateConfirmBody({ current: "0.1.40", daemon_restart: null });
    expect(body).toContain("앱이 다시 시작돼요");
    expect(body).toContain("지금 확인하지 못했어요");
    expect(body).toContain("데몬이 바뀌면 터미널도 다시 시작되는데");
  });
});
