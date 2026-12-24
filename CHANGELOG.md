# Changelog

## 1.6.0

### Added
- **Update from inside the app.** DPersonal checks GitHub for a newer release (a few seconds after start, then twice a day) and shows an **Update** button in the top bar. It opens the release notes with **Update now** / **Later** / **Skip this version**. On Windows, Update now downloads the installer from that release, verifies its SHA-256, closes DPersonal, installs over it and starts it again; your library and settings stay. On Linux it opens the release page.
- **Settings → Check for updates** (on by default) and **Check now**. Only the release is requested; nothing about you is sent.

### Notes
- Releases now publish a `SHA256SUMS` file, and the release notes on GitHub are the matching section of this file.
- Versions before this one can't update themselves: install the first version with this feature by hand once.

## 1.5.0

### Added
- **Choose the video quality on the phone.** The player has a size button (`1080p`, `720p` ...) with **Auto**, **Original** and smaller sizes (1080p / 720p / 480p). Picking a smaller size plays a converted copy; the position is kept when switching.
- **Converted on demand.** The laptop converts a video the first time a size is watched (H.264 + stereo AAC, in 6-second pieces, starting where you are, so seeking is instant). Only what was watched is made and stored. Private video is converted straight out of the vault and the copies are stored encrypted.
- **Auto** plays the original unless the phone reports a connection too slow for it (Chrome/Android), and switches to a converted copy when the browser can't play the file or its sound (HEVC, AC-3/DTS, MKV, AVI ...). If a conversion fails, the original plays.
- **Videos that phones could not open at all** (AVI, WMV and similar) now play converted, once the laptop has looked at them.
- **Resolution and codecs are remembered** for every photo and video (videos: length, frame rate, codecs, rotation too). New photos get it on import; videos and everything older are looked at in the background a few seconds after the library opens. The desktop viewer shows it, video tiles on the phone get a `4K` / `1080p` / `720p` badge, and the API sends it as `media`.
- **Settings → Phone video:** how long converted copies are kept after they were last watched (default 7 days), the size limit (default 5 GB, least recently watched goes first), how much is stored now, and **Clear now**.

### Notes
- Converted copies live in the user's cache folder (`%LOCALAPPDATA%\DPersonal\cache` on Windows, `~/.cache/DPersonal` on Linux), not in the library, so they don't travel when the library is moved or exported. Copies of deleted videos are removed automatically.
- Converting uses the laptop's CPU (at most two videos at once). It needs the bundled libmpv; nothing else to install.
- Phones load `hls.js` (about 190 KB) only when a converted video is played; Safari plays it natively.
- API: new `GET /api/hls/{id}/{quality}/index.m3u8` and `.../{n}.ts`; items get `media` and `direct`, and `playable` is true for videos that can be converted (see `web/API.md`).
- New settings in `config.json`: `transcode_ttl_days`, `transcode_cap_mb`.
