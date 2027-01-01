# Changelog

## 1.9.1

### Added
- **Port 443 on Linux from Settings.** Linux keeps ports below 1024 for root. Saving such a port now asks for your password once and then uses it; before that it only failed with *Permission denied*.

### Fixed
- **A long error in Settings no longer stretches the window** and pushes the switches out of place. It wraps onto more lines.

## 1.9.0

### Added
- **Tray icon on Linux.** As on Windows: whether phone access is on, Open DPersonal, Copy phone address, turning phone access on and off, and Quit. KDE shows it as it is; GNOME needs the AppIndicator extension.
- **A right-click menu on the photo or video you are viewing**: play, previous and next, fullscreen, speed, repeat, subtitles, save, move, details and delete.
- **Videos are browsed past like photos.** A video you arrive at while browsing is shown as a still with a play button. Back or Esc from the player returns to that still, and once more to the gallery.

### Changed
- **New mouse controls on photos and videos.** On a video, double-click the right side to jump 10 seconds ahead or the left side to jump back, click the middle to pause and double-click it for fullscreen. How far a skip jumps is a setting (*Settings → Video skip*, 10 seconds by default), used by the web app too. The mouse wheel changes the volume. On a photo, click a side for the previous or next one and double-click the middle for fullscreen. A click on a playing video no longer changes to another one: use the ‹ › buttons, Page Up / Page Down or the mouse side buttons.
- **Fullscreen video uses the whole screen.** The controls lie over the picture, appear when the mouse moves and hide when it rests.
- **The web app has the same controls** when used with a mouse. Touch gestures on the phone are unchanged.

## 1.8.0

### Added
- **Watch offline on the phone.** In the installed web app (*Settings → Install as app*), photos and videos of the **Library** can be kept on the phone and played when the PC can't be reached. The ⋯ menu of an album has **Save whole album for offline**, and the ⋯ menu in the viewer has **Save for offline** for one item. The album dialog says how many items and how much space that is, and checks that the phone has room. Downloads carry on where they stopped.
- **Videos you watch are kept too.** A video that has played for about 10 seconds is also saved on the phone, up to about 4 GB (not on mobile data or with data saving on); the least recently used go first, and **Keep offline** protects one. **Offline → ⋯ → Keep videos I watch** turns it off.
- **An Offline screen.** When the PC doesn't answer, the app opens on the saved albums instead of an error, played from the phone with their subtitles and the place where each video was left. **Try again** goes back to the library. With the PC reachable it is under **More → Offline**.
- **A list view.** A switch next to the sort button shows albums, photos and videos, and games, as rows instead of tiles: a small picture, the name, what it is, and the size and date. Media rows say "Video · 1080p · 4:32" or "Photo · 4032 × 3024". It is on the laptop (albums home, album pages, Games) and on the phone (home and albums), and the choice is remembered.
- **Details.** On the laptop, **Details** in the right-click menu of a photo or video, in the viewer's ⋯ menu and in a game's menu lists what the app knows: the size to the byte, dimensions, duration, frame rate, codecs, dates, album, tags, subtitles, the file behind it and its SHA-256 (for a game: programs, sizes, container, drive letter and whether it is mounted), with a **Copy** button. On the phone it is in the long-press menu.
- **Password-protected archives when adding games.** An encrypted ZIP, RAR or 7z asks for its password the same way a media import does, one game at a time or in a bulk add (where the password that opened the last archive is tried first).

### Changed
- **The seek bar preview is a real picture from the video.** It used to show the nearest frame of the 6-frame filmstrip; it now shows the video at that moment (the nearest keyframe), and the card has the video's own shape: wide for landscape, tall for a phone video held upright. A video that can't be pictured gets just the time.
- **Updates are checked as soon as DPersonal starts**, not 20 seconds later, and every 12 hours after that. The progress bar in the update window is slimmer, with the percentage in the line under it.

### Fixed
- **Phone uploads from Private went to the library.** Choosing files in the Private tab put them in the public library and left the page on the Library tab. Uploads now go where they were started: the space and album that were open when **Upload media** was tapped.

### Notes
- Offline copies are for the Library only; the Private vault is never saved on the phone. They are plain files in the browser's own storage for that address, so clearing the site data, or opening the app at another address, starts empty. Videos that need converting (HEVC, AVI, …) are skipped, the app has to stay open while it downloads, and nothing needs to change on the PC.
- API: unchanged.

## 1.7.4

