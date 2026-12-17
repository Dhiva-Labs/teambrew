// A small, safe markdown subset for comments. It builds React elements, so
// nothing in a comment is ever parsed as HTML: raw HTML shows as text, and
// links are only http, https or mailto, opened with
// rel="noopener noreferrer nofollow". Supported: paragraphs and line breaks,
// **bold**, *italic* or _italic_, `code`, fenced code blocks, [text](url),
// bare http(s) links, "- " and "1. " lists, and @mentions stored as <@id>.
import type { ReactNode } from 'react';

const SAFE_URL = /^(https?:\/\/|mailto:)[^\s<>"']+$/i;

export function safeUrl(url: string): string | null {
  const u = url.trim();
  return SAFE_URL.test(u) ? u : null;
}

type Ctx = { mention: (id: string) => string; key: { n: number }; inLink?: boolean };

function link(href: string, children: ReactNode, ctx: Ctx): ReactNode {
  return (
    <a key={ctx.key.n++} href={href} target="_blank" rel="noopener noreferrer nofollow">
      {children}
    </a>
  );
}

// Order matters: code first (nothing inside it is parsed), then mentions,
// links, bold, italic and bare URLs.
const INLINE =
  /(`[^`\n]+`)|<@([A-Za-z0-9-]{1,64})>|\[([^\]\n]{1,300})\]\(([^)\s]{1,2000})\)|\*\*([^*\n]+?)\*\*|(?<![\w*])\*([^*\n]+?)\*(?!\w)|(?<![\w_])_([^_\n]+?)_(?!\w)|(https?:\/\/[^\s<>"')\]]+)/g;

function inline(text: string, ctx: Ctx): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  for (const m of text.matchAll(INLINE)) {
    const i = m.index ?? 0;
    if (i > last) out.push(text.slice(last, i));
    last = i + m[0].length;
    const k = ctx.key.n++;
    if (m[1]) out.push(<code key={k}>{m[1].slice(1, -1)}</code>);
    else if (m[2]) out.push(<span key={k} className="mention">@{ctx.mention(m[2])}</span>);
    else if (m[3] !== undefined) {
      const href = ctx.inLink ? null : safeUrl(m[4]);
      // A link's text never holds another link.
      out.push(href ? link(href, inline(m[3], { ...ctx, inLink: true }), ctx) : m[0]);
    } else if (m[5]) out.push(<strong key={k}>{inline(m[5], ctx)}</strong>);
    else if (m[6] || m[7]) out.push(<em key={k}>{inline(m[6] ?? m[7], ctx)}</em>);
    else if (m[8]) {
      const href = ctx.inLink ? null : safeUrl(m[8]);
      out.push(href ? link(href, m[8], ctx) : m[8]);
    }
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

function withBreaks(lines: string[], ctx: Ctx): ReactNode[] {
  const out: ReactNode[] = [];
  lines.forEach((l, i) => {
    if (i > 0) out.push(<br key={ctx.key.n++} />);
    out.push(...inline(l, ctx));
  });
  return out;
}

/** The comment `src` as React elements. */
export function renderMarkdown(src: string, mention: (id: string) => string): ReactNode[] {
  const ctx: Ctx = { mention, key: { n: 0 } };
  const lines = src.replace(/\r\n?/g, '\n').split('\n');
  const blocks: ReactNode[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (line.trim() === '') {
      i++;
      continue;
    }
    if (line.trimStart().startsWith('```')) {
      const body: string[] = [];
      i++;
      while (i < lines.length && !lines[i].trimStart().startsWith('```')) body.push(lines[i++]);
      i++;
      blocks.push(<pre key={ctx.key.n++}><code>{body.join('\n')}</code></pre>);
      continue;
    }
    const bullet = /^\s*[-*]\s+(.*)$/;
    const numbered = /^\s*\d{1,3}[.)]\s+(.*)$/;
    let list = false;
    for (const [re, Tag] of [[bullet, 'ul'], [numbered, 'ol']] as const) {
      if (re.test(line)) {
        list = true;
        const items: ReactNode[] = [];
        while (i < lines.length && re.test(lines[i])) {
          items.push(<li key={ctx.key.n++}>{inline(lines[i].replace(re, '$1'), ctx)}</li>);
          i++;
        }
        blocks.push(<Tag key={ctx.key.n++}>{items}</Tag>);
        break;
      }
    }
    if (!list) {
      const para: string[] = [];
      while (
        i < lines.length &&
        lines[i].trim() !== '' &&
        !lines[i].trimStart().startsWith('```') &&
        !bullet.test(lines[i]) &&
        !numbered.test(lines[i])
      ) {
        para.push(lines[i].replace(/^#{1,6}\s+/, ''));
        i++;
      }
      blocks.push(<p key={ctx.key.n++}>{withBreaks(para, ctx)}</p>);
    }
  }
  return blocks;
}

export function Markdown({ src, mention }: { src: string; mention: (id: string) => string }) {
  return <div className="md">{renderMarkdown(src, mention)}</div>;
}
