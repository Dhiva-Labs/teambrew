// The Help library: short markdown articles bundled into the app at build
// time, so Help works offline and never fetches anything.
//
// Each file in ./articles is `NN-slug.md` (NN sets the order) and starts with
// a small header:
//
//   ---
//   title: Getting started
//   summary: One line shown in the list and in search results.
//   group: Basics
//   keywords: words, people, might, search, for
//   ---

export type Article = {
  slug: string;
  title: string;
  summary: string;
  group: string;
  keywords: string[];
  body: string;
  order: number;
};

/** The groups, in the order the library shows them. */
export const GROUPS = ['Basics', 'Planning', 'Team', 'Connections', 'Your data', 'Reference'] as const;

const files = import.meta.glob<string>('./articles/*.md', { query: '?raw', import: 'default', eager: true });

export function parseArticle(path: string, raw: string): Article {
  const name = path.split('/').pop()!.replace(/\.md$/, '');
  const m = /^(\d+)-(.+)$/.exec(name);
  const order = m ? Number(m[1]) : 999;
  const slug = m ? m[2] : name;
  const meta: Record<string, string> = {};
  let body = raw.replace(/\r\n/g, '\n');
  const head = /^---\n([\s\S]*?)\n---\n/.exec(body);
  if (head) {
    for (const line of head[1].split('\n')) {
      const i = line.indexOf(':');
      if (i > 0) meta[line.slice(0, i).trim()] = line.slice(i + 1).trim();
    }
    body = body.slice(head[0].length);
  }
  return {
    slug,
    title: meta.title ?? slug,
    summary: meta.summary ?? '',
    group: meta.group ?? 'Reference',
    keywords: (meta.keywords ?? '').split(',').map((k) => k.trim().toLowerCase()).filter(Boolean),
    body: body.trim(),
    order,
  };
}

export const ARTICLES: Article[] = Object.entries(files)
  .map(([path, raw]) => parseArticle(path, raw))
  .sort((a, b) => a.order - b.order);

const BY_SLUG = new Map(ARTICLES.map((a) => [a.slug, a]));

export function articleBySlug(slug: string): Article | undefined {
  return BY_SLUG.get(slug);
}

/** The body as plain words, for search and snippets. */
function plain(body: string): string {
  return body
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/\[\[([^\]]+)\]\]/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/\{\{[a-z-]+\}\}/g, ' ')
    .replace(/[#>*_`|]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

const PLAIN = new Map(ARTICLES.map((a) => [a.slug, plain(a.body)]));

export type Hit = { article: Article; score: number; snippet: string };

/** Articles matching every word of the query, best first. */
export function searchArticles(query: string): Hit[] {
  const words = query.toLowerCase().split(/\s+/).map((w) => w.replace(/[^\p{L}\p{N}.-]/gu, '')).filter(Boolean);
  if (words.length === 0) return [];
  const hits: Hit[] = [];
  for (const a of ARTICLES) {
    const text = PLAIN.get(a.slug) ?? '';
    const lower = text.toLowerCase();
    const title = a.title.toLowerCase();
    const summary = a.summary.toLowerCase();
    let score = 0;
    let all = true;
    for (const w of words) {
      let s = 0;
      if (title.includes(w)) s += 10;
      if (a.keywords.some((k) => k.includes(w))) s += 6;
      if (summary.includes(w)) s += 4;
      if (lower.includes(w)) s += 1 + Math.min(4, lower.split(w).length - 2);
      if (s === 0) {
        all = false;
        break;
      }
      score += s;
    }
    if (!all) continue;
    hits.push({ article: a, score, snippet: snippet(text, words) || a.summary });
  }
  return hits.sort((x, y) => y.score - x.score || x.article.order - y.article.order);
}

function snippet(text: string, words: string[]): string {
  const lower = text.toLowerCase();
  let at = -1;
  for (const w of words) {
    at = lower.indexOf(w);
    if (at >= 0) break;
  }
  if (at < 0) return '';
  const start = Math.max(0, text.lastIndexOf(' ', Math.max(0, at - 60)) + 1);
  const end = Math.min(text.length, at + 120);
  return `${start > 0 ? '…' : ''}${text.slice(start, end).trim()}${end < text.length ? '…' : ''}`;
}