### Added
- **A preview when you point at the seek bar.** In the video player, pointing at the seek bar shows the frame nearest to that moment, with its time above the pointer. It uses the 6-frame filmstrip every video already has, so there is nothing new to store, and a video without a filmstrip yet shows just the time. The card follows the pointer, stays inside the window and stays while you drag.
- **Sorting in Games.** A sort button between **Add** and the search field orders the games by **Recently played** (as before, and the default; games never played come last, by name), **Recently added**, **First added**, **Name A–Z / Z–A** or **Largest first / Smallest first** (the size of the game's files). The choice is remembered, separately from the library's sort. Games exist on the PC only, so the phone has no equivalent.
- **Fold away "Continue watching".** Click the title of the row on the albums home to fold it away, and again to unfold it. Folded, the title says how many videos are waiting ("Continue watching · 3"). The choice is remembered.

### Fixed
- **The highlight of the tabs and of All / Any sat in the wrong place.** With two or more tags picked, the box behind **Library | Private | Games** moved off its tab and was as wide as the **Any** button, and the window kept redrawing. The two controls were sharing one animation; each now has its own.

### Notes
- On Windows the video sits in its own window above the app, so the seek bar preview is shown through a hole cut in that window. If the card doesn't show up over the video on your machine, please report it.

## 1.7.3

### Added
- **Add several games at once.** In **Games**, **+ Add → Many games from a folder…** treats every subfolder and every ZIP/RAR/7z in the folder you pick as a game, and **Several ZIP / RAR / 7z…** picks archives one by one. Dropping more than one folder or archive on the Games tab does the same (one item still opens the usual dialog). A review window fills in while the items are scanned: tick the ones to add, rename them, pick the main exe, add tags for all of them, and choose whether the originals are deleted afterwards. Things that aren't games are listed under **Skipped** with the reason, and games whose name is already added start unticked.
- **A queue for them.** The games are added one after the other, and the progress line says where it is ("Adding 3 of 12: Name"). A game that fails doesn't stop the rest. Declining the admin prompt, a missing VeraCrypt or a locked vault does stop it, and the games not reached are listed.

### Notes
- Windows still asks for admin permission once for each game, so a long list means as many prompts. Covers can be set afterwards from each game's ⋯ menu.
- Adding a single game works as before.

## 1.7.2

### Fixed
- **The subtitle (CC) and ⋯ menus were covered by the video on Windows.** In the video viewer, the CC menu (subtitle tracks, **Add subtitle file…**) and the ⋯ menu (**Save as…**, **Move to…**) opened underneath the video, so their items were cut off or couldn't be seen. The video now steps aside while one of them is open and comes back when it closes.

### Notes
- Internal clean-up, no change in behaviour: the video player and the phone/web server were each split into smaller modules, and their repeated set-up code is shared.
- Pull requests to `main` are now built and tested on Windows and Linux before they can be merged and tagged.

## 1.7.1

### Changed
- **A new logo.** A padlock with a play button, in every size: the Windows icon, the window and Linux icons, and the phone's home-screen icon and favicon.
- **The update window is easier to read.** It is wider and as tall as its notes need (it only scrolls when they don't fit), the notes sit directly on the window instead of in a grey box, and they keep their structure: section titles, bullets with a bold lead-in, `code`. There is a **Full notes on GitHub** link next to the notes.

### Fixed
- The notes in the update window were squeezed into a strip about 60 px tall, however long they were, so they had to be scrolled line by line.

### Notes
- The README is rewritten for people finding the project: diagrams of how it works, install and build steps, and security in one place.

## 1.7.0

### Added
- **Sorting on the phone.** A sort button in the top bar of the home page and of every album: Recently added, First added, Newest, Oldest, Name A–Z / Z–A (names sort naturally, `IMG_2` before `IMG_10`). The choice applies to albums and media and is remembered on the phone. Albums are ordered by their newest media; Unsorted stays first.
- **Video thumbnails right after import.** Videos used to get a thumbnail only after they were played once. The background pass now makes one for every video without it, a few seconds after the import ends, older videos included.
- **Video previews.** Each video also gets a filmstrip of 6 frames spread over it. On the desktop, move the pointer across a video tile to scrub through them. On the phone, hold a video tile to play them; the action menu for videos moves to a longer hold. Video tiles on the phone show the duration too.

### Changed
- **Games can share a drive letter.** Each game kept its own letter for good, so after about 15–20 games adding one failed with "No free drive letter". A letter only has to be free while the game is mounted: letters nobody uses are handed out first, then games share. Two games that share a letter can't run at the same time (the second says to pick another letter in Edit).
- **The ⋯ menu of a game card opens on click** and stays open until you click elsewhere or pick something; it used to close when the pointer left the button. **Add tag** opens in place in that menu.
- **Settings → Install as app** is shown greyed out when HTTPS is off, with a note that it needs HTTPS, instead of disappearing.

### Notes
- API: video items get `strip` (a filmstrip image id for `/api/thumb/{id}`, 6 square frames side by side); see `web/API.md`. `thumb` of a video is no longer null after its first play.
- Videos that can't be decoded (sound only, broken) get neither a thumbnail nor a filmstrip.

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
