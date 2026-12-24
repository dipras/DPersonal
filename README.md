# DPersonal

Media library with gallery and video player, shared with friends over the network, with a hidden encrypted private vault inside. Rust (egui) + libmpv. Windows and Linux (Wayland and X11).

```powershell
cargo run --release
```

Build `web/` first (see [Phone / friends](#phone--friends-lan)). Videos need libmpv. Windows: `libmpv-2.dll` in `lib\` during development, next to the exe for release. Linux: the system package (`libmpv2` on Debian/Ubuntu, `mpv-libs` on Fedora, `mpv` on Arch).

## Install

### Windows

```powershell
cargo build --release
copy target\release\dpersonal.exe dist\dpersonal-setup.exe
```

Run `dpersonal-setup.exe` → **Install**. It copies itself to `%LOCALAPPDATA%\DPersonal`, adds Start Menu and Desktop shortcuts, the `dpersonal` command and an entry in Settings → Apps (uninstall there; the library and settings are kept). Release builds bundle `libmpv-2.dll`.

### Linux

Install libmpv (above), then from `dpersonal-linux-x86_64.tar.gz` or your own `target/release`:

```sh
./dpersonal --install
```

It copies itself to `~/.local/bin` and adds an app menu entry (no root). `dpersonal --uninstall` removes both; the library and settings (`~/.config/DPersonal`) are kept. `dpersonal --stop` quits it when it runs in the background.

Not on Linux: the Games tab (games already in a vault stay untouched), and drag & drop from the file manager on Wayland (use **+ Add**).

### Updates

A few seconds after start, and twice a day, DPersonal asks GitHub for the latest release of this repository. When it is newer, an **Update 1.x.y** button appears in the top bar. It opens a window with the release notes (the matching section of [CHANGELOG.md](CHANGELOG.md)) and **Update now**, **Later** and **Skip this version**.

On Windows, **Update now** downloads `dpersonal-setup.exe` from that release, checks it against the SHA-256 GitHub publishes for it (`SHA256SUMS` is the fallback), closes DPersonal, installs over it and opens it again. Your library and settings stay. If the download or the checksum fails, nothing is run. This catches a broken or cut download; it is not a code signature, so an update is as trustworthy as the releases of this repository. On Linux the button opens the release page.

Settings → **Check for updates** turns the checks off; **Check now** asks right away. Only the release is requested: nothing about you or your library is sent. Releases need `SHA256SUMS` and a `## <version>` section in CHANGELOG.md, both done by the release workflow.

## Library and private vault

```
<library>\              public library (visible folder)
  library.json          network password check
  index.json, objects\  plain media and thumbnails
  .cache\               private vault (hidden): encrypted
```

1. First start: create the library (pick a folder). An existing standalone vault can be moved into it.
2. After that DPersonal opens straight into the library. On this PC it is managed without a password (add, edit, move, delete).
3. Click the **DPersonal** title 5 times (within 3 s) → enter the **Master password**. The first time this sets it and creates the private vault.
4. With private unlocked: tabs **Library | Private | Games**, and moving media between them. **Lock** (padlock) closes private; auto-lock does too.

**+ Add → Files…** (into the open album), **+ Add → Folder…**, or drag & drop. A folder becomes an album; its subfolders become albums. A ZIP or RAR becomes one album named after the archive (multi-part RAR: pick `.part1.rar`). Encrypted archives are not supported.

**Move**: **Move to…** in the viewer (**⋯**) and for selected media, or **⋯ → Move album to…** for a whole album with its tags and cover. Pick an album in the same place, in **Library** / **Private** (while private is unlocked), or in **Another vault**: a DPersonal library in another folder or on another disk, or its private vault (with its own master password). If there is none yet, it can be created there. Subtitles and the watching position go along. Each file is verified in its new place before the original is deleted. Moving out of Private into a library asks first: it is no longer encrypted there. On an SSD, traces of a file that was in the Library can remain on the disk after it moves to Private.

To open the other library: Settings → Library → **Change**. This locks private; phones log in with that library's network password.

**Export**: **Save as…** in the viewer (**⋯** or `Ctrl+S`), **Export…** for selected media, or **⋯ → Export album…**. It saves copies as normal files (from private too, so those copies are not encrypted), with their subtitle files, and checks them against the stored checksum. Existing files are never overwritten, except the one you pick in Save as.

## Tags

**Tags ▾** lists every tag, most used first, with the number of results each would leave. Type to search, click for "has", **Exclude** (or right-click) for "not"; with two or more, choose All or Any. Picked tags stay in the bar, click one to remove it. Typing a tag in the search box offers it as a filter too. Games have their own tags with the same filter.

## Video and subtitles

A video continues where you left it, and the home page lists unfinished ones under **Continue watching** (right-click to remove one). Clips under a minute aren't remembered. Positions are stored with the media, so encrypted in private. A phone uses the same positions once private is unlocked on it; friends never see them.

**Size and codecs.** Every photo and video remembers its resolution (video also its length and codecs). Photos get it on import. Videos, and everything added before this existed, are looked at in the background a few seconds after the library opens (private: while it is unlocked); nothing is written to disk for it. The viewer shows it (`1920×1080 · 1080p`), the phone shows a `4K` / `1080p` / `720p` badge on video tiles, and the API sends it as `media`.

The desktop plays MKV and the other formats libmpv knows, with the subtitle tracks inside them. Subtitle files (SRT, VTT, ASS, SSA) next to a video are imported with it when the names match: `Film.mkv` + `Film.srt` or `Film.en.srt`, also inside a ZIP or RAR. For others use **CC → Add subtitle file** in the player, or drop them on the video. `J` switches subtitles. They are stored like the video, so encrypted in private.

Phones get the same subtitles (without ASS styling; picture subtitles such as PGS only show on the desktop). MKV is not converted: Chrome plays H.264/VP9/AV1 video with AAC/MP3/Opus sound, but not AC-3 or DTS sound, and HEVC only on some devices. Safari doesn't play MKV.

**Quality on the phone.** Tap the size at the bottom of the player (`1080p`, `720p` ...) to choose **Auto**, **Original** or a smaller size. Smaller sizes are made by the laptop when first watched (H.264 + stereo AAC, in 6 s pieces, starting where you are, so seeking works) and kept; only what was watched is stored, in the user's cache folder (`%LOCALAPPDATA%\DPersonal\cache`), encrypted for private. **Auto** plays the original unless the phone says its connection is too slow for it (Chrome/Android; Safari doesn't tell), and falls back to a converted copy when the browser can't play the file or its sound (HEVC, AC-3/DTS, MKV, AVI ...). Settings → **Phone video kept for / limit** controls how long and how much is kept (7 days and 5 GB by default); the least recently watched goes first, and **Clear now** deletes it all. The laptop uses the CPU while converting (two videos at most at the same time). A video the laptop hasn't looked at yet (a few seconds after it opens) can't be converted.

## Games (private, Windows only)

Needs [VeraCrypt](https://veracrypt.io). **Games → Add game ▾** → from a folder or a ZIP/RAR (or drop one): each game goes into its own VeraCrypt container (NTFS, game size + 20%) inside the private vault; archives are extracted straight into it. Creating a container asks for admin once. The container password is derived from the vault key.

**Play** mounts it to the game's drive letter, starts the exe, and unmounts ~6 s after the last process from that drive exits. **Open files** mounts it for browsing; **Stop** unmounts. Locking or closing the app force-unmounts everything; auto-lock waits while a game drive is mounted.

## Phone / friends (LAN)

1. Settings → turn on **Phone access**. The first time it asks for a **Network password** (for phones and friends). Windows Firewall asks once: allow **Private** networks only. On Linux, open the port (8443/tcp) if you use a firewall.
2. Scan the QR code, accept the certificate warning once, log in with the network password.
3. Own tunnel or VPN: with Phone access on, **Reachable from** picks who can connect: this PC only (`localhost`), the network (`0.0.0.0`), or the network with IPv6 (`[::]`). Turn **HTTPS** off when the tunnel adds its own, for example `tailscale serve 8443` or `cloudflared tunnel --url http://localhost:8443`, best with `localhost`. Plain HTTP on `0.0.0.0` or `[::]` is readable by others on the same network.

**Install as app (optional).** The default needs nothing beyond the certificate warning. To install DPersonal on a phone as an app (home-screen icon, full screen), turn on Settings → **Install as app**. The PC makes its own certificate authority (never leaves the PC; created only when you switch this on). On the phone: scan the first QR code, install the downloaded certificate as a CA certificate (Settings shows the steps and the fingerprint to compare), then open the second QR code's address (`https://<pc-name>.local:8443`) and choose Install app. Phones that skip this keep using the browser as before. The server certificate follows the PC name and LAN IP by itself; the phone's copy of the CA stays valid. If `.local` doesn't resolve on a phone, the same page also works by the PC's IP, which is in the certificate too. Turning it off, or switching HTTPS off, returns to the self-signed certificate. The service worker only stores the page and its scripts, never library content.
4. Closing the window keeps the server running in the background. Opening DPersonal again shows the window; Settings → **Quit DPersonal** stops it.

| | Library | Private |
|---|---|---|
| Browse, stream | network password | master password on that device |
| Upload, edit, tag, delete | master password on that device | master password on that device |

On the phone the same 5-tap trigger on the title asks for the master password and opens uploads, editing and private for that device only. Then hold a photo or video for Move, Set cover, Select and Delete. Changing the network password logs every phone out. Web app source: `web/` (React). Rebuild it with `npm run build` in `web/` before `cargo build`; `web/dist` is embedded in the exe.

## Security

- Library: not encrypted (it's shared). The network password only gates phone logins (without one the server stays off); rate-limited to 5 wrong tries a minute.
- Private vault: Argon2id → wrapped random master key; AES-256-GCM, 1 MB chunks, per-file key, random file names; encrypted index and thumbnails.
- Private video is streamed to libmpv via `vault://`, decrypted in memory. No temp files.
- Key in RAM only; auto-lock on idle.
- The 5-tap trigger only hides the private vault from casual eyes; the web app code is visible to anyone logged in. The master password and the encryption are what protect it.

Deleting originals on an SSD doesn't guarantee they're unrecoverable.

`cargo test` runs crypto, vault, library, server API and libmpv playback tests. On Linux `cargo test -- --ignored window` also plays a video in the real window.
