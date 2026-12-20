// Help in context: the "?" button in the top bar opens the article for the
// screen you're on in a side panel; one tip per screen shows once; the
// Settings switch turns tips off.
import { useCallback, useEffect, useRef, useState } from 'react';
import { Icon } from '../../components/bits';
import { linkProps, navigate, type Route } from '../../router';
import { articleBySlug } from './articles';
import { articleForRoute, screenOf, tipForRoute } from './context';
import { ArticleBody } from './HelpPage';
import { markTipSeen, resetTips, setTipsOff, useTipPrefs } from './prefs';

const QUESTION = (
  <>
    <circle cx="12" cy="12" r="9" />
    <path d="M9.6 9.3a2.5 2.5 0 0 1 4.8.9c0 1.7-2.4 2.2-2.4 3.8M12 17.2h.01" />
  </>
);

export const HELP_ICON = QUESTION;

function HelpPanel({ slug, onSlug, onClose }: { slug: string; onSlug: (s: string) => void; onClose: () => void }) {
  const article = articleBySlug(slug);
  const closeRef = useRef<HTMLButtonElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    closeRef.current?.focus();
    bodyRef.current?.scrollTo?.({ top: 0 });
  }, [slug]);
  // Captured first, so the page's own keys (Esc on a task goes back to the
  // List, n makes a task) don't also act while the panel is in use.
  const panelRef = useRef<HTMLElement>(null);
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      } else if (panelRef.current?.contains(e.target as Node)) {
        e.stopPropagation();
      }
    };
    window.addEventListener('keydown', on, true);
    return () => window.removeEventListener('keydown', on, true);
  }, [onClose]);
  if (!article) return null;
  return (
    <aside ref={panelRef} className="help-panel" role="dialog" aria-modal="false" aria-labelledby="h-help-panel">
      <div className="help-panel-head">
        <span className="help-panel-icon" aria-hidden="true"><Icon d={QUESTION} size={16} /></span>
        <h2 id="h-help-panel" className="grow">{article.title}</h2>
        <button ref={closeRef} type="button" className="btn small" onClick={onClose} aria-label="Close help">Close</button>
      </div>
      <div className="help-panel-body" ref={bodyRef}>
        {article.summary && <p className="help-lede">{article.summary}</p>}
        <ArticleBody article={article} openArticle={onSlug} beforeNavigate={onClose} />
      </div>
      <div className="help-panel-foot">
        <a {...linkProps(`/help/${article.slug}`)} onClick={(e) => { onClose(); linkProps(`/help/${article.slug}`).onClick(e); }}>Open in the Help centre</a>
        <a {...linkProps('/help')} onClick={(e) => { onClose(); linkProps('/help').onClick(e); }}>All articles</a>
      </div>
    </aside>
  );
}

/** The top bar's "?" button, the side panel it opens, and F1 for the Help centre. */
export function HelpButton({ route }: { route: Route }) {
  const [slug, setSlug] = useState<string | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const screen = screenOf(route);
  const close = useCallback(() => {
    setSlug(null);
    trigger.current?.focus();
  }, []);

  // A new screen closes a panel left open for the last one.
  useEffect(() => setSlug(null), [screen]);

  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if (e.key !== 'F1' || e.ctrlKey || e.metaKey || e.altKey) return;
      e.preventDefault();
      if (e.shiftKey) setSlug(articleForRoute(route));
      else navigate('/help');
    };
    window.addEventListener('keydown', on);
    return () => window.removeEventListener('keydown', on);
  }, [route]);

  if (route.name === 'help') return null;
  const target = articleForRoute(route);
  const title = articleBySlug(target)?.title ?? 'Help';
  return (
    <>
      <button ref={trigger} type="button" className="hist-btn help-trigger" aria-label="Help for this page"
        title={`Help: ${title} (Shift+F1)`} aria-expanded={slug !== null}
        onClick={() => (slug ? close() : setSlug(target))}>
        <Icon d={QUESTION} size={16} />
      </button>
      {slug && <HelpPanel slug={slug} onSlug={setSlug} onClose={close} />}
    </>
  );
}

/** One tip for this screen, until it's dismissed or the screen is left. */
export function HelpTip({ route }: { route: Route }) {
  const { off, seen } = useTipPrefs();
  const tip = tipForRoute(route);
  const shown = tip && !off && !seen.includes(tip.id) ? tip : null;

  // Leaving a screen whose tip was showing counts as having seen it.
  const screen = screenOf(route);
  const prev = useRef<{ screen: string; tip: string | null } | null>(null);
  useEffect(() => {
    const last = prev.current;
    if (last && last.screen !== screen && last.tip) markTipSeen(last.tip);
    prev.current = { screen, tip: shown?.id ?? null };
  }, [screen, shown?.id]);

  if (!shown) return null;
  return (
    <div className="help-tip" role="note" aria-label="Tip">
      <span className="help-tip-label">Tip</span>
      <span className="grow">{shown.text}</span>
      <a {...linkProps(`/help/${shown.article}`)} className="help-tip-more">Learn more</a>
      <button type="button" className="btn small" onClick={() => markTipSeen(shown.id)}>Got it</button>
      <button type="button" className="btn small quiet" onClick={() => setTipsOff(true)}>Don't show tips</button>
    </div>
  );
}

/** Settings → Appearance: the tips switch. */
export function TipsSetting() {
  const { off, seen } = useTipPrefs();
  return (
    <section className="panel form" aria-labelledby="h-help-tips">
      <h2 id="h-help-tips">Tips and help</h2>
      <div className="switch-list">
        <label>
          <input type="checkbox" checked={!off} onChange={(e) => setTipsOff(!e.target.checked)} />
          <span>Show tips: one short tip per screen, shown once. The choice stays on this computer.</span>
        </label>
      </div>
      <div className="row">
        <button type="button" className="btn small" disabled={seen.length === 0 && !off} onClick={resetTips}>Show all tips again</button>
        <a {...linkProps('/help')} className="small">Open the Help centre</a>
      </div>
    </section>
  );
}
