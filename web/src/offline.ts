import { useEffect, useState, useSyncExternalStore } from 'react';
import { ApiError, baseOf, type Item, type Library, type Sub } from './api';

/**
 * Offline copies: photos and videos of the Library (never Private) that this phone keeps itself, so they can be
 * opened when the PC can't be reached. The page does the saving, into the browser's own storage (IndexedDB);
 * the service worker is not involved and still never stores anything from /api.
 *
 * A file is fetched in pieces (Range), each piece is stored as it arrives, so an interrupted download carries on
 * where it stopped. Playing is from a blob made of those pieces.
 */

const LIB = baseOf('library');
const CHUNK = 8 << 20;
/** Videos kept only because they were watched (not saved on purpose) take at most this much; the least recently used go first. */
const AUTO_CAP = 4 * 2 ** 30;
/** Never fill the phone: this much of the browser's quota stays free. */
export const MARGIN = 300 << 20;
const AUTO_KEY = 'dp.offline.auto';
const enc = encodeURIComponent;

export type State = 'queued' | 'downloading' | 'paused' | 'done' | 'error';
export interface Saved {
  id: string;
  /** What the library said about it when it was saved. */
  item: Item;
  albumId: string;
  albumName: string;
  size: number;
  have: number;
  chunks: number;
  state: State;
  /** Saved on purpose (an item or a whole album). Not pinned = saved while watching, and may be dropped to make room. */
  pinned: boolean;
  error?: string;
  added: number;
  /** Last time it was opened or saved: the order for making room. */
  used: number;
  /** Seconds where a video was left. */
  pos: number;
}
interface StoredSub { sub: Sub; text: string }

/** Anything that is not worth retrying; the message is shown to the person. */
class Cant extends Error {}

/* ---------- storage ---------- */

export const supported = () => typeof indexedDB !== 'undefined' && window.isSecureContext && 'serviceWorker' in navigator;

let dbp: Promise<IDBDatabase> | undefined;
const db = () => (dbp ??= new Promise<IDBDatabase>((resolve, reject) => {
  const r = indexedDB.open('dp-offline', 1);
  r.onupgradeneeded = () => {
    r.result.createObjectStore('items', { keyPath: 'id' });
    for (const s of ['chunks', 'thumbs', 'subs']) r.result.createObjectStore(s);
  };
  r.onsuccess = () => resolve(r.result);
  r.onerror = () => reject(r.error);
}));
const wrap = <T,>(r: IDBRequest<T>) => new Promise<T>((resolve, reject) => { r.onsuccess = () => resolve(r.result); r.onerror = () => reject(r.error); });
const store = async (name: string, mode: IDBTransactionMode) => (await db()).transaction(name, mode).objectStore(name);
const dbGet = async <T,>(s: string, k: IDBValidKey) => wrap<T | undefined>((await store(s, 'readonly')).get(k));
const dbPut = async (s: string, v: unknown, k?: IDBValidKey) => {
  const st = await store(s, 'readwrite');
  await wrap(k === undefined ? st.put(v) : st.put(v, k));
};
const dbDel = async (s: string, k: IDBValidKey | IDBKeyRange) => { await wrap((await store(s, 'readwrite')).delete(k)); };
const chunkRange = (id: string) => IDBKeyRange.bound([id, 0], [id, Number.MAX_SAFE_INTEGER]);

/* ---------- state ---------- */

const recs = new Map<string, Saved>();
const names = new Map<string, string>();
const queue: string[] = [];
let version = 0;
const subs = new Set<() => void>();
const emit = () => { version++; subs.forEach((f) => f()); };
const subscribe = (f: () => void) => { subs.add(f); return () => { subs.delete(f); }; };
const persist = (r: Saved) => dbPut('items', r).catch(() => {});
const patch = (r: Saved, p: Partial<Saved>) => { Object.assign(r, p); emit(); };

let ready: Promise<void> | undefined;
/** Read what is saved (once). */
export const load = () => (ready ??= (async () => {
  if (!supported()) return;
  try {
    const all = await wrap<Saved[]>((await store('items', 'readonly')).getAll());
    for (const r of all) {
      if (r.state === 'downloading' || r.state === 'queued') r.state = 'paused'; // the page was closed in the middle
      recs.set(r.id, r);
    }
    emit();
  } catch { /* storage unavailable: nothing is saved */ }
})());

