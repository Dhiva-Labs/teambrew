import { useMemo } from 'react';
import { useFetch } from '../../store';
import type { PersonRow } from './types';

/** Everyone, removed people too (old tasks and events still name them). */
export function usePeople(): { all: PersonRow[]; live: PersonRow[]; byId: Map<string, PersonRow> } {
  const { data } = useFetch<PersonRow[]>('/api/people?deleted=1');
  return useMemo(() => {
    const all = data ?? [];
    return { all, live: all.filter((p) => !p.deleted_at && !p.disabled), byId: new Map(all.map((p) => [p.id, p])) };
  }, [data]);
}

/** `<@id>` mentions shown as `@Name`, for editing. */
export function mentionsToNames(body: string, byId: Map<string, PersonRow>): string {
  return body.replace(/<@([A-Za-z0-9-]{1,64})>/g, (_, id: string) => `@${byId.get(id)?.name ?? 'someone'}`);
}

/** `@Name` for each live person, longest names first, back to `<@id>`. */
export function namesToMentions(text: string, people: PersonRow[]): string {
  const sorted = [...people].sort((a, b) => b.name.length - a.name.length);
  let out = text;
  for (const p of sorted) {
    const esc = p.name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    out = out.replace(new RegExp(`(^|[^\\w<])@${esc}(?![\\w])`, 'g'), (_, pre: string) => `${pre}<@${p.id}>`);
  }
  return out;
}
