# DPersonal web API (v1)

Served by the desktop app over HTTPS (self-signed cert) at `https://<laptop-ip>:<port>` (default port 8443), or plain HTTP if turned off in Settings.
The web app is served from the same origin (`/`), so all calls are same-origin `fetch` with cookies.

## Two spaces
- **Library** (public, shared with friends): `/api/...`. Login with the *network password* (set in the desktop Settings).
- **Private** vault (only the owner): the same endpoints under `/api/p/...` (e.g. `/api/p/library`,
  `/api/p/media/{id}`, `/api/p/uploads`). Opened on a device with `POST /api/unlock` (the *master password*).
  The UI never mentions it until unlocked: the hidden trigger is 5 taps on the app title within 3 s,
  which opens a plain "Master password" dialog.

Auth: one HttpOnly cookie `dp_session` (`dp_session_http` over plain HTTP), set by `/api/login`. Unlocking private adds to the same cookie's session.

All JSON. Errors: non-2xx status with `{"error": "<code>", "message": "<text>"}`.
- `locked` (401) on any call: not logged in (or the network password changed): show the login screen.
- `private_locked` (401) on a `/api/p/...` call: private is no longer open on this device (locked on the laptop,
  auto-lock, or `/api/lock`): silently go back to the library (no message that reveals anything).
- `read_only` (403): uploads and edits need private unlocked on this device. The UI should simply hide upload and edit actions
  when `private` is false.

Send `Content-Type: application/json` on POSTs.

