import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import ReactMarkdown from "react-markdown";
import { describe, expect, it } from "vitest";

import { remarkPlugins } from "../src/markdown-options";

const html = (text: string) => renderToStaticMarkup(createElement(ReactMarkdown, { remarkPlugins }, text));

describe("대화 · 문서 markdown", () => {
  it("범위의 한 ~ 를 취소선으로 만들지 않는다", () => {
    const out = html("01~02, 03~04");
    expect(out).toContain("01~02, 03~04");
    expect(out).not.toContain("<del>");
  });

  it("~~ 는 취소선으로 남긴다", () => {
    expect(html("~~지움~~")).toContain("<del>지움</del>");
  });
});
