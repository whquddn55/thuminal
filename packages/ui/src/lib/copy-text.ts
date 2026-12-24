import { appBridge } from "../app-bridge";

/**
 * 글을 이 기기 클립보드에 쓴다. 안드로이드 앱 WebView 는 navigator.clipboard 를 막아 앱이 이어 주고,
 * 원격 접속은 보통 http(Tailscale 주소)라 navigator.clipboard 가 없을 수 있어 그때는 옛 방식(execCommand)으로 쓴다
 */
export function copyText(text: string) {
  const app = appBridge();
  if (app) return app.copyText(text);
  if (navigator.clipboard && window.isSecureContext) {
    void navigator.clipboard.writeText(text).catch(() => copyByCommand(text));
    return;
  }
  copyByCommand(text);
}

function copyByCommand(text: string) {
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.setAttribute("readonly", "");
  Object.assign(ta.style, { position: "fixed", top: "0", left: "0", opacity: "0" });
  // 대화 상자가 열려 있으면 그 안에 둔다. 밖에 두면 대화 상자가 포커스를 도로 가져가 고른 글이 풀린다
  (document.querySelector("[role=dialog]") ?? document.body).appendChild(ta);
  ta.select();
  document.execCommand("copy");
  ta.remove();
}
