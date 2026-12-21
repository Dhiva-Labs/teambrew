import '@fontsource/ibm-plex-sans/latin-400.css';
import '@fontsource/ibm-plex-sans/latin-500.css';
import '@fontsource/ibm-plex-sans/latin-600.css';
import '@fontsource/ibm-plex-sans/latin-ext-400.css';
import '@fontsource/ibm-plex-sans/latin-ext-600.css';
import '@fontsource/ibm-plex-mono/latin-400.css';
import '@fontsource/ibm-plex-mono/latin-500.css';
import './styles.css';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { StoreProvider } from './store';
import { applyTheme } from './theme';

// Before 0.3.0-pre.2 the app was Crewline and kept its settings in this
// browser under crewline.* keys: copy each one over once.
try {
  for (const k of Object.keys(localStorage)) {
    if (!k.startsWith('crewline.')) continue;
    const to = `teambrew.${k.slice('crewline.'.length)}`;
    if (localStorage.getItem(to) === null) localStorage.setItem(to, localStorage.getItem(k) ?? '');
    localStorage.removeItem(k);
  }
} catch {
  // Storage may be off; the defaults apply.
}
applyTheme();
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <StoreProvider>
      <App />
    </StoreProvider>
  </StrictMode>,
);
