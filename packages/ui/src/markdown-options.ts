import type { Options } from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";

/**
 * 대화 · 문서 markdown 의 remark 플러그인.
 * remark-gfm 은 기본으로 한 `~` 도 취소선으로 본다. 그러면 `01~02, 03~04` 같은 범위가
 * `01` + 취소선(`02, 03`) + `04` 로 그려진다. 취소선은 `~~` 로만 쓰게 한다.
 */
export const remarkPlugins: Options["remarkPlugins"] = [[remarkGfm, { singleTilde: false }], remarkMath];
