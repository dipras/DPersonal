export interface Album {
  id: string; name: string; tags: string[]; cover: string | null;
  count: number; photos: number; videos: number; created: number; updated: number;
}
export interface Unsorted { count: number; photos: number; videos: number; cover: string | null }
export interface Library { albums: Album[]; unsorted: Unsorted; tags: string[]; tag_counts: Record<string, number> }
export interface Item {
  id: string; name: string; kind: 'image' | 'video'; mime: string; size: number;
  added: number; modified: number; thumb: string | null; album: string; tags: string[]; playable: boolean;
  /** Seconds where the video was left; only sent to the owner. */
  /** false: the phone can't play the file as it is, only converted (see /api/hls). Missing = true. */
  direct?: boolean;
  resume?: number | null;
  /** A copy kept on this phone (see offline.ts): played from there, not from the PC. */
  local?: boolean;
  /** Videos: id of the filmstrip (6 frames side by side, see /api/thumb). */
  strip?: string | null;
  /** Size and codecs; missing until the laptop has looked at the file. */
  media?: { w: number; h: number; dur: number; vcodec: string; acodec: string; label: string } | null;
}
/** `url`: where the subtitle is when it is not on the PC (a saved copy). */
export interface Sub { id: string; label: string; lang: string; file: boolean; url?: string }
/** `silent`: the audio format, when browsers can't play it. */
export interface Subs { subs: Sub[]; silent: string | null }
export interface Status { authed: boolean; private: boolean; library: boolean; skip?: number }

/** How far a skip jumps, in seconds: the laptop's setting, remembered for when it can't be reached. */
export let skipSecs = Number(localStorage.getItem('skip')) || 10;
const noteSkip = (s: Status) => {
  if (s.skip) { skipSecs = s.skip; localStorage.setItem('skip', String(s.skip)); }
  return s;
};
export type Space = 'library' | 'private';

export class ApiError extends Error {
  code: string;
  status: number;
  constructor(code: string, message: string, status: number) {
    super(message);
    this.code = code;
    this.status = status;
  }
}

type AuthHandler = (code: 'locked') => void;
let authHandler: AuthHandler | null = null;
export const setAuthErrorHandler = (fn: AuthHandler | null) => { authHandler = fn; };
let privHandler: (() => void) | null = null;
export const setPrivateLockedHandler = (fn: (() => void) | null) => { privHandler = fn; };

let space: Space = 'library';
export const setSpace = (s: Space) => { space = s; };
export const getSpace = () => space;
/** URL prefix of a space; the only place that knows the paths. */
export const baseOf = (s: Space) => (s === 'private' ? '/api/p' : '/api');
export const isAuthError = (e: unknown) =>
  e instanceof ApiError && e.code === 'locked';
export const isPrivateLocked = (e: unknown) =>
  e instanceof ApiError && e.code === 'private_locked';

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  let res: Response;
  try {
    res = await fetch(path, { credentials: 'same-origin', cache: 'no-store', ...init });
  } catch {
    throw new ApiError('network', 'Cannot reach the laptop.', 0);
  }
  let body: any = null;
  try { body = await res.json(); } catch { /* not json */ }
  if (!res.ok) {
    const code: string = body?.error ?? 'http_' + res.status;
    const err = new ApiError(code, body?.message ?? code, res.status);
    if (code === 'locked') authHandler?.(code);
    else if (code === 'private_locked' || code === 'read_only') privHandler?.();
    throw err;
  }
  return body as T;
}

const post = <T>(path: string, data?: unknown) =>
  request<T>(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(data ?? {}),
  });

const send = <T>(method: string, path: string, data?: unknown) =>
  request<T>(path, {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: data === undefined ? undefined : JSON.stringify(data),
  });

export interface UploadStatus {
  state: 'uploading' | 'importing' | 'done' | 'error';
  received: number; chunks: number; progress: number;
  imported: number; duplicates: number; errors: string[]; message: string;
}

/** A signal that aborts after `ms`: an unreachable PC can otherwise keep a request waiting for minutes. */
const after = (ms: number) => { const c = new AbortController(); setTimeout(() => c.abort(), ms); return c.signal; };