export const canSave = (i: Item) => i.playable && i.size > 0 && (i.kind === 'image' || i.direct !== false);
export const rememberNames = (lib: Library) => { for (const a of lib.albums) names.set(a.id, a.name); };
export const get = (id: string) => recs.get(id);
export const hasAny = async () => { await load(); return [...recs.values()].some((r) => r.state === 'done'); };
export const autoOn = () => { try { return localStorage.getItem(AUTO_KEY) !== '0'; } catch { return true; } };
export const setAuto = (on: boolean) => { try { localStorage.setItem(AUTO_KEY, on ? '1' : '0'); } catch { /* storage blocked */ } emit(); };

const pending = (r: Saved) => r.state === 'queued' || r.state === 'downloading' || r.state === 'paused';

export function useOffline() {
  useSyncExternalStore(subscribe, () => version);
  return {
    all: [...recs.values()],
    get,
    bytes: [...recs.values()].reduce((n, r) => n + r.have, 0),
    inAlbum: (albumId: string) => [...recs.values()].filter((r) => r.albumId === albumId),
  };
}

/** The saving in progress, for the little panel: null when nothing is going on. */
export function progress() {
  const p = [...recs.values()].filter(pending);
  if (!p.length) return null;
  const size = p.reduce((n, r) => n + r.size, 0), have = p.reduce((n, r) => n + r.have, 0);
  const stuck = p.find((r) => r.state === 'paused');
  return { count: p.length, pct: size ? Math.min(100, Math.round((have / size) * 100)) : 0, error: stuck?.error ?? null, onPurpose: p.some((r) => r.pinned) };
}

/** How much the phone has left for this app, if it says. */
export async function space(): Promise<{ free: number; quota: number } | null> {
  try {
    const e = await navigator.storage?.estimate?.();
    if (e?.quota !== undefined && e.usage !== undefined) return { free: e.quota - e.usage, quota: e.quota };
  } catch { /* unknown */ }
  return null;
}
const room = async (need: number) => { const s = await space(); return !s || s.free - need > MARGIN; };

/* ---------- saving ---------- */

let reachable = false;
let halt = false;
let running = false;
let cur: { id: string; ctl: AbortController } | null = null;
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

const strip = (i: Item): Item => { const { resume: _r, local: _l, ...rest } = i; return rest; };

/** Add these to the saving queue. Returns how many were new. */
export function add(items: Item[], albumId: string, pinned: boolean): number {
  let fresh = 0;
  const albumName = names.get(albumId) ?? (albumId === 'unsorted' ? 'Unsorted' : 'Album');
  for (const item of items) {
    if (!canSave(item)) continue;
    const old = recs.get(item.id);
    if (old) {
      if (pinned && !old.pinned) { old.pinned = true; void persist(old); }
      if (old.state === 'error') recs.delete(item.id); // its pieces were dropped when it failed; the new record replaces it
      else continue;
    }
    const r: Saved = {
      id: item.id, item: strip(item), albumId, albumName, size: item.size, have: 0, chunks: Math.ceil(item.size / CHUNK),
      state: 'queued', pinned, added: Date.now(), used: Date.now(), pos: 0,
    };
    recs.set(r.id, r);
    queue.push(r.id);
    void persist(r);
    fresh++;
  }
  halt = false;
  emit();
  void kick();
  return fresh;
}

/** The person chose to save these. False when the phone hasn't got the room. */
export async function save(items: Item[], albumId: string, albumName?: string): Promise<{ ok: boolean; added: number }> {
  await load();
  if (albumName) names.set(albumId, albumName);
  const need = items.filter((i) => canSave(i) && !recs.get(i.id)).reduce((n, i) => n + i.size, 0);
  if (!(await room(need))) return { ok: false, added: 0 };
  void navigator.storage?.persist?.().catch(() => {}); // an installed app is usually granted this: the browser won't clear it by itself
  return { ok: true, added: add(items, albumId, true) };
}

