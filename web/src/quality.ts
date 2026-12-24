import { useSyncExternalStore } from 'react';
import type { Item } from './api';

/** What the viewer picked: the original, a size (the shorter side in pixels), or let the app decide. */
export type Pref = 'auto' | 'original' | 1080 | 720 | 480;
export const SIZES = [1080, 720, 480] as const;

const KEY = 'dp.quality';
/** Rough average bitrate of what the laptop makes (Mbit/s), to match a size to the connection. */
const MBPS: Record<number, number> = { 1080: 4, 720: 2, 480: 1 };
/** Use at most this much of what the connection says it can do. */
const SHARE = 0.6;

function read(): Pref {
  try {
    const v = localStorage.getItem(KEY);
    if (v === 'auto' || v === 'original') return v;
    const n = Number(v);
    if ((SIZES as readonly number[]).includes(n)) return n as Pref;
  } catch { /* storage blocked */ }
  return 'auto';
}

let pref: Pref = read();
let version = 0;
/** Items this browser couldn't play as they are (convert), or couldn't be converted (original). */
const forced = new Map<string, 'convert' | 'original'>();
const listeners = new Set<() => void>();
const emit = () => { version++; listeners.forEach((l) => l()); };

export function setPref(p: Pref) {
  pref = p;
  try { localStorage.setItem(KEY, String(p)); } catch { /* storage blocked */ }
  emit();
}
/** This browser can't play the file as it is (format, sound): from now on this video comes converted. */
export function needConvert(id: string): boolean {
  if (forced.has(id)) return false;
  forced.set(id, 'convert');
  emit();
  return true;
}
/** The laptop couldn't convert it: play the original. */
export function noConvert(id: string) {
  if (forced.get(id) !== 'original') { forced.set(id, 'original'); emit(); }
}
export const forgetForced = () => { forced.clear(); };

const shortSide = (item: Item) => (item.media ? Math.min(item.media.w, item.media.h) : 0);
/** Whether the laptop can convert this video (it has looked at it and knows its length). */
export const convertible = (item: Item) => item.kind === 'video' && !!item.media && item.media.dur > 0;
/** Sizes worth offering: smaller than the video. */
export const sizesFor = (item: Item) => SIZES.filter((q) => q < shortSide(item));

function connectionMbps(): number | null {
  const c = (navigator as unknown as { connection?: { downlink?: number; saveData?: boolean } }).connection;
  if (!c) return null;
  if (c.saveData) return 1;
  return c.downlink && c.downlink > 0 ? c.downlink : null;
}

/** For `Auto`: the largest size that fits the connection, or null when the original does. */
function fitting(item: Item): number | null {
  const mbps = connectionMbps();
  if (mbps === null || !item.media) return null;
  const budget = mbps * SHARE;
  const original = (item.size * 8) / item.media.dur / 1e6;
  if (original <= budget) return null;
  return sizesFor(item).find((q) => MBPS[q] <= budget) ?? sizesFor(item)[sizesFor(item).length - 1] ?? null;
}

/** The size to play (the shorter side in pixels), or null for the original. */
export function choose(item: Item, p: Pref = pref): number | null {
  if (!convertible(item)) return null;
  const f = forced.get(item.id);
  if (f === 'original') return null;
  // A video the phone can't take as it is, or that failed: converted at a size that plays everywhere.
  const must = f === 'convert' || item.direct === false;
  const fallback = must ? (shortSide(item) >= 720 ? 720 : 480) : null;
  if (p === 'original') return fallback;
  if (p === 'auto') return fitting(item) ?? fallback;
  return p < shortSide(item) ? p : fallback;
}

export function useQuality(item: Item) {
  useSyncExternalStore((cb) => { listeners.add(cb); return () => listeners.delete(cb); }, () => version);
  return { pref, active: choose(item), sizes: sizesFor(item), can: convertible(item) };
}