export const api = {
  /** `timeout`: give up after this many ms (the start screen: no PC means the offline copies). */
  status: (timeout?: number) => request<Status>('/api/status', timeout ? { signal: after(timeout) } : undefined).then(noteSkip),
  /** Someone is watching: hold off the laptop's auto-lock. */
  keepAlive: () => request<Status>('/api/status?active=1'),
  login: (password: string) => post<{ ok: true }>('/api/login', { password }),
  logout: () => post<{ ok: true }>('/api/logout'),
  unlock: (password: string) => post<{ ok: true }>('/api/unlock', { password }),
  lockPrivate: () => post<{ ok: true }>('/api/lock'),
  library: () => request<Library>(baseOf(space) + '/library'),
  items: (album: string) => request<Item[]>(baseOf(space) + '/items?album=' + encodeURIComponent(album)),

  /** Where a video was left. Works while the page closes; failures don't matter. */
  savePosition: (sp: Space, id: string, pos: number, dur: number) => {
    fetch(baseOf(sp) + '/items/position', {
      method: 'POST', credentials: 'same-origin', keepalive: true,
      headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id, pos, dur }),
    }).catch(() => {});
  },
  subs: (item: string) => request<Subs>(baseOf(space) + '/subs/' + encodeURIComponent(item)),

  createAlbum: (name: string) => post<{ id: string }>(baseOf(space) + '/albums', { name }),
  patchAlbum: (id: string, body: { name?: string; tags?: string[]; cover?: string }) =>
    send<{ ok: true }>('PATCH', baseOf(space) + '/albums/' + encodeURIComponent(id), body),
  deleteAlbum: (id: string) => send<{ ok: true }>('DELETE', baseOf(space) + '/albums/' + encodeURIComponent(id)),
  moveItems: (ids: string[], album: string | null) => post<{ ok: true }>(baseOf(space) + '/items/move', { ids, album }),
  tagItems: (ids: string[], add: string[], remove: string[]) => post<{ ok: true }>(baseOf(space) + '/items/tags', { ids, add, remove }),
  deleteItems: (ids: string[]) => post<{ ok: true }>(baseOf(space) + '/items/delete', { ids }),

  // Uploads take the space they were queued in, so they survive a space switch.
  startUpload: (sp: Space, name: string, size: number, modified: number, album: string | null, signal?: AbortSignal) =>
    request<{ id: string; chunk_size: number }>(baseOf(sp) + '/uploads', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, signal,
      body: JSON.stringify({ name, size, modified, album }),
    }),
  putChunk: (sp: Space, id: string, index: number, blob: Blob, signal?: AbortSignal) =>
    request<{ received: number; chunks: number }>(`${baseOf(sp)}/uploads/${encodeURIComponent(id)}/${index}`, {
      method: 'PUT', body: blob, headers: { 'Content-Type': 'application/octet-stream' }, signal,
    }),
  finishUpload: (sp: Space, id: string, signal?: AbortSignal) =>
    request<{ ok: true }>(`${baseOf(sp)}/uploads/${encodeURIComponent(id)}/finish`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}', signal,
    }),
  uploadStatus: (sp: Space, id: string, signal?: AbortSignal) => request<UploadStatus>(baseOf(sp) + '/uploads/' + encodeURIComponent(id), { signal }),
  cancelUpload: (sp: Space, id: string) => send<{ ok: true }>('DELETE', baseOf(sp) + '/uploads/' + encodeURIComponent(id)),
};
export const thumbUrl = (id: string) => baseOf(space) + '/thumb/' + encodeURIComponent(id);
export const mediaUrl = (id: string) => baseOf(space) + '/media/' + encodeURIComponent(id);
export const subUrl = (item: string, sub: string) => baseOf(space) + '/subs/' + encodeURIComponent(item) + '/' + encodeURIComponent(sub);
export const hlsUrl = (id: string, q: number) => baseOf(space) + '/hls/' + encodeURIComponent(id) + '/' + q + '/index.m3u8';
