// Markdown 미리보기 (Orca 와 같은 모양). 파일 칸이 .md 를 열면 viewers.tsx 가 React.lazy 로 이 모듈을 부른다.
//
// remark-gfm(표, 체크박스, 취소선, 자동 링크, 각주) → remark-math → HTML 원문(rehype-raw) → 거르기(rehype-sanitize)
// → heading id(rehype-slug) → 수식(rehype-katex) → 코드 색(rehype-highlight) 차례로 지난다.
// 거르기 뒤에 붙는 것(heading id, katex·hljs 마크업)은 우리가 만든 것이라 거르지 않는다.
// ```mermaid 블록은 mermaid 를 처음 필요할 때 불러와 그린다.

import "katex/dist/katex.min.css";
import "./markdown.css";

import { ImageIcon } from "@phosphor-icons/react";
import { type HostApi, isWorktreeWorkspace } from "@thuminal/term-core";
import type { Element, ElementContent } from "hast";
import { memo, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import Markdown, { type Components } from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import rehypeKatex from "rehype-katex";
import rehypeRaw from "rehype-raw";
import rehypeSanitize, { defaultSchema } from "rehype-sanitize";
import rehypeSlug from "rehype-slug";

import { useFilesSupported } from "./file-features";
import { findLinks } from "./links";
import { anchorCandidates, resolveImage, resolveLink } from "./markdown-links";
import { remarkPlugins } from "./markdown-options";
import { primaryMod } from "./platform";

/** GitHub 거르기 규칙에 몇 가지를 더 허용한다 */
const schema = {
  ...defaultSchema,
  tagNames: [...new Set([...(defaultSchema.tagNames ?? []), "details", "summary", "kbd", "sub", "sup", "ins", "input"])],
  attributes: {
    ...defaultSchema.attributes,
    // remark-math 가 수식을 code.language-math 에 math-inline / math-display 를 붙여 넘긴다
    code: [["className", /^language-./, "math-inline", "math-display"]],
    details: ["open"],
    input: [["type", "checkbox"], ["disabled", true], "checked"],
  },
};

export interface MarkdownPreviewProps {
  host: HostApi;
  worktree: string;
  /** 이 문서의 워크트리 기준 경로, 워크트리 밖 문서면 절대 경로 (상대 링크·이미지를 이 폴더 기준으로 푼다) */
  file: string;
  text: string;
  /** 앵커로 옮겨 갈 때 스크롤하는 틀 */
  scroller: () => HTMLElement | null;
  openFile: (file: string, line?: number) => void;
  /** inApp: 앱 안 브라우저 칸으로 연다 (⌘⇧+클릭, `terminalLinks` 면 ⇧ 없이) */
  openUrl: (url: string, inApp: boolean) => void;
  notice: (text: string) => void;
  /** 주소 링크를 터미널과 같은 규칙으로 연다: 누르면 앱 안 브라우저, ⇧ 를 같이 누르면 기본 브라우저 (대화 보기) */
  terminalLinks?: boolean;
}

function MarkdownPreview({ host, worktree, file, text, scroller, openFile, openUrl, notice, terminalLinks }: MarkdownPreviewProps) {
  const root = useRef<HTMLDivElement>(null);

  const goAnchor = (id: string) => {
    const el = root.current;
    if (!el) return;
    for (const c of anchorCandidates(id)) {
      const hit = el.querySelector(`[id="${CSS.escape(c)}"], [name="${CSS.escape(c)}"]`);
      if (hit) {
        hit.scrollIntoView({ block: "start" });
        return;
      }
    }
    if (id === "top") scroller()?.scrollTo({ top: 0 });
  };

  // 링크 처리는 늘 마지막 props 를 본다. components 가 바뀌면 react-markdown 이 칸을 새로 만들어 mermaid 를 다시 그리므로 묶지 않는다
  // 워크트리 workspace 면 그 경로로 `../` 가 밖으로 나가는 링크를 절대 경로로 푼다
  const wtRoot = isWorktreeWorkspace(worktree) ? worktree : undefined;
  const latest = useRef({ file, root: wtRoot, openFile, openUrl, notice, goAnchor, terminalLinks });
  latest.current = { file, root: wtRoot, openFile, openUrl, notice, goAnchor, terminalLinks };

  const components = useMemo<Components>(
    () => ({
      a: ({ node: _node, href, children, ...rest }) => (
        <a {...rest} href={href} onClick={(e) => onLink(latest.current, href, e)}>
          {children}
        </a>
      ),
      img: ({ src, alt, title }) => <MdImage host={host} worktree={worktree} docFile={file} root={wtRoot} src={typeof src === "string" ? src : undefined} alt={alt} title={title} />,
      // 글 전체가 파일 경로인 코드 조각. 손가락으로 쓰는 화면은 눌러 여는 것임을 밑줄로 알린다 (여는 것은 대화 보기가 한다)
      code: ({ node: _node, children, ...rest }) => (
        <code {...rest} data-path={(typeof children === "string" && isPathOnly(children)) || undefined}>
          {children}
        </code>
      ),
      pre: ({ node, children, ...rest }) => {
        const code = node?.children.find((c): c is Element => c.type === "element" && c.tagName === "code");
        const cls = code?.properties.className;
        if (code && Array.isArray(cls) && cls.includes("language-mermaid")) return <Mermaid code={textOf(code)} />;
        return <pre {...rest}>{children}</pre>;
      },
    }),
    [host, worktree, file, wtRoot],
  );

  return (
    <div ref={root} className="markdown-preview">
      <Markdown
        remarkPlugins={remarkPlugins}
        // 거르기가 id 앞에 user-content- 를 한 번 붙이도록 remark-rehype 는 붙이지 않는다
        remarkRehypeOptions={{ clobberPrefix: "", footnoteLabel: "각주", footnoteBackLabel: "본문으로" }}
        rehypePlugins={[rehypeRaw, [rehypeSanitize, schema], rehypeSlug, [rehypeKatex, { throwOnError: false, strict: false }], [rehypeHighlight, { plainText: ["mermaid", "math"] }]]}
        components={components}
      >
        {text}
      </Markdown>
    </div>
  );
}

function isPathOnly(text: string): boolean {
  const [hit] = findLinks(text);
  return !!hit && hit.target.kind === "path" && hit.start === 0 && hit.end === text.length;
}

export default memo(MarkdownPreview);

interface LinkHandlers {
  file: string;
  root: string | undefined;
  openFile: MarkdownPreviewProps["openFile"];
  openUrl: MarkdownPreviewProps["openUrl"];
  notice: MarkdownPreviewProps["notice"];
  goAnchor: (id: string) => void;
  terminalLinks?: boolean;
}

/** 미리보기 안 링크를 누르면: 앵커는 문서 안에서, 주소는 기본 브라우저(⌘⇧ 면 앱 안 브라우저), 파일은 파일 칸으로 */
function onLink(h: LinkHandlers, href: string | undefined, e: React.MouseEvent) {
  e.preventDefault();
  const t = resolveLink(href, h.file, h.root);
  switch (t.type) {
    case "anchor":
      h.goAnchor(t.id);
      return;
    case "url":
      h.openUrl(t.url, /^https?:/i.test(t.url) && (h.terminalLinks ? !e.shiftKey : primaryMod(e) && e.shiftKey));
      return;
    case "file":
      h.openFile(t.file, t.line);
      return;
    case "outside":
      h.notice(`워크트리 밖 파일은 열지 않아요: ${t.path}`);
      return;
  }
}

function textOf(n: Element | ElementContent): string {
  if (n.type === "text") return n.value;
  if (n.type === "element") return n.children.map(textOf).join("");
  return "";
}

// ---- 다크/라이트: <html> 의 .dark 를 따른다 (theme.ts 가 붙이고 뗀다) ----

function subscribeScheme(cb: () => void) {
  const mo = new MutationObserver(cb);
  mo.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
  return () => mo.disconnect();
}

function useDarkScheme(): boolean {
  return useSyncExternalStore(subscribeScheme, () => document.documentElement.classList.contains("dark"));
}

// ---- 이미지 ----

/**
 * 원격 이미지는 그대로. 파일 이미지(워크트리 밖은 절대 경로)는 새 데몬이면 파일 주소(`files.mediaUrl`)로 그린다.
 * 옛 데몬은 파일 읽기가 글자만 주므로 SVG 만 그리고, 나머지는 대체 글로 보인다
 */
function MdImage({ host, worktree, docFile, root, src, alt, title }: { host: HostApi; worktree: string; docFile: string; root?: string; src?: string; alt?: string; title?: string }) {
  const r = resolveImage(src, docFile, root);
  const local = r.type === "file" ? r.file : null;
  const supported = useFilesSupported(host);
  const [svg, setSvg] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [local]);
  useEffect(() => {
    setSvg(null);
    if (!local || !/\.svg$/i.test(local) || supported !== false) return;
    let alive = true;
    host.files
      .read(worktree, local)
      .then((f) => alive && !f.binary && f.text && setSvg(`data:image/svg+xml;charset=utf-8,${encodeURIComponent(f.text)}`))
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [host, worktree, local, supported]);

  if (r.type === "remote") return <img src={r.src} alt={alt} title={title} loading="lazy" />;
  if (local && supported && !failed) return <img src={host.files.mediaUrl(worktree, local)} alt={alt} title={title} loading="lazy" onError={() => setFailed(true)} />;
  if (svg) return <img src={svg} alt={alt} title={title} />;
  return (
    <span className="md-img-alt" title={local ?? src}>
      <ImageIcon />
      {alt || local || src || "이미지"}
    </span>
  );
}

// ---- mermaid ----

type MermaidApi = (typeof import("mermaid"))["default"];
let mermaidLoad: Promise<MermaidApi> | null = null;
/** mermaid 는 전역 설정 하나로 그리므로 한 번에 하나씩 그린다 */
let mermaidQueue: Promise<unknown> = Promise.resolve();
let mermaidSeq = 0;

function renderMermaid(code: string, dark: boolean): Promise<string> {
  mermaidLoad ??= import("mermaid").then((m) => m.default);
  const job = mermaidQueue.then(async () => {
    const mermaid = await mermaidLoad!;
    mermaid.initialize({ startOnLoad: false, securityLevel: "strict", theme: dark ? "dark" : "default", fontFamily: '-apple-system, BlinkMacSystemFont, "Apple SD Gothic Neo", sans-serif' });
    const id = `thm-mermaid-${++mermaidSeq}`;
    try {
      await mermaid.parse(code);
      return (await mermaid.render(id, code)).svg;
    } finally {
      // 그리다 실패하면 mermaid 가 body 에 임시 요소를 남긴다
      document.getElementById(id)?.remove();
      document.getElementById(`d${id}`)?.remove();
    }
  });
  mermaidQueue = job.catch(() => undefined);
  return job;
}

function Mermaid({ code }: { code: string }) {
  const dark = useDarkScheme();
  const [svg, setSvg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    setError(null);
    renderMermaid(code, dark).then(
      (s) => alive && setSvg(s),
      (e) => alive && setError(e instanceof Error ? e.message : String(e)),
    );
    return () => {
      alive = false;
    };
  }, [code, dark]);

  if (error)
    return (
      <div className="md-mermaid-error">
        <div>mermaid를 그리지 못했어요: {error}</div>
        <pre>
          <code>{code}</code>
        </pre>
      </div>
    );
  if (svg === null) return <div className="md-mermaid md-mermaid-loading">그리는 중…</div>;
  // mermaid 가 securityLevel strict 로 만든 SVG 다
  return <div className="md-mermaid" dangerouslySetInnerHTML={{ __html: svg }} />;
}