const cheapConnection = () => {
  const c = (navigator as unknown as { connection?: { saveData?: boolean; type?: string } }).connection;
  return !(c?.saveData || c?.type === 'cellular');
};

/** A video that has been playing for a while: keep a copy, unless this is a costly connection or the phone is short of room. */
export async function autoSave(item: Item, albumId: string) {
  if (!supported() || !autoOn() || item.kind !== 'video' || !canSave(item) || !cheapConnection()) return;
  await load();
  if (recs.has(item.id)) return;
  await makeRoom(item.size);
  if (!(await room(item.size))) return;
  add([item], albumId, false);
}

async function makeRoom(need: number) {
  const mine = [...recs.values()].filter((r) => !r.pinned);
  let used = mine.reduce((n, r) => n + r.have, 0);
  const old = mine.filter((r) => r.state === 'done' && !urls.has(r.id)).sort((a, b) => a.used - b.used);
  while (used + need > AUTO_CAP && old.length) {
    const r = old.shift()!;
    used -= r.have;
    await remove([r.id]);
  }
}

function releaseWake() { void wake?.release().catch(() => {}); wake = null; }
let wake: { release: () => Promise<void> } | null = null;
async function holdScreen() {
  try { wake ??= await (navigator as unknown as { wakeLock?: { request: (t: 'screen') => Promise<{ release: () => Promise<void> }> } }).wakeLock?.request('screen') ?? null; } catch { /* not allowed */ }
}

async function kick() {
  if (running) return;
  running = true;
  await load();
  try {
    while (!halt) {
      const id = queue.shift();
      if (!id) break;
      const r = recs.get(id);
      if (!r || r.state === 'done') continue;
      await download(r);
    }
  } finally {
    running = false; cur = null; releaseWake(); emit();
  }
}

/** Start again what was waiting or stopped (back on the network, or the app came forward). */
export function resume() {
  if (!reachable || !supported()) return;
  void load().then(() => {
    halt = false;
    for (const r of recs.values()) {
      if ((r.state === 'paused' || r.state === 'queued') && !queue.includes(r.id) && cur?.id !== r.id) { r.state = 'queued'; r.error = undefined; queue.push(r.id); }
    }
    emit();
    void kick();
  });
}
/** Whether the PC can be reached (the app is signed in): downloads only run then. */
export function setReachable(on: boolean) { reachable = on; if (on) resume(); }
if (typeof window !== 'undefined') {
  window.addEventListener('online', resume);
  document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') resume(); });
}

async function fetchJson<T>(path: string, signal: AbortSignal): Promise<T> {
  const res = await fetch(path, { credentials: 'same-origin', cache: 'no-store', signal });
  if (res.status === 401) throw new ApiError('locked', 'Log in to carry on.', 401);
  if (!res.ok) throw new ApiError('http_' + res.status, 'The PC answered ' + res.status, res.status);
  return res.json() as Promise<T>;
}

async function fetchRange(id: string, start: number, end: number, signal: AbortSignal): Promise<Blob> {
  for (let attempt = 0; ; attempt++) {
    try {
      let res: Response;
      try {
        res = await fetch(`${LIB}/media/${enc(id)}`, { headers: { Range: `bytes=${start}-${end}` }, credentials: 'same-origin', cache: 'no-store', signal });
      } catch (e) {
        throw signal.aborted ? e : new ApiError('network', 'No connection.', 0);
      }
      if (res.status === 401) throw new ApiError('locked', 'Log in to carry on.', 401);
      if (res.status !== 206) throw new Cant(res.status === 404 ? 'It is no longer in the library.' : `The PC answered ${res.status}.`);
      const blob = await res.blob();
      if (blob.size !== end - start + 1) throw new ApiError('network', 'The connection dropped.', 0);
      return blob;
    } catch (e) {
      if (signal.aborted || e instanceof Cant || (e instanceof ApiError && e.code !== 'network') || attempt >= 4 || !navigator.onLine) throw e;
      await sleep(500 * 2 ** attempt);
    }
  }
}

