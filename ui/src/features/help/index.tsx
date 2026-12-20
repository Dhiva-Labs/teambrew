// The Help centre: articles bundled in the app (./articles), the /help page,
// help in context (the top bar's "?" and a side panel), and one-time tips.
import './styles.css';
import { Icon } from '../../components/bits';
import { linkProps, type Route } from '../../router';
import { ARTICLES, articleBySlug } from './articles';
import { HELP_ICON } from './Contextual';

export { HelpPage } from './HelpPage';
export { HelpButton, HelpTip, TipsSetting, HELP_ICON } from './Contextual';
export { ARTICLES, articleBySlug, searchArticles } from './articles';

/** The sidebar's Help link. */
export function HelpNavLink({ route }: { route: Route }) {
  return (
    <a {...linkProps('/help')} className="nav-item" aria-current={route.name === 'help' ? 'page' : undefined}>
      <Icon d={HELP_ICON} />
      Help
      <kbd className="push">F1</kbd>
    </a>
  );
}

/** The top bar's location while in Help. */
export function helpCrumbs(): { label: string; to?: string }[] {
  const slug = location.pathname.split('/').filter(Boolean)[1];
  const a = slug ? articleBySlug(decodeURIComponent(slug)) : undefined;
  return a ? [{ label: 'Help', to: '/help' }, { label: a.title }] : [{ label: 'Help' }];
}

/** Articles for the quick-jump list (Ctrl+K), as label and path. */
export function helpJumpItems(): { id: string; label: string; path: string }[] {
  return [
    { id: 'help-home', label: 'Help centre', path: '/help' },
    ...ARTICLES.map((a) => ({ id: `help-${a.slug}`, label: `Help: ${a.title}`, path: `/help/${a.slug}` })),
  ];
}
