// 화면이 쓰는 바깥 기능 묶음. 앱 시작 코드가 어댑터를 골라 넣는다.

import type { EngineFactory, HostApi, RendererFactory } from "@thuminal/term-core";

export interface Services {
  host: HostApi;
  engines: EngineFactory;
  renderer: RendererFactory;
  /** 앱 엔진이 들고 있을 스크롤백 줄 수 */
  scrollback: number;
  /** 내 기기끼리 쓰는 기능(원격 접속 · 클립보드 공유)을 정한 적이 없으면 켠다. 개발 앱은 설치본의 포트를 빼앗지 않게 끈다 */
  turnOnDefaults?: boolean;
}
