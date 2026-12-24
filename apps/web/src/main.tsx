// 웹 화면 시작: 데몬 원격 접속에 붙는 어댑터를 골라 끼운다.
//
// 처음 여는 주소에는 `#token=…` 이 붙어 있다 (데스크톱 설정 → 원격 접속의 접속 주소).
// 토큰은 이 브라우저에 남기고 주소에서 지운다. 화면이 좁으면(폰) 모바일 화면을, 넓으면 데스크톱과 같은 화면을 띄운다.

import { createRoot } from "react-dom/client";

import { ghosttyWasmEngineForBrowser } from "@thuminal/engine-ghostty-wasm/browser";
import { webglRenderer } from "@thuminal/renderer-webgl";
import { App, appBridge, bootFail, bootFinish, bootStart, bootTrack, loadTerminalFont, MobileApp, PairScreen, type PhoneStart, registerTerminalFonts, type Services } from "@thuminal/ui";

import { WebHostApi } from "./web-host";

const TOKEN_KEY = "thuminal.remoteToken";
const UI_KEY = "thuminal.remoteUi";

/** 안드로이드 앱이 열 곳 (`#token=…&open=12`, `&ws=<워크트리 경로>`, `&new=1`(새 작업, `ws` 가 있으면 그 프로젝트)). 토큰과 함께 주소에서 지운다 */
const hash = new URLSearchParams(location.hash.slice(1));
const start: PhoneStart = { session: Number(hash.get("open")) || undefined, workspace: hash.get("ws") || undefined, create: hash.has("new") };

/** 앱이 컴퓨터를 여럿 알아 이 화면 앞에 컴퓨터 목록이 있는지 (`&list=1`). 새로 고쳐도 남게 이 탭에 적어 둔다 */
const LIST_KEY = "thuminal.hostList";
if (hash.has("token")) sessionStorage.setItem(LIST_KEY, hash.get("list") ?? "");
const hostList = sessionStorage.getItem(LIST_KEY) === "1";

function takeToken(): string | null {
  const m = location.hash.match(/token=([0-9a-f]+)/);
  if (m) {
    localStorage.setItem(TOKEN_KEY, m[1]);
    history.replaceState(null, "", location.pathname + location.search);
  }
  return localStorage.getItem(TOKEN_KEY);
}

/** 화면 폭으로 정한다. 폰에서 데스크톱 화면을 고르는 길은 두지 않는다 (좁은 화면에서 쓸 수 없고 돌아올 길도 없었다) */
function mobileUi(): boolean {
  // 예전에 남긴 선택은 지운다
  localStorage.removeItem(UI_KEY);
  // 폰을 눕히면 폭이 820px 를 넘지만 높이가 낮아 데스크톱 화면을 쓸 수 없다
  return window.matchMedia("(max-width: 820px), (max-height: 500px) and (pointer: coarse)").matches;
}

async function boot() {
  // 테마를 입히고 시작 화면을 띄운다. 데몬 목록까지 읽으면 화면이 걷는다
  bootStart();
  const root = createRoot(document.getElementById("root")!);
  const token = takeToken();
  if (!token) {
    bootFinish();
    root.render(<PairScreen onToken={(t) => (localStorage.setItem(TOKEN_KEY, t), location.reload())} />);
    return;
  }
  const engines = ghosttyWasmEngineForBrowser();
  const host = new WebHostApi(location.origin, token);
  // 글꼴은 데몬이 있는 컴퓨터에서 받아 보통 굵기 면만 기다린다 (글꼴 · 크기는 설정창에서 바꾼다. 폰은 폰 화면의 글자 크기를 쓴다)
  await Promise.all([bootTrack("엔진 불러오는 중", engines.load()), bootTrack("글꼴 불러오는 중", registerTerminalFonts(host, loadTerminalFont().family))]);
  const mobile = mobileUi();
  const services: Services = { host, engines, renderer: webglRenderer, scrollback: 10_000 };
  const forget = () => {
    localStorage.removeItem(TOKEN_KEY);
    // 안드로이드 앱이면 앱의 컴퓨터 목록에서도 지우고 목록으로 간다
    const app = appBridge();
    if (app) app.forget();
    else location.reload();
  };
  root.render(
    mobile ? (
      <MobileApp services={services} conn={host} onForget={forget} start={start} hostList={hostList} />
    ) : (
      <App services={services} conn={host} />
    ),
  );
}

boot().catch(bootFail);
