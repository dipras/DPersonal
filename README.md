<div align="center">

<img src="icons/icon.png" alt="DPersonal logo" width="128" height="128">

# DPersonal

**Your photos, videos and games on your own PC, with a private encrypted vault hidden inside.**
Browse them on the desktop, or from your phone over your own network. No cloud, no account.

[![Release](https://img.shields.io/github/v/release/dipras/DPersonal?color=5495fc&label=release)](https://github.com/dipras/DPersonal/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/dipras/DPersonal/build.yml?label=build)](https://github.com/dipras/DPersonal/actions)
![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-5495fc)
![Rust](https://img.shields.io/badge/rust-egui%20%2B%20libmpv-5495fc)

[Download](https://github.com/dipras/DPersonal/releases/latest) ·
[Install](#install) ·
[How it works](#how-it-works) ·
[Phone access](#phone-access) ·
[Security](#security) ·
[Changelog](CHANGELOG.md)

</div>

---

## What it is

DPersonal is a desktop media library with a gallery and a video player, written in Rust. It adds two things most galleries don't have:

| | |
|---|---|
| 🔒 **A hidden private vault** | Everything in it is encrypted (AES-256-GCM). It stays invisible until you unlock it, and videos play straight from the encrypted file without ever being decrypted to disk. |
| 📱 **Your phone is the second screen** | Turn on phone access and scan a QR code. Browse, stream, upload and organise from any phone browser, or install it as an app and keep albums on the phone to watch offline. Share just the library with friends, never the vault. |

It also keeps **games** in encrypted containers (Windows), remembers where you left each video, and converts videos on demand so they play on a slow connection.

## How it works

```mermaid
flowchart LR
    subgraph PC["Your PC · DPersonal"]
        direction TB
        L["📂 Library<br/>plain files, shareable"]
        P["🔒 Private vault<br/>encrypted, hidden"]
        G["🎮 Games<br/>VeraCrypt containers"]
    end
    PC -- "HTTPS on your network,<br/>or through your own tunnel" --> Phone["📱 Phone or friends<br/>browser / installed app"]
```

There are two places to keep media, and one hidden door between them:

| | **Library** | **Private vault** |
|---|---|---|
| Stored as | normal files in a folder you pick | encrypted objects with random names |
| Visible to | you, and friends with the network password | only you, after the master password |
| Phone | browse and stream with the network password | unlock with the master password on that device |
| Opened by | always there | click the **DPersonal** title **5 times** within 3 s |

```mermaid
flowchart TD
    NP["🔑 Network password"] --> LB["Browse and stream the Library"]
    MP["🗝️ Master password<br/>entered on that device"] --> PV["Open the Private vault"]
    MP --> ED["Upload, edit, tag, delete"]
```

On this PC the library is managed without a password. The two passwords only matter for phones and friends.

## Install

**Windows** and **Linux** (Wayland and X11). Grab the latest build from the [Releases page](https://github.com/dipras/DPersonal/releases/latest).

<details open>
<summary><b>Windows</b></summary>

Run `dpersonal-setup.exe` and click **Install**. It copies itself to `%LOCALAPPDATA%\DPersonal`, adds Start Menu and Desktop shortcuts, the `dpersonal` command, and an entry in *Settings → Apps*. Uninstall there; your library and settings are kept. The installer bundles `libmpv-2.dll`.

</details>

<details>
<summary><b>Linux</b></summary>

Install libmpv first: `libmpv2` on Debian/Ubuntu, `mpv-libs` on Fedora, `mpv` on Arch. Then, from `dpersonal-linux-x86_64.tar.gz`:

```sh
./dpersonal --install      # ~/.local/bin + an app menu entry, no root
dpersonal --uninstall      # removes both; library and ~/.config/DPersonal are kept
dpersonal --stop           # quits it when it runs in the background
```

Not available on Linux: the Games tab (games already in a vault stay untouched) and drag & drop from the file manager on Wayland (use **+ Add**).

</details>

<details>
<summary><b>Build from source</b></summary>

You need Rust and Node.js. Build the web app first, because `web/dist` is embedded in the executable:

```powershell
cd web
npm ci
npm run build
cd ..
cargo run --release
```

Videos need libmpv: put `libmpv-2.dll` in `lib\` while developing on Windows (next to the exe for a release), or install the system package on Linux. For a Windows installer: `cargo build --release`, then copy `target\release\dpersonal.exe` to `dist\dpersonal-setup.exe`.

`cargo test` runs the crypto, vault, library, server API and libmpv playback tests. On Linux, `cargo test -- --ignored window` also plays a video in a real window.

</details>

### Updates

DPersonal checks GitHub for a newer release right when it starts and twice a day. When there is one, an **Update 1.x.y** button appears in the top bar with the release notes and **Update now**, **Later** and **Skip this version**.

On Windows, *Update now* downloads `dpersonal-setup.exe`, verifies its SHA-256 against what GitHub publishes (`SHA256SUMS` is the fallback), closes DPersonal, installs over it and reopens it. Your library and settings stay, and nothing is run if the download or checksum fails. This catches a broken download; it is not a code signature, so an update is as trustworthy as this repository's releases. On Linux the button opens the release page. *Settings → Check for updates* turns it off; only the release is requested, nothing about you or your library is sent.

## Getting started

1. **Create the library.** On first start, pick a folder. An existing standalone vault can be moved into it.
2. **Add media.** **+ Add → Files…** or **Folder…**, or drag and drop. A folder becomes an album and its subfolders become albums too. A ZIP, RAR or 7z becomes one album named after the archive (multi-part RAR: pick `.part1.rar`). A password-protected one asks for its password first.
3. **Unlock the private vault.** Click the **DPersonal** title 5 times and enter the **Master password**. The first time, this sets it and creates the vault. Tabs **Library | Private | Games** appear. The padlock (**Lock**) closes it again, and so does auto-lock.

## Features

### Browse, sort and tag
- Albums and media in a grid; **sort** by recently added, first added, newest, oldest or name (natural order, so `IMG_2` comes before `IMG_10`). The same menu exists on the phone, and the choice is remembered. The button next to it switches between the **grid** and a **list**: one row per album or file, with a small picture, the name, what it is (video length and resolution, photo size, its tags) and its size and date (the date the list is sorted by). It applies to the library and to private, on the laptop and on the phone, and each remembers its own choice. On a narrow phone the albums list leaves the date out.
- **Tags**: *Tags ▾* lists every tag, most used first, with the number of results each would leave. Click for "has", **Exclude** (or right-click) for "not", and pick *All* or *Any* when you use several. Games have their own tags with the same filter.
- **Details.** Right-click a photo or video (or use ⋯ in the viewer), or ⋯ / right-click on a game, to see everything known about it: size to the byte, resolution (megapixels for a photo), length, frame rate and codecs, when it was added and the file's own date, album, tags, subtitles, where you stopped watching, which file holds it and its SHA-256. A game also shows its programs, the container and files sizes, drive letter and whether it is running. **Copy** puts it all on the clipboard. On the phone, hold a photo or video and choose **Details**.
- **Video tiles preview themselves.** Every video gets a thumbnail and a six-frame filmstrip shortly after import. Move the pointer across a tile on the desktop to scrub through it; on the phone, hold a tile to play it. Tiles also show the length and `4K` / `1080p` / `720p` badges.

### Video player
- Plays MKV and everything libmpv knows, with the subtitle tracks inside. SRT, VTT, ASS and SSA files next to a video are imported with it when the names match (`Film.mkv` + `Film.en.srt`, also inside a ZIP or RAR), or use **CC → Add subtitle file**. `J` switches subtitles. They are encrypted along with a private video.
- **Continue watching**: a video resumes where you left it, and unfinished ones are listed on the home page (right-click to remove one). Clips under a minute aren't remembered. Positions live with the media, so they are encrypted in private, and friends never see them.
- **Seek bar preview**: pointing at the seek bar shows a picture taken from the video itself at that moment (the nearest keyframe), with its time. The card has the video's own shape: wide for landscape, tall for a phone video held upright. A hidden second player makes the pictures, straight from the encrypted file, and lets go of it when you leave the video. A video that can't be pictured gets just the time.
- **Size and codecs** of every photo and video are remembered (video: length, frame rate, codecs, rotation too) and shown in the viewer, for example `1920×1080 · 1080p`.

### Move, export and keep it safe
- **Move** media (or a whole album with its tags and cover) between the Library, Private, or *another vault*: a DPersonal library on another folder or disk, or its private vault. Subtitles and watching positions go along, and every file is checked in its new place before the original is deleted. Moving out of Private asks first, because it is no longer encrypted there.
- **Export** to normal files with **Save as…** (`Ctrl+S`), **Export…** or **Export album…**. Subtitles come along, copies are checked against the stored checksum, and nothing is ever overwritten.
- To open another library: *Settings → Library → Change* (this locks private; phones then log in with that library's network password).

### Games (private, Windows only)
Needs [VeraCrypt](https://veracrypt.io).

```mermaid
flowchart LR
    A["Add game<br/>folder or ZIP/RAR"] --> B["Own VeraCrypt container<br/>NTFS, size + 20%"]
    B --> C["Play<br/>mount on its drive letter"]
    C --> D["Game runs"]
    D --> E["Last process exits"]
    E --> F["Unmount after ~6 s"]
```

Each game gets its own container inside the private vault, with a password derived from the vault key. Creating one asks for admin once. **Open files** mounts it for browsing and **Stop** unmounts it. Locking or closing the app force-unmounts everything, and auto-lock waits while a game drive is mounted. Games may share a drive letter, since it only has to be free while that game is mounted; two games on the same letter can't run at the same time.

A game archive can have a password too (ZIP, RAR or 7z, with or without encrypted file names): you are asked for it when the archive is opened, and a wrong one is caught before anything is created. When several archives are added together, the password that opened the previous one is tried on the next before asking again.

To add many at once, use **+ Add → Many games from a folder…** (every subfolder and ZIP/RAR/7z in the folder you pick is a game), **Several ZIP / RAR / 7z…**, or drop several folders or archives on the Games tab. You review what was found (names, main exe, what to skip, tags for all of them) and the games are added one after the other, with an admin prompt for each. A game that fails doesn't stop the rest.

The sort button on the Games tab orders the games by recently played (the default; games never played come last, by name), recently added, first added, name or size, and the choice is remembered separately from the library's. Games also have the grid | list switch: the list is a row per game with its last played time, size and tags, and Play, Stop and the ⋯ menu always at hand.

## Phone access

```mermaid
flowchart LR
    S["⚙️ Settings<br/>Phone access: on"] --> Q["Scan the QR code"]
    Q --> W["Accept the certificate<br/>warning once"]
    W --> N["Log in with the<br/>network password"]
    N --> B["📚 Browse and stream"]
    B -. "5 taps on the title +<br/>master password" .-> U["Upload, edit, Private"]
```

1. *Settings →* turn on **Phone access**. The first time it asks for a **Network password** (for phones and friends). Windows Firewall asks once: allow **Private** networks only. On Linux, open `8443/tcp` if you use a firewall.
2. Scan the QR code on the same Wi-Fi, accept the certificate warning once (*Advanced → Proceed*), and log in.
3. For the private vault and editing, tap the title 5 times on the phone and enter the master password. That unlocks uploads, editing and Private for that device only. Hold a photo or video for **Move**, **Set cover**, **Select** and **Delete**.

Changing the network password logs every phone out. Wrong network-password tries are limited to 5 a minute.

<details>
<summary><b>Install as an app (home-screen icon, full screen)</b></summary>

Optional, and it needs **HTTPS** (the switch is greyed out without it). Turn on *Settings → Install as app*. The PC creates its own certificate authority (it never leaves the PC and is created only when you switch this on). On the phone: scan the first QR code, install the downloaded certificate as a CA certificate (Settings shows the steps and the fingerprint to compare), then open the second QR code's address (`https://<pc-name>.local:8443`) and choose *Install app*.

Installing works on the default port 8443; port 443 only makes the address shorter (no `:8443`). Linux keeps ports below 1024 for root, so saving 443 in *Settings* asks for your password once. It does the same as:

```sh
echo net.ipv4.ip_unprivileged_port_start=80 | sudo tee /etc/sysctl.d/50-dpersonal.conf && sudo sysctl --system
```

It lets any program on this PC listen on port 80 and up (80 is used to send `http://` to `https://`). If you use a firewall, open `443/tcp` and `80/tcp`. Delete that file and reboot to undo it.

Phones that skip this keep using the browser. The server certificate follows the PC name and LAN IP by itself, and the phone's copy of the CA stays valid. If `.local` doesn't resolve, the same page works by the PC's IP. Switching it off, or switching HTTPS off, returns to the self-signed certificate. The service worker only stores the page and its scripts, never library content.

</details>

<details>
<summary><b>Watching offline (installed app, Library only)</b></summary>

With the app installed (above), a phone can keep photos and videos of the **Library** for when the PC can't be reached. The **Private** vault is never saved: nothing from it is stored on the phone.

- **Save a whole album.** Open an album, tap **⋯** and choose **Save whole album for offline**. It says how many items that is and how much space it takes, and checks that the phone has room.
- **Save one item.** In the viewer, **⋯** has **Save for offline** (and **Remove from offline**) for that photo or video.
- **Videos you watch are kept too.** A video that has played for about 10 seconds is also saved on the phone, up to about 4 GB in all (not when the phone reports mobile data or data saving). The oldest of these go first. **Keep offline** protects one; **Offline → ⋯ → Keep videos I watch** turns this off.
- **Open it away from home.** With the PC out of reach the app opens on **Offline**: the saved albums, played from the phone, with their subtitles and where you left each video. **Try again** goes back to the library once the PC answers. While online it is under **More → Offline**.

Only files a phone can play as they are are saved; a video that has to be converted (HEVC, AVI, …) is skipped, and the album dialog says how many. The copies live in the browser's own storage for this address: clearing the site data, or opening the app at another address (a different IP), starts empty. The app has to stay open while it downloads; it picks up where it stopped. The PC does nothing extra for this.

</details>

<details>
<summary><b>From outside your home, a tunnel or VPN</b></summary>

*Reachable from* picks who can connect: this PC only (`localhost`), the network (`0.0.0.0`), or the network with IPv6 (`[::]`). When a tunnel adds its own encryption, turn **HTTPS** off, best together with `localhost`:

```sh
tailscale serve 8443
cloudflared tunnel --url http://localhost:8443
```

Plain HTTP on `0.0.0.0` or `[::]` is readable by others on the same network. Closing the window keeps the server running in the background; *Settings → Quit DPersonal* stops it.

</details>

### Video quality on the phone

Tap the size at the bottom of the player (`1080p`, `720p` …) to choose **Auto**, **Original** or a smaller size.

```mermaid
flowchart TD
    P["▶ Play on the phone"] --> M{"Choice"}
    M -- "Original" --> O["Original file"]
    M -- "1080p / 720p / 480p" --> C["Converted copy"]
    M -- "Auto" --> A{"Browser can play<br/>the file and its sound?"}
    A -- "no: HEVC, AC-3/DTS, MKV, AVI…" --> C
    A -- "yes" --> F{"Connection fast<br/>enough?"}
    F -- "yes, or unknown" --> O
    F -- "too slow" --> C
```

A converted copy is made by the laptop the first time a size is watched (H.264 + stereo AAC in 6-second pieces, starting where you are, so seeking works). Only what was watched is kept, in the user's cache folder (encrypted for private). *Settings → Phone video kept for / limit* controls how long and how much (7 days and 5 GB by default; the least recently watched goes first), and **Clear now** deletes it all. Converting uses the CPU, two videos at most at a time. If a conversion fails, the original plays.

Phones get the same subtitles (without ASS styling; picture subtitles such as PGS only show on the desktop). Safari doesn't play MKV, and Chrome can't play AC-3 or DTS sound.

## Security

```mermaid
flowchart LR
    PW["Master password"] -- "Argon2id" --> K["Key that unwraps"]
    K --> MK["Master key<br/>random, in RAM only"]
    MK --> FK["Per-file key"]
    FK -- "AES-256-GCM<br/>1 MB chunks" --> OBJ[("Encrypted objects<br/>random file names")]
    OBJ -- "vault://" --> MPV["libmpv<br/>decrypts in memory"]
```

- **Private vault:** Argon2id wraps a random master key; AES-256-GCM with 1 MB chunks and a key per file; random file names; the index and thumbnails are encrypted too.
- **Playback:** private video is streamed to libmpv through `vault://` and decrypted in memory. No temp files.
- **The key lives in RAM only**, and auto-lock clears it when idle.
- **Library:** not encrypted, because it is shared. The network password only gates phone logins (without one, the server stays off).
- **Updates and privacy:** the only outgoing request is the release check, and it can be turned off.

> [!NOTE]
> The 5-click trigger only hides the private vault from casual eyes. The web app's code is visible to anyone logged in; the master password and the encryption are what protect your files.
> Deleting originals on an SSD doesn't guarantee they can't be recovered, and traces of a file that was in the Library can remain on the disk after it moves to Private.

## Under the hood

| | |
|---|---|
| Desktop app | Rust, [egui](https://github.com/emilk/egui) / eframe |
| Video | [libmpv](https://mpv.io), reading encrypted objects through a custom `vault://` stream |
| Phone / web app | React, served by the built-in HTTPS server (`web/`, embedded in the exe). API: [web/API.md](web/API.md) |
| Crypto | Argon2id, AES-256-GCM |
| Games | VeraCrypt containers (Windows) |
| Releases | GitHub Actions on version tags: installer, `SHA256SUMS`, notes taken from [CHANGELOG.md](CHANGELOG.md) |

## Project layout

```
src/            the desktop app and the server (app/ is the UI)
web/            the phone web app (React), API.md describes the endpoints
icons/          app icons
archive/        an early prototype of the server
.github/        the release workflow
```

## Contributing

Issues and pull requests are welcome. Please run `cargo test` before sending a change, and add a line to [CHANGELOG.md](CHANGELOG.md) for anything a user would notice.
