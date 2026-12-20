// The markdown subset Help articles use, built as React elements: nothing in
// an article is ever parsed as HTML, so raw HTML shows as text.
//
// Blocks: ## and ### headings, paragraphs, "- " and "1. " lists, tables,
// "> " callouts (starting **Tip:**, **Note:** or **Coming soon:**), fenced
// code, and {{shortcuts}} on its own line (the live shortcut list).
// Inline: `code`, **bold**, *italic*, [[Ctrl+K]] for keys, {{soon}} for a
// "Coming soon" badge, {{version}} for this build, and [text](target) where
// target is an in-app path (/people), another article (help:backups) or an
// http(s) address (opens outside the app).
import type { ReactNode } from 'react';
import { SHORTCUT_GROUPS } from '../../components/Shortcuts';
import { linkProps } from '../../router';

export type RenderCtx = {
  /** Open another article (the page navigates, the side panel swaps). */
  openArticle: (slug: string) => void;
  /** Close a side panel before following an in-app link. */
  beforeNavigate?: () => void;
  version?: string;
};

type Ctx = RenderCtx & { key: { n: number } };

const SAFE_EXTERNAL = /^https?:\/\/[^\s<>"']+$/i;
const IN_APP = /^\/[A-Za-z0-9\-_/#?=&.]*$/;

function link(target: string, children: ReactNode, ctx: Ctx): ReactNode {
  const k = ctx.key.n++;
  if (target.startsWith('help:')) {
    const slug = target.slice(5);
    return (
      <a key={k} href={`/help/${slug}`} onClick={(e) => {
        if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
        e.preventDefault();
        ctx.openArticle(slug);
      }}>{children}</a>
    );
  }
  if (IN_APP.test(target)) {
    const p = linkProps(target);
    return (
      <a key={k} href={p.href} onClick={(e) => {
        ctx.beforeNavigate?.();
        p.onClick(e);
      }}>{children}</a>
    );
  }
  if (SAFE_EXTERNAL.test(target)) {
    return <a key={k} href={target} target="_blank" rel="noopener noreferrer nofollow">{children}</a>;
  }
  return <span key={k}>{children}</span>;
}

// Order matters: code first (nothing inside it is parsed).
const INLINE =
  /(`[^`\n]+`)|\[\[([^\]\n]{1,40})\]\]|\{\{(soon|version)\}\}|\[([^\]\n]{1,200})\]\(([^)\s]{1,500})\)|\*\*([^*\n]+?)\*\*|(?<![\w*])\*([^*\n]+?)\*(?!\w)/g;

function keys(spec: string, k: number): ReactNode {
  // "Ctrl+K" is one key press; "g then l" two.
  const parts = spec.split(' then ');
  return (
    <span key={k} className="help-keys">
      {parts.map((p, i) => (
        <span key={i}>{i > 0 && <span className="muted"> then </span>}<kbd>{p}</kbd></span>
      ))}
    </span>
  );
}

export function inline(text: string, ctx: Ctx): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  for (const m of text.matchAll(INLINE)) {
    const i = m.index ?? 0;
    if (i > last) out.push(text.slice(last, i));
    last = i + m[0].length;
    const k = ctx.key.n++;
    if (m[1]) out.push(<code key={k}>{m[1].slice(1, -1)}</code>);
    else if (m[2]) out.push(keys(m[2], k));
    else if (m[3] === 'soon') out.push(<span key={k} className="help-soon">Coming soon</span>);
    else if (m[3] === 'version') out.push(<span key={k} className="mono">{ctx.version ?? 'this version'}</span>);
    else if (m[4] !== undefined) out.push(link(m[5], inline(m[4], ctx), ctx));
    else if (m[6]) out.push(<strong key={k}>{inline(m[6], ctx)}</strong>);
    else if (m[7]) out.push(<em key={k}>{inline(m[7], ctx)}</em>);
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

export function headingId(text: string): string {
  return text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, '-').replace(/^-|-$/g, '');
}

function cells(row: string): string[] {
  return row.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map((c) => c.trim());
}

function ShortcutTables() {
  return (
    <>
      {SHORTCUT_GROUPS.map((g) => (
        <div key={g.id} className="help-table-wrap">
          <table className="help-table">
            <caption>{g.title}</caption>
            <tbody>
              {g.rows.map(([k, v]) => (
                <tr key={k}>
                  <th scope="row">{keys(k, 0)}</th>
                  <td>{v}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ))}
    </>
  );
}

const CALLOUT = /^\*\*(Tip|Note|Coming soon|Careful):\*\*\s*/;

export function renderMarkdown(src: string, rc: RenderCtx): ReactNode[] {
  const ctx: Ctx = { ...rc, key: { n: 0 } };
  const lines = src.replace(/\r\n/g, '\n').split('\n');
  const out: ReactNode[] = [];
  let i = 0;
  const isBlockStart = (l: string) =>
    /^(#{2,4}) /.test(l) || /^\s*[-*] /.test(l) || /^\s*\d+\. /.test(l) || l.startsWith('|') || l.startsWith('>') || l.startsWith('```') || l.trim() === '{{shortcuts}}';
  while (i < lines.length) {
    const line = lines[i];
    if (line.trim() === '') { i++; continue; }
    const k = ctx.key.n++;
    const h = /^(#{2,4}) (.+)$/.exec(line);
    if (h) {
      const level = h[1].length;
      const Tag = (level === 2 ? 'h2' : level === 3 ? 'h3' : 'h4') as 'h2' | 'h3' | 'h4';
      out.push(<Tag key={k} id={`help-${headingId(h[2])}`}>{inline(h[2], ctx)}</Tag>);
      i++;
      continue;
    }
    if (line.trim() === '{{shortcuts}}') {
      out.push(<ShortcutTables key={k} />);
      i++;
      continue;
    }
    if (line.startsWith('```')) {
      const body: string[] = [];
      i++;
      while (i < lines.length && !lines[i].startsWith('```')) body.push(lines[i++]);
      i++;
      out.push(<pre key={k} className="help-code"><code>{body.join('\n')}</code></pre>);
      continue;
    }
    if (line.startsWith('|')) {
      const rows: string[] = [];
      while (i < lines.length && lines[i].startsWith('|')) rows.push(lines[i++]);
      const head = cells(rows[0]);
      const body = rows.slice(rows[1] && /^\|?\s*:?-+/.test(rows[1]) ? 2 : 1).map(cells);
      out.push(
        <div key={k} className="help-table-wrap">
          <table className="help-table">
            <thead><tr>{head.map((c, j) => <th key={j} scope="col">{inline(c, ctx)}</th>)}</tr></thead>
            <tbody>{body.map((r, j) => <tr key={j}>{r.map((c, n) => <td key={n}>{inline(c, ctx)}</td>)}</tr>)}</tbody>
          </table>
        </div>,
      );
      continue;
    }
    if (line.startsWith('>')) {
      const body: string[] = [];
      while (i < lines.length && lines[i].startsWith('>')) body.push(lines[i++].replace(/^>\s?/, ''));
      let text = body.join(' ');
      const m = CALLOUT.exec(text);
      const kind = m ? m[1].toLowerCase().replace(' ', '-') : 'note';
      if (m) text = text.slice(m[0].length);
      out.push(
        <div key={k} className={`help-callout help-callout-${kind}`}>
          {m && <strong className="help-callout-label">{m[1]}</strong>}
          <p>{inline(text, ctx)}</p>
        </div>,
      );
      continue;
    }
    const ul = /^\s*[-*] /.test(line);
    const ol = /^\s*\d+\. /.test(line);
    if (ul || ol) {
      const items: string[] = [];
      const re = ul ? /^\s*[-*] / : /^\s*\d+\. /;
      while (i < lines.length && re.test(lines[i])) {
        let item = lines[i++].replace(re, '');
        // Indented continuation lines join their item.
        while (i < lines.length && /^\s{2,}\S/.test(lines[i]) && !re.test(lines[i])) item += ` ${lines[i++].trim()}`;
        items.push(item);
      }
      const lis = items.map((t, j) => <li key={j}>{inline(t, ctx)}</li>);
      out.push(ul ? <ul key={k}>{lis}</ul> : <ol key={k}>{lis}</ol>);
      continue;
    }
    const para: string[] = [];
    while (i < lines.length && lines[i].trim() !== '' && (para.length === 0 || !isBlockStart(lines[i]))) para.push(lines[i++]);
    out.push(<p key={k}>{inline(para.join(' '), ctx)}</p>);
  }
  return out;
}