## GET /api/status
Always allowed.
```json
{ "authed": false, "private": false, "library": true, "skip": 10 }
```
- `skip`: seconds a skip in a video jumps (the laptop's setting).
- `authed`: logged in to the library.
- `private`: private is unlocked on this device (owner mode).
- `library`: a library exists on the laptop (false = set it up on the laptop first).

`?active=1` (sent every minute while a video plays) also counts as activity when private is unlocked on this device,
so auto-lock doesn't interrupt a film.

## POST /api/login
Body `{ "password": "..." }` (network password). Takes ~1 s (Argon2), show a spinner.
- 200 `{ "ok": true }` (sets `dp_session`)
- 401 `{ "error": "bad_password" }`
- 503 `no_password`: no network password set on the laptop (show `message`)
- 429 `{ "error": "rate_limited", "message": "Too many attempts. Wait a minute." }`

## POST /api/logout
- 200 `{ "ok": true }`

## POST /api/unlock
Needs login. Body `{ "password": "..." }` (master password). ~1 s.
- 200 `{ "ok": true }`: private open on this device; uploads and edits allowed in both spaces.
- 401 `bad_password` (also when there is no private vault; show only "Wrong master password."), 429 `rate_limited`.

## POST /api/lock
Needs login. Leaves private on this device (back to read-only library). 200 `{ "ok": true }`.

## Permissions
| | Library (`/api`) | Private (`/api/p`) |
|---|---|---|
| Browse, stream | logged in | private unlocked |
| Upload | private unlocked (`read_only` 403 otherwise) | private unlocked |
| Albums, move, tags, cover, delete | private unlocked (`read_only` 403 otherwise) | private unlocked |
## GET /api/library
Needs login.
```json
{
  "albums": [
    { "id": "a1", "name": "Bali", "tags": ["beach", "2024"], "cover": "t9f..", "count": 120,
      "photos": 100, "videos": 20, "created": 1734000000, "updated": 1734500000 }
  ],
  "unsorted": { "count": 14, "photos": 10, "videos": 4, "cover": "t12.." },
  "tags": ["2024", "beach", "family"],
  "tag_counts": { "2024": 3, "beach": 12, "family": 1 }
}
```
- `cover`: thumbnail id for `/api/thumb/{id}`, or null.
- `tags`: every media tag in use (album tags + Unsorted item tags), sorted.
- `tag_counts`: number of albums and Unsorted items with each tag.
- `updated`: newest `added` of its items (0 if empty).

## GET /api/items?album={id|unsorted|all}
Needs login. Items sorted newest first (`modified` desc).
```json
[
  { "id": "i1", "name": "IMG_0001.jpg", "kind": "image", "mime": "image/jpeg", "size": 2381234,
    "added": 1734000000, "modified": 1733000000, "thumb": "t1..", "album": "a1", "tags": [],
    "playable": true }
]
```
- `kind`: `"image"` or `"video"`.
- `thumb`: thumbnail id or null (videos get one a few seconds after import, from the laptop's background pass; null until then).
- `tags`: own tags (only Unsorted items have them; album items use the album's tags).
- `resume`: seconds where the video was left, or null. Only sent while private is unlocked on this device.
- `media` (only when known; older items get it a few seconds after the library opens): `w`, `h` (as shown, turned upright), `dur` (seconds, 0 for photos), `vcodec`, `acodec` (mpv names: h264, hevc, av1, aac, ac3 ...; may be empty) and `label` ("4K", "1440p", "1080p", "720p", "480p" or "SD").
- `playable`: false when the phone can't show it at all (HEIC, TIFF, ...). A video the browser can't take as it is (AVI, WMV, ...) is `playable` once the laptop knows its length: it plays converted (see `/api/hls`).
  Show the tile with a badge and, when opened, a "Can't open on phone" message instead of the media.
- `strip` (videos, once the laptop has made it): id of a filmstrip for `/api/thumb/{id}`. One JPEG, 6 square frames side by side (spread over the video, 1200x200). Show frame `i` with `background-size: 600% 100%; background-position: (i * 20)% 0`, e.g. while a tile is hovered or held.
- `direct`: false when the file can't be played as it is, only converted. Photos and other videos: true.

## GET /api/thumb/{thumbId}
Needs login. JPEG (max ~400 px). `Cache-Control: no-store`.

## GET /api/media/{itemId}
Needs login. The original file, `Content-Type` = item mime. Supports `Range` (206) for video seeking.
Use it directly as `<img src>` / `<video src>`; cookies are sent automatically.

MKV is sent as it is: Chrome plays it when the formats inside are ones it knows (H.264, VP9, AV1 with AAC, MP3, Opus, ...).
Safari doesn't open MKV.

## GET /api/hls/{itemId}/{quality}/index.m3u8  and  …/{n}.ts
Needs login. The video converted for a slow connection: HLS, H.264 + stereo AAC in MPEG-TS segments of 6 s.
`quality` is the shorter side in pixels: `1080`, `720` or `480` (never upscaled; anything else is 404).
Play it with hls.js (or natively on Safari): `src = /api/hls/<id>/720/index.m3u8`. Private items: `/api/p/hls/...`.
- Only for videos that have `media.dur` (see items); before that the answer is 404 `not_probed` and the original plays.
- The playlist comes from the length alone. A segment is converted when first asked for, starting there, so seeking
  works and only what is watched is converted. The first one takes a second or two; the request waits for it.
- Converted segments are kept (encrypted for private) for `transcode_ttl_days` (7) up to `transcode_cap_mb` (5 GB)
  and dropped when the original is deleted.
- Errors: 502 `transcode_failed` (the video can't be converted; use the original), 504 `transcode_timeout`.
- It also plays what a browser can't take as it is (HEVC, AC-3/DTS sound, MKV), so it is the fallback for those.

## GET /api/subs/{itemId}
Needs login. Subtitles of a video.
```json
{ "subs": [ { "id": "9c1f..", "label": "Indonesian", "lang": "", "file": true },
            { "id": "t3", "label": "English (Signs)", "lang": "eng", "file": false } ],
  "silent": null }
```
- `file`: a subtitle file added to the video; otherwise a text track inside the MKV/WebM.
- `silent`: name of the audio format (`"AC-3"`, `"DTS"`, ...) when browsers can't play any of the audio tracks, else null.

## GET /api/subs/{itemId}/{subId}
Needs login. The subtitle as WebVTT, for `<track src>`. The first request for a track inside a large MKV takes
a few seconds (the whole file is read); after that all its tracks are kept in memory.

## Editing (owner only: private unlocked on this device)
Every edit returns `{ "ok": true }` (or the noted body) and is visible on the laptop immediately.
Errors: 400 `{"error": "bad_request", "message": "Album already exists"}` style (show `message`), 404 `not_found`.
Tags are normalized by the server (lowercase, no leading `#`, single spaces).

| Call | Body | Notes |
|---|---|---|
| `POST /api/albums` | `{ "name": "Bali" }` | → `{ "id": "..." }`. 400 if the name exists. |
| `PATCH /api/albums/{id}` | any of `{ "name": "...", "tags": ["a","b"], "cover": "<itemId>" }` | `tags` replaces the album's tag list. |
| `DELETE /api/albums/{id}` | | The album goes away; its media moves to Unsorted (nothing is deleted). |
| `POST /api/items/move` | `{ "ids": [...], "album": "<albumId>" \| null }` | null = Unsorted. Moving into an album drops the items' own tags. |
| `POST /api/items/tags` | `{ "ids": [...], "add": [...], "remove": [...] }` | Only for Unsorted items (album items use album tags). |
| `POST /api/items/position` | `{ "id": "...", "pos": 754.2, "dur": 5400 }` | Where a video was left, in seconds. Forgotten near the start or end, and for videos under a minute. |
| `POST /api/items/delete` | `{ "ids": [...] }` | Permanent. Confirm in the UI first. |

## Upload (needs private unlocked)
Chunked and resumable while the app keeps running. Chunks are encrypted while staged; after `finish` the
laptop stores (library: as plain files, private: encrypted), verifies and indexes them (dedup: identical content is skipped).
Accepted: photos/videos (same extensions as the desktop: jpg jpeg jfif png gif webp bmp avif heic heif tif tiff
mp4 m4v webm mov mkv avi wmv flv 3gp ts m2ts mts mpg mpeg ogv) and `.zip` / `.rar` (each archive becomes an
album named after it; `album` is ignored for archives). Subtitles are accepted inside archives, next to their video.

1. `POST /api/uploads` `{ "name": "VID_1.mp4", "size": 123456789, "modified": 1734000000, "album": "<albumId>" | null }`
   → `{ "id": "u1...", "chunk_size": 8388608 }`. `modified` = `file.lastModified / 1000` (seconds).
   400 `bad_type` for other files, 400 `no_space` when the laptop disk is too full.
2. `PUT /api/uploads/{id}/{index}` with the raw bytes of chunk `index` (0-based; every chunk is exactly
   `chunk_size` bytes except the last). Body as `Blob` (`file.slice(...)`), `Content-Type: application/octet-stream`.
   → `{ "received": 3, "chunks": 15 }`. Re-sending a chunk is fine. Retry a failed chunk a few times.
3. `POST /api/uploads/{id}/finish` → 202 `{ "ok": true }` once all chunks are in (400 `incomplete` otherwise).
4. Poll `GET /api/uploads/{id}` (every ~700 ms) until `state` is `done` or `error`:
   ```json
   { "state": "uploading" | "importing" | "done" | "error", "received": 15, "chunks": 15,
     "progress": 0.42, "imported": 1, "duplicates": 0, "errors": [] , "message": "" }
   ```
   `progress` (0..1) is the import (encrypt + verify) progress after `finish`.
   For archives, `imported`/`duplicates`/`errors` count the files inside.
5. `DELETE /api/uploads/{id}` cancels and discards it.

Uploads are dropped when the space they belong to closes (private locked) or after 1 hour without activity (status 404 `not_found`).
Upload several files one after another (not in parallel); 2–3 chunks in flight per file is fine.
