import type { Album, Item } from './api';

export type TagState = 'inc' | 'exc';
export interface Filter {
  q: string;
  tags: Record<string, TagState>;
  mode: 'all' | 'any';
}
export const emptyFilter: Filter = { q: '', tags: {}, mode: 'all' };

export const tagFilterActive = (f: Filter) => Object.keys(f.tags).length > 0;

export function matchesTags(tags: string[], f: Filter): boolean {
  const inc: string[] = [], exc: string[] = [];
  for (const [t, s] of Object.entries(f.tags)) (s === 'inc' ? inc : exc).push(t);
  if (exc.some((t) => tags.includes(t))) return false;
  if (inc.length === 0) return true;
  return f.mode === 'all' ? inc.every((t) => tags.includes(t)) : inc.some((t) => tags.includes(t));
}

/** Off → must have → off, or off → excluded → off. */
export function toggleTag(f: Filter, tag: string, to: TagState): Filter {
  const tags = { ...f.tags };
  if (tags[tag] === to) delete tags[tag]; else tags[tag] = to;
  return { ...f, tags };
}

/** For each tag, how many of `sets` (tags of each album or item) are left when it is picked too. */
export function tagCounts(sets: string[][], f?: Filter): Record<string, number> {
  const base = !f || f.mode === 'all' ? f : { ...f, tags: Object.fromEntries(Object.entries(f.tags).filter(([, s]) => s === 'exc')) };
  const n: Record<string, number> = {};
  for (const tags of sets) if (!base || matchesTags(tags, base)) for (const t of tags) n[t] = (n[t] ?? 0) + 1;
  return n;
}

/** Tags containing the text; those starting with it first. */
export function searchTags(tags: string[], text: string): string[] {
  const q = text.trim().replace(/^#+/, '').toLowerCase().replace(/\s+/g, ' ');
  const hit = tags.filter((t) => t.includes(q));
  return [...hit.filter((t) => t.startsWith(q)), ...hit.filter((t) => !t.startsWith(q))];
}

export function matchesAlbum(a: Pick<Album, 'name' | 'tags'>, f: Filter): boolean {
  const q = f.q.trim().toLowerCase();
  if (q && !a.name.toLowerCase().includes(q) && !a.tags.some((t) => t.toLowerCase().includes(q))) return false;
  return matchesTags(a.tags, f);
}

export const matchesItem = (i: Item, f: Filter) => matchesTags(i.tags, f);

export function albumMeta(count: number, photos: number, videos: number): string {
  const parts = [String(count)];
  if (photos) parts.push(`${photos} photo${photos === 1 ? '' : 's'}`);
  if (videos) parts.push(`${videos} video${videos === 1 ? '' : 's'}`);
  return parts.join(' · ');
}

export const formatSize = (n: number) =>
  n >= 1 << 30 ? (n / (1 << 30)).toFixed(1) + ' GB' : n >= 1 << 20 ? (n / (1 << 20)).toFixed(1) + ' MB' : Math.max(1, Math.round(n / 1024)) + ' KB';

/** "4:32", or "1:23:45" from an hour on. */
export function formatDuration(seconds: number): string {
  const s = Math.round(seconds), h = Math.floor(s / 3600), min = Math.floor((s % 3600) / 60), sec = s % 60;
  return h ? `${h}:${String(min).padStart(2, '0')}:${String(sec).padStart(2, '0')}` : `${min}:${String(sec).padStart(2, '0')}`;
}

/** "1920×1080 · 1080p · 1:23:45" for the viewer's title line. */
export function mediaInfo(m: NonNullable<Item['media']>): string {
  const parts = [`${m.w}×${m.h}`];
  if (m.label !== `${m.h}p`) parts.push(m.label);
  if (m.dur > 0) parts.push(formatDuration(m.dur));
  return parts.join(' · ');
}

/** "12 Mar 2026" in the phone's own time zone and language; empty when no date is known (0). */
export const formatDate = (seconds: number) =>
  seconds > 0 ? new Date(seconds * 1000).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' }) : '';

/** Second line of a media row: "Video · 1080p · 4:32", "Photo · 4032×3024", then its own tags. */
export function itemDetail(i: Item): string {
  const m = i.media && i.media.w > 0 ? i.media : null; // w == 0: looked at, but unreadable
  const parts = [i.kind === 'video' ? 'Video' : 'Photo'];
  if (m && i.kind === 'video') {
    if (m.label) parts.push(m.label);
    if (m.dur > 0) parts.push(formatDuration(m.dur));
  } else if (m) {
    parts.push(`${m.w}×${m.h}`);
  }
  for (const t of i.tags) parts.push('#' + t);
  return parts.join(' · ');
}
