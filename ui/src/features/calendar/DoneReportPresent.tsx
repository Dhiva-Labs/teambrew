// Present mode for "What we delivered": full screen, one chart per slide.
// Left and Right (or Page Up and Page Down, or Space) move between slides,
// Home and End jump, Escape leaves. Focus stays inside while it is open
// and goes back to the Present button after.
import { type KeyboardEvent, type ReactNode, useEffect, useRef, useState } from 'react';

export type Slide = { title: string; body: ReactNode };

export function Present({ slides, onClose }: { slides: Slide[]; onClose: () => void }) {
  const [at, setAt] = useState(0);
  const root = useRef<HTMLDivElement>(null);
  const back = useRef<Element | null>(null);
  const last = slides.length - 1;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    back.current = document.activeElement;
    const el = root.current;
    el?.focus();
    // Full screen where the window allows it; the overlay covers the app
    // either way.
    el?.requestFullscreen?.().catch(() => {});
    const left = () => {
      if (!document.fullscreenElement) onCloseRef.current();
    };
    document.addEventListener('fullscreenchange', left);
    return () => {
      document.removeEventListener('fullscreenchange', left);
      if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
      (back.current as HTMLElement | null)?.focus?.();
    };
  }, []);

  const onKeyDown = (e: KeyboardEvent) => {
    const t = e.target as HTMLElement;
    // Arrow keys inside a chart move between its points.
    if (t.closest('svg') && (e.key.startsWith('Arrow') || e.key === 'Home' || e.key === 'End')) return;
    if (t.tagName === 'SELECT') return;
    if (e.key === 'ArrowRight' || e.key === 'PageDown' || (e.key === ' ' && t === root.current)) setAt((i) => Math.min(last, i + 1));
    else if (e.key === 'ArrowLeft' || e.key === 'PageUp') setAt((i) => Math.max(0, i - 1));
    else if (e.key === 'Home') setAt(0);
    else if (e.key === 'End') setAt(last);
    else if (e.key === 'Escape') onClose();
    else if (e.key === 'Tab') {
      // Keep focus inside.
      const items = [...(root.current?.querySelectorAll<HTMLElement>('button, select, a[href], [tabindex="0"]') ?? [])];
      if (items.length === 0) return;
      const first = items[0];
      const end = items[items.length - 1];
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        end.focus();
      } else if (!e.shiftKey && document.activeElement === end) {
        e.preventDefault();
        first.focus();
      }
      return;
    } else return;
    e.preventDefault();
  };

  const s = slides[at];
  return (
    <div ref={root} className="present" role="dialog" aria-modal="true" aria-label="Present: What we delivered" tabIndex={-1} onKeyDown={onKeyDown}>
      <div className="present-bar">
        <span className="muted small" aria-live="polite">Slide {at + 1} of {slides.length}</span>
        <div className="row">
          <button type="button" className="btn small" onClick={() => setAt(Math.max(0, at - 1))} disabled={at === 0}>Previous</button>
          <button type="button" className="btn small" onClick={() => setAt(Math.min(last, at + 1))} disabled={at === last}>Next</button>
          <button type="button" className="btn small" onClick={onClose}>Exit</button>
        </div>
      </div>
      <section className="present-slide" aria-labelledby="present-title" key={at}>
        <h2 id="present-title">{s.title}</h2>
        <div className="present-body">{s.body}</div>
      </section>
      <ol className="present-dots" aria-label="Slides">
        {slides.map((x, i) => (
          <li key={x.title}>
            <button type="button" aria-label={`Slide ${i + 1}: ${x.title}`} aria-current={i === at ? 'step' : undefined} className={i === at ? 'on' : ''} onClick={() => setAt(i)} />
          </li>
        ))}
      </ol>
    </div>
  );
}
