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