/** The thumbnail and subtitles, small things worth having before the big file. Throws `Cant` for a video that can't be played offline. */
async function extras(r: Saved, signal: AbortSignal) {
  const t = r.item.thumb;
  if (t && !(await dbGet('thumbs', t))) {
    try {
      const res = await fetch(`${LIB}/thumb/${enc(t)}`, { credentials: 'same-origin', signal });
      if (res.ok) await dbPut('thumbs', await res.blob(), t);
    } catch (e) { if (signal.aborted) throw e; }
  }
  if (r.item.kind !== 'video' || (await dbGet('subs', r.id))) return;
  try {
    const { subs: list, silent } = await fetchJson<{ subs: Sub[]; silent: string | null }>(`${LIB}/subs/${enc(r.id)}`, signal);
    if (silent) throw new Cant(`This phone can't play its sound (${silent}).`);
    const out: StoredSub[] = [];
    for (const s of list.slice(0, 8)) {
      try {
        const res = await fetch(`${LIB}/subs/${enc(r.id)}/${enc(s.id)}`, { credentials: 'same-origin', signal });
        if (res.ok) out.push({ sub: s, text: await res.text() });
      } catch (e) { if (signal.aborted) throw e; }
    }
    await dbPut('subs', out, r.id);
  } catch (e) {
    if (signal.aborted || e instanceof Cant) throw e; // subtitles are optional; the file's own download will tell if the PC is gone
  }
}

async function download(r: Saved) {
  const ctl = new AbortController();
  cur = { id: r.id, ctl };
  patch(r, { state: 'downloading', error: undefined });
  void persist(r);
  if (r.pinned) void holdScreen();
  try {
    await extras(r, ctl.signal);
    for (let i = Math.floor(r.have / CHUNK); i < r.chunks; i++) {
      const start = i * CHUNK, end = Math.min(r.size, start + CHUNK) - 1;
      const blob = await fetchRange(r.id, start, end, ctl.signal);
      if (recs.get(r.id) !== r) return; // removed in the meantime
      await dbPut('chunks', blob, [r.id, i]);
      patch(r, { have: end + 1 });
      void persist(r);
    }
    patch(r, { state: 'done', used: Date.now() });
    void persist(r);
  } catch (e) {
    if (ctl.signal.aborted || recs.get(r.id) !== r) { if (!recs.has(r.id)) void purge(r); return; } // removed (unless it was saved again since)
    if (e instanceof ApiError && (e.code === 'locked' || e.code === 'network')) {
      halt = true; // the others would fail the same way; resume() carries on
      patch(r, { state: 'paused', error: e.code === 'locked' ? 'Log in to carry on.' : 'No connection to the PC.' });
      void persist(r);
    } else {
      const full = e instanceof DOMException && e.name === 'QuotaExceededError';
      await dbDel('chunks', chunkRange(r.id)).catch(() => {}); // what was fetched is no use without the rest
      patch(r, { state: 'error', have: 0, error: e instanceof Cant ? e.message : full ? 'This phone is out of room.' : "Couldn't save it." });
      void persist(r);
    }
  }
}

/* ---------- removing ---------- */

async function purge(r: Saved) {
  try {
    await dbDel('chunks', chunkRange(r.id));
    await dbDel('items', r.id);
    await dbDel('subs', r.id);
    if (r.item.thumb) await dbDel('thumbs', r.item.thumb);
  } catch { /* nothing more to do */ }
}

const urls = new Map<string, string>();
const thumbs = new Map<string, string>();
const subUrls = new Map<string, Sub[]>();
const localItems = new Map<string, Item>();
const inflight = new Map<string, Promise<string | null>>();

export async function remove(ids: string[]) {
  const gone: Saved[] = [];
  for (const id of ids) {
    const r = recs.get(id);
    if (!r) continue;
    gone.push(r);
    recs.delete(id);
    if (cur?.id === id) cur.ctl.abort();
    const q = queue.indexOf(id);
    if (q >= 0) queue.splice(q, 1);
    const file = urls.get(id), pic = r.item.thumb ? thumbs.get(r.item.thumb) : undefined;
    if (file) { URL.revokeObjectURL(file); urls.delete(id); }
    if (pic && r.item.thumb) { URL.revokeObjectURL(pic); thumbs.delete(r.item.thumb); }
    subUrls.get(id)?.forEach((s) => s.url && URL.revokeObjectURL(s.url));
    subUrls.delete(id);
    localItems.delete(id);
  }
  emit();
  for (const r of gone) await purge(r);
}

