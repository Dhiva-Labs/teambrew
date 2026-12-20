// /help and /help/<article>: the searchable library, and one article.
import { useEffect, useMemo, useRef, useState } from 'react';
import { Icon, icons } from '../../components/bits';
import { linkProps, navigate } from '../../router';
import { useStore } from '../../store';
import { ARTICLES, GROUPS, articleBySlug, searchArticles, type Article } from './articles';
import { renderMarkdown } from './markdown';

/** The article named in the address, if any. */
function slugFromPath(): string | null {
  const parts = location.pathname.split('/').filter(Boolean);
  return parts[0] === 'help' && parts[1] ? decodeURIComponent(parts[1]) : null;
}

function useHelpSlug(): string | null {
  const [slug, setSlug] = useState(slugFromPath);
  useEffect(() => {
    const on = () => setSlug(slugFromPath());
    window.addEventListener('popstate', on);
    return () => window.removeEventListener('popstate', on);
  }, []);
  return slug;
}

export function ArticleBody({ article, openArticle, beforeNavigate }: {
  article: Article;
  openArticle: (slug: string) => void;
  beforeNavigate?: () => void;
}) {
  const { app } = useStore();
  const nodes = useMemo(
    () => renderMarkdown(article.body, { openArticle, beforeNavigate, version: app?.version }),
    [article, openArticle, beforeNavigate, app?.version],
  );
  return <div className="help-article-body">{nodes}</div>;
}

function Library({ query }: { query: string }) {
  const hits = useMemo(() => searchArticles(query), [query]);
  if (query.trim()) {
    if (hits.length === 0) {
      return (
        <div className="empty-state help-empty">
          <p>No article matches "{query}".</p>
          <p className="muted small">Try a shorter word, like "backup", "Google" or "assign". Or read <a {...linkProps('/help/troubleshooting')}>Troubleshooting</a> and the <a {...linkProps('/help/faq')}>FAQ</a>.</p>
        </div>
      );
    }
    return (
      <ul className="help-results" aria-label="Search results">
        {hits.map((h) => (
          <li key={h.article.slug}>
            <a {...linkProps(`/help/${h.article.slug}`)} className="help-result">
              <span className="help-result-title">{h.article.title}</span>
              <span className="help-result-snippet muted small">{h.snippet}</span>
            </a>
          </li>
        ))}
      </ul>
    );
  }
  return (
    <div className="help-groups">
      {GROUPS.map((g) => {
        const list = ARTICLES.filter((a) => a.group === g);
        if (list.length === 0) return null;
        const id = `help-group-${g.toLowerCase().replace(/\W+/g, '-')}`;
        return (
          <section key={g} className="panel help-group" aria-labelledby={id}>
            <h2 id={id}>{g}</h2>
            <ul>
              {list.map((a) => (
                <li key={a.slug}>
                  <a {...linkProps(`/help/${a.slug}`)} className="help-card">
                    <span className="help-card-title">{a.title}</span>
                    <span className="muted small">{a.summary}</span>
                  </a>
                </li>
              ))}
            </ul>
          </section>
        );
      })}
    </div>
  );
}

function ArticleView({ article }: { article: Article }) {
  const i = ARTICLES.indexOf(article);
  const prev = i > 0 ? ARTICLES[i - 1] : null;
  const next = i < ARTICLES.length - 1 ? ARTICLES[i + 1] : null;
  const related = ARTICLES.filter((a) => a.group === article.group && a !== article).slice(0, 4);
  return (
    <div className="help-article-layout">
      <article className="panel help-article" aria-labelledby="h-help-article">
        <p className="muted small help-crumb">
          <a {...linkProps('/help')}>Help</a> <span aria-hidden="true">/</span> {article.group}
        </p>
        <h1 id="h-help-article">{article.title}</h1>
        {article.summary && <p className="help-lede">{article.summary}</p>}
        <ArticleBody article={article} openArticle={(s) => navigate(`/help/${s}`)} />
        <nav className="help-prevnext" aria-label="More articles">
          {prev ? <a {...linkProps(`/help/${prev.slug}`)}>‹ {prev.title}</a> : <span />}
          {next ? <a {...linkProps(`/help/${next.slug}`)}>{next.title} ›</a> : <span />}
        </nav>
      </article>
      {related.length > 0 && (
        <aside className="help-related" aria-labelledby="h-help-related">
          <h2 id="h-help-related" className="kicker">Also in {article.group}</h2>
          <ul>
            {related.map((a) => <li key={a.slug}><a {...linkProps(`/help/${a.slug}`)}>{a.title}</a></li>)}
          </ul>
        </aside>
      )}
    </div>
  );
}

export function HelpPage() {
  const slug = useHelpSlug();
  const [query, setQuery] = useState('');
  const search = useRef<HTMLInputElement>(null);
  const article = slug ? articleBySlug(slug) : undefined;

  // A new article starts at its top; the library starts with the search box.
  useEffect(() => {
    document.querySelector('.content')?.scrollTo?.({ top: 0 });
    if (!slug) search.current?.focus();
  }, [slug]);

  return (
    <div className="view help-page">
      <header className="page-header help-header">
        <h1>{article ? 'Help' : 'Help centre'}</h1>
        <p className="muted">How Crewline works, how to set it up, and what to do when something goes wrong. It's all inside the app and works offline.</p>
        <form role="search" className="help-search" onSubmit={(e) => {
          e.preventDefault();
          if (slug) navigate('/help');
        }}>
          <label className="field">
            <span className="sr">Search help</span>
            <span className="help-search-box">
              <Icon d={icons.search} size={15} />
              <input ref={search} type="search" placeholder="Search help, e.g. backup, assign, Google" value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                  if (slug) navigate('/help');
                }} />
            </span>
          </label>
        </form>
      </header>
      {slug && !article && (
        <div className="empty-state">
          <p>That help article was not found.</p>
          <p><a {...linkProps('/help')}>See every article</a></p>
        </div>
      )}
      {article ? <ArticleView article={article} /> : !slug && <Library query={query} />}
    </div>
  );
}
