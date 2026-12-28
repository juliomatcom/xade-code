// Chat Markdown (GFM) via react-markdown: React elements only, never raw HTML (no rehype-raw),
// links limited to http(s) and mailto, code blocks highlighted by highlight.js (which escapes its input).

import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import css from "highlight.js/lib/languages/css";
import diff from "highlight.js/lib/languages/diff";
import go from "highlight.js/lib/languages/go";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";
import type { ComponentProps } from "react";
import ReactMarkdown from "react-markdown";
import type { Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { RemoteImage } from "./Image.tsx";
import { xadeImageId } from "./images.ts";

const LANGS: Record<string, Parameters<typeof hljs.registerLanguage>[1]> = {
  bash, css, diff, go, javascript, json, python, rust, typescript, xml, yaml,
};
for (const [name, def] of Object.entries(LANGS)) hljs.registerLanguage(name, def);
const ALIASES: Record<string, string> = { sh: "bash", shell: "bash", zsh: "bash", js: "javascript", ts: "typescript", tsx: "typescript", jsx: "javascript", py: "python", rs: "rust", html: "xml", yml: "yaml" };

function highlighted(code: string, lang: string): string | null {
  const name = ALIASES[lang] ?? lang;
  if (!hljs.getLanguage(name)) return null;
  return hljs.highlight(code, { language: name, ignoreIllegals: true }).value;
}

export function CodeBlock({ lang, text }: { lang: string; text: string }) {
  const html = highlighted(text, lang);
  return (
    <pre className="code">
      {lang && <span className="code-lang">{lang}</span>}
      {html !== null ? <code className="hljs" dangerouslySetInnerHTML={{ __html: html }} /> : <code>{text}</code>}
    </pre>
  );
}

const SAFE_URL = /^(https?:|mailto:)/i;

const components: Components = {
  // Fenced blocks arrive as <pre><code class="language-x">; inline code stays a plain <code>.
  pre({ children }) {
    return <>{children}</>;
  },
  code({ className, children }: ComponentProps<"code">) {
    const text = String(children ?? "");
    const lang = /language-([\w+-]+)/.exec(className ?? "")?.[1];
    if (lang !== undefined || text.includes("\n")) return <CodeBlock lang={(lang ?? "").toLowerCase()} text={text.replace(/\n$/, "")} />;
    return <code>{children}</code>;
  },
  a({ href, children }) {
    if (!href || !SAFE_URL.test(href)) return <>{children}</>;
    return (
      <a href={href} target="_blank" rel="noopener noreferrer">
        {children}
      </a>
    );
  },
  // Only xade-image URLs load, through the desktop relay; remote URLs and other schemes show
  // their alt text and are never fetched by the page.
  img({ src, alt }) {
    const id = xadeImageId(typeof src === "string" ? src : undefined);
    if (!id) return <>{alt ?? ""}</>;
    return <RemoteImage id={id} alt={alt ?? ""} />;
  },
  table({ children }) {
    return (
      <div className="md-table-wrap">
        <table>{children}</table>
      </div>
    );
  },
  input({ type, checked }) {
    return type === "checkbox" ? <input type="checkbox" checked={!!checked} disabled readOnly /> : null;
  },
};

export function Markdown({ text }: { text: string }) {
  return (
    <div className="md">
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={components}
        urlTransform={(u) => (SAFE_URL.test(u) || xadeImageId(u) !== null ? u : "")}
      >
        {text}
      </ReactMarkdown>
    </div>
  );
}