export const removeAlbum = (albumId: string) => remove([...recs.values()].filter((r) => r.albumId === albumId).map((r) => r.id));
/** Stop what is being saved and drop the unfinished files. */
export const cancelPending = () => remove([...recs.values()].filter(pending).map((r) => r.id));
/** What was kept only because it was watched. */
export const removeWatched = () => remove([...recs.values()].filter((r) => !r.pinned && !urls.has(r.id)).map((r) => r.id));
export const removeAll = () => remove([...recs.keys()]);
export function keep(id: string) {
  const r = recs.get(id);
  if (r && !r.pinned) { r.pinned = true; void persist(r); emit(); }
}

/* ---------- playing ---------- */

/** A saved photo or video as the viewer takes it: the library's description, marked as local. Same object every time. */
export function localItem(r: Saved): Item {
  let i = localItems.get(r.id);
  if (!i) { i = { ...r.item, local: true, resume: r.pos }; localItems.set(r.id, i); }
  return i;
}

export function localUrl(id: string): Promise<string | null> {
  const hit = urls.get(id);
  if (hit) { urls.delete(id); urls.set(id, hit); return Promise.resolve(hit); }
  const busy = inflight.get(id);
  if (busy) return busy;
  const p = (async () => {
    const r = recs.get(id);
    if (!r || r.state !== 'done') return null;
    try {
      const parts = await wrap<Blob[]>((await store('chunks', 'readonly')).getAll(chunkRange(id)));
      if (parts.length !== r.chunks) return null;
      const url = URL.createObjectURL(new Blob(parts, { type: r.item.mime }));
      urls.set(id, url);
      while (urls.size > 6) { const [k, u] = urls.entries().next().value as [string, string]; urls.delete(k); URL.revokeObjectURL(u); }
      r.used = Date.now(); void persist(r);
      return url;
    } catch { return null; }
  })().finally(() => inflight.delete(id));
  inflight.set(id, p);
  return p;
}

export async function localThumb(thumb: string): Promise<string | null> {
  const hit = thumbs.get(thumb);
  if (hit) return hit;
  try {
    const b = await dbGet<Blob>('thumbs', thumb);
    if (!b) return null;
    const url = URL.createObjectURL(b);
    thumbs.set(thumb, url);
    return url;
  } catch { return null; }
}

export async function localSubs(id: string): Promise<Sub[]> {
  const hit = subUrls.get(id);
  if (hit) return hit;
  try {
    const list = (await dbGet<StoredSub[]>('subs', id)) ?? [];
    const out = list.map((s) => ({ ...s.sub, url: URL.createObjectURL(new Blob([s.text], { type: 'text/vtt' })) }));
    subUrls.set(id, out);
    return out;
  } catch { return []; }
}

/** Where a video was left (nothing is written for the first seconds or the last ones). */
export function savePos(id: string, pos: number, dur: number) {
  const r = recs.get(id);
  if (!r) return;
  r.pos = pos < 5 || (dur > 0 && pos > dur - 10) ? 0 : pos;
  void persist(r);
}

/* ---------- hooks for the viewer ---------- */

export function useLocalUrl(item: Item, wanted: boolean): string | null {
  const [url, setUrl] = useState<string | null>(null);
  const id = item.local && wanted ? item.id : null;
  useEffect(() => {
    setUrl(null);
    if (!id) return;
    let live = true;
    void localUrl(id).then((u) => { if (live) setUrl(u); });
    return () => { live = false; };
  }, [id]);
  return url;
}

export function useLocalThumb(thumb: string | null): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    setUrl(null);
    if (!thumb) return;
    let live = true;
    void localThumb(thumb).then((u) => { if (live) setUrl(u); });
    return () => { live = false; };
  }, [thumb]);
  return url;
}

void load();

/** The name an album was last seen with (for dialogs). */
export const albumName = (id: string) => names.get(id) ?? "this album";
