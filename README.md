# DPersonal

Media library with gallery and video player, shared with friends over the network, with a hidden encrypted private vault inside. Rust (egui) + libmpv.

```powershell
cargo run --release
```

Videos need `libmpv-2.dll`: `lib\` during development, next to the exe for release.

## Install

```powershell
cargo build --release
copy target\release\dpersonal.exe dist\dpersonal-setup.exe
```

Run `dpersonal-setup.exe` → **Install**. It copies itself to `%LOCALAPPDATA%\DPersonal`, adds Start Menu and Desktop shortcuts, the `dpersonal` command and an entry in Settings → Apps (uninstall there; the library and settings are kept). Release builds bundle `libmpv-2.dll`.

## Library and private vault

```
<library>\              public library (visible folder)
  library.json          network password check
  index.json, objects\  plain media and thumbnails
  .cache\               private vault (Hidden + System): encrypted
```

1. First start: create the library (pick a folder). An existing standalone vault can be moved into it.
2. After that DPersonal opens straight into the library, read-only. No password on this PC.
3. Click the **DPersonal** title 5 times (within 3 s) → **Code** → private password. The first time this creates the private vault.
4. With private unlocked: tabs **Library | Private | Games**, editing in both, Settings. **Lock** (padlock) closes private; auto-lock does too.

**Add files** (into the open album), **Import folder**, or drag & drop. A folder becomes an album; its subfolders become albums. A ZIP or RAR becomes one album named after the archive (multi-part RAR: pick `.part1.rar`). Encrypted archives are not supported.

## Games (private)

Needs [VeraCrypt](https://veracrypt.io). **Games → Add game ▾** → from a folder or a ZIP/RAR (or drop one): each game goes into its own VeraCrypt container (NTFS, game size + 20%) inside the private vault; archives are extracted straight into it. Creating a container asks for admin once. The container password is derived from the vault key.

**Play** mounts it to the game's drive letter, starts the exe, and unmounts ~6 s after the last process from that drive exits. **Open files** mounts it for browsing; **Stop** unmounts. Locking or closing the app force-unmounts everything; auto-lock waits while a game drive is mounted.

## Phone / friends (LAN)

1. Settings → **Network password** (for phones and friends), then Phone access → **Allow phone access on this network**. Windows Firewall asks once: allow **Private** networks only.
2. Scan the QR code, accept the certificate warning once, log in with the network password.
3. Closing the window keeps the server running in the background. Opening DPersonal again shows the window; Settings → **Quit DPersonal** stops it.

| | Library | Private |
|---|---|---|
| Browse, stream | network password | private unlocked on that device |
| Upload | everyone logged in | private unlocked |
| Edit, tag, delete | private unlocked on that device | private unlocked |

On the phone the same 5-tap trigger on the title opens private for that device only. Changing the network password logs every phone out. Web app source: `web/` (React). Rebuild it with `npm run build` in `web/` before `cargo build`; `web/dist` is embedded in the exe.

## Security

- Library: not encrypted (it's shared). The network password only gates phone logins (without one the server stays off); rate-limited to 5 wrong tries a minute.
- Private vault: Argon2id → wrapped random master key; AES-256-GCM, 1 MB chunks, per-file key, random file names; encrypted index and thumbnails.
- Private video is streamed to libmpv via `vault://`, decrypted in memory. No temp files.
- Key in RAM only; auto-lock on idle.
- The 5-tap trigger only hides the private vault from casual eyes; the web app code is visible to anyone logged in. The private password and the encryption are what protect it.

Deleting originals on an SSD doesn't guarantee they're unrecoverable.

`cargo test` runs crypto, vault, library, server API and libmpv playback tests.
