import { api, ApiError, getSpace, isAuthError, isPrivateLocked, type Space } from './api';

export type UState = 'queued' | 'uploading' | 'importing' | 'done' | 'error' | 'canceled';
export interface UItem {
  key: number; file: File; album: string | null; space: Space; state: UState;
  sent: number; progress: number; imported: number; duplicates: number; failed: number;
  message: string; id?: string;
}
export interface USnap { items: UItem[]; running: boolean; paused: boolean; summary: string | null }

let snap: USnap = { items: [], running: false, paused: false, summary: null };
const subs = new Set<() => void>();
const finishSubs = new Set<() => void>();
const ctls = new Map<number, AbortController>();
let nextKey = 1;

export const subscribe = (f: () => void) => { subs.add(f); return () => { subs.delete(f); }; };
export const getSnap = () => snap;
export const onUploadFinished = (f: () => void) => { finishSubs.add(f); return () => { finishSubs.delete(f); }; };

const set = (p: Partial<USnap>) => { snap = { ...snap, ...p }; subs.forEach((f) => f()); };
const get = (key: number) => snap.items.find((i) => i.key === key);
const patch = (key: number, p: Partial<UItem>) => set({ items: snap.items.map((i) => (i.key === key ? { ...i, ...p } : i)) });
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

let wake: { release?: () => Promise<void> } | null = null;
const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); e.returnValue = ''; };

async function putWithRetry(sp: Space, id: string, i: number, blob: Blob, signal: AbortSignal, canceled: () => boolean) {
  for (let attempt = 0; ; attempt++) {
    try { await api.putChunk(sp, id, i, blob, signal); return; }
    catch (e) {
      const fatal = canceled() || isAuthError(e) ||
        (e instanceof ApiError && e.status >= 400 && e.status < 500 && e.status !== 408 && e.status !== 429);
      if (fatal || attempt >= 4) throw e;
      await sleep(500 * 2 ** attempt);
    }
  }
}

async function processOne(key: number) {
  const { file, space: sp } = get(key)!;
  const ctl = new AbortController();
  ctls.set(key, ctl);
  const canceled = () => get(key)?.state === 'canceled';
  try {
    patch(key, { state: 'uploading', sent: 0, progress: 0, message: '', id: undefined });
    if (file.size === 0) throw new ApiError('empty', 'Empty file', 0);
    const { id, chunk_size } = await api.startUpload(sp, file.name, file.size, Math.floor(file.lastModified / 1000), get(key)!.album, ctl.signal);
    patch(key, { id });
    if (canceled()) { api.cancelUpload(sp, id).catch(() => {}); return; }
    const chunks = Math.ceil(file.size / chunk_size);
    let next = 0, sent = 0;
    const worker = async () => {
      while (!canceled()) {
        const i = next++;
        if (i >= chunks) return;
        const blob = file.slice(i * chunk_size, Math.min(file.size, (i + 1) * chunk_size));
        await putWithRetry(sp, id, i, blob, ctl.signal, canceled);
        sent += blob.size;
        patch(key, { sent });
      }
    };
    try { await Promise.all(Array.from({ length: Math.min(3, chunks) }, worker)); }
    catch (e) { ctl.abort(); throw e; }
    if (canceled()) return;
    await api.finishUpload(sp, id, ctl.signal);
    patch(key, { state: 'importing', progress: 0 });
    for (;;) {
      await sleep(700);
      if (canceled()) return;
      const s = await api.uploadStatus(sp, id, ctl.signal);
      patch(key, { progress: s.progress });
      if (s.state === 'done') {
        patch(key, { state: 'done', progress: 1, imported: s.imported, duplicates: s.duplicates, failed: s.errors?.length ?? 0, message: s.errors?.[0] ?? '' });
        return;
      }
      if (s.state === 'error') {
        patch(key, { state: 'error', failed: 1, message: s.message || s.errors?.[0] || 'Import failed' });
        return;
      }
    }
  } catch (e) {
    if (canceled()) return;
    if (isAuthError(e)) {
      // logged out: restart this file after login
      patch(key, { state: 'queued', sent: 0, progress: 0, id: undefined });
      set({ paused: true });
      return;
    }
    patch(key, { state: 'error', failed: 1, message: isPrivateLocked(e) ? 'Upload failed' : (e as Error).message || 'Upload failed' });
  } finally {
    ctls.delete(key);
  }
}

function summarize(items: UItem[]): string | null {
  let imp = 0, dup = 0, fail = 0;
  for (const i of items) {
    if (i.state === 'done') { imp += i.imported; dup += i.duplicates; fail += i.failed; }
    else if (i.state === 'error') fail += Math.max(1, i.failed);
  }
  const parts: string[] = [];
  if (imp) parts.push(`${imp} imported`);
  if (dup) parts.push(`${dup} duplicate${dup === 1 ? '' : 's'}`);
  if (fail) parts.push(`${fail} failed`);
  return parts.length ? parts.join(' · ') : 'Nothing imported';
}

async function run() {
  if (snap.running) return;
  set({ running: true, paused: false, summary: null });
  try { wake = await (navigator as any).wakeLock?.request('screen'); } catch { wake = null; }
  window.addEventListener('beforeunload', warn);
  for (;;) {
    const next = snap.items.find((i) => i.state === 'queued');
    if (!next) break;
    await processOne(next.key);
    if (snap.paused) break;
  }
  window.removeEventListener('beforeunload', warn);
  try { wake?.release?.().catch(() => {}); } catch { /* ignore */ }
  wake = null;
  set({ running: false });
  if (snap.paused) return;
  if (snap.items.every((i) => i.state === 'canceled')) { set({ items: [], summary: null }); return; }
  set({ summary: summarize(snap.items) });
  finishSubs.forEach((f) => f());
}

/** `space`: where the files go; the one the page is in now unless the caller knows better (a picker took time). */
export function enqueue(files: File[], album: string | null, space: Space = getSpace()) {
  if (!files.length) return;
  if (!snap.running && !snap.paused) set({ items: [], summary: null });
  const add: UItem[] = files.map((file) => ({
    key: nextKey++, file, album, space, state: 'queued', sent: 0, progress: 0, imported: 0, duplicates: 0, failed: 0, message: '',
  }));
  set({ items: [...snap.items, ...add], summary: null });
  if (!snap.paused) void run();
}

export function resume() {
  if (snap.paused && !snap.running && snap.items.some((i) => i.state === 'queued')) void run();
}

export function retry(key: number) {
  patch(key, { state: 'queued', sent: 0, progress: 0, failed: 0, message: '', id: undefined });
  if (!snap.running) { set({ summary: null }); void run(); }
}

export function retryFailed() {
  for (const i of snap.items) if (i.state === 'error') patch(i.key, { state: 'queued', sent: 0, progress: 0, failed: 0, message: '', id: undefined });
  if (!snap.running) { set({ summary: null }); void run(); }
}

export function cancel(key: number) {
  const it = get(key);
  if (!it || it.state === 'done' || it.state === 'error' || it.state === 'canceled') return;
  const id = it.id;
  patch(key, { state: 'canceled' });
  ctls.get(key)?.abort();
  if (id) api.cancelUpload(it.space, id).catch(() => {});
}

export function cancelAll() { for (const i of snap.items) cancel(i.key); }

export function dismiss() { if (!snap.running && !snap.paused) set({ items: [], summary: null }); }
