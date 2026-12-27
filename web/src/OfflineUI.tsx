import { useEffect, useState } from 'react';
import { api, getSpace, type Item } from './api';
import { formatSize } from './filters';
import { Spinner } from './icons';
import { Confirm, Dialog, toast, type Ctl } from './modal';
import * as off from './offline';

const NEEDS_APP = 'Offline needs the installed app: on the PC, turn on Settings → Install as app.';
const NO_ROOM = "There isn't enough room on this phone.";

/** Offline rows for the menu of a photo or video: save it, or (once saved) keep it or remove it. Library only. */
export function ItemOfflineRows({ item, albumId, ctl }: { item: Item; albumId: string; ctl: Ctl }) {
  const o = off.useOffline();
  if (getSpace() !== 'library' && !item.local) return null;
  const r = o.get(item.id);

  const done = (msg: string) => { ctl.close(); toast(msg); };
  if (!r) {
    if (item.playable && item.kind === 'video' && item.direct === false) {
      return <div className="muted sheet-note">This video has to be converted for phones, so it can't be saved offline.</div>;
    }
    if (!off.canSave(item)) return null;
    return (
      <button className="row" onClick={async () => {
        if (!off.supported()) { done(NEEDS_APP); return; }
        const res = await off.save([item], albumId);
        done(res.ok ? 'Saving for offline' : NO_ROOM);
      }}>Save for offline<span className="row-sub">{formatSize(item.size)}</span></button>
    );
  }
  const pending = r.state === 'queued' || r.state === 'downloading' || r.state === 'paused';
  return (
    <>
      {r.state === 'done' && !r.pinned && (
        <button className="row" onClick={() => { off.keep(r.id); done('Kept offline'); }}>
          Keep offline<span className="row-sub">Saved while watching</span>
        </button>
      )}
      <button className="row" onClick={() => { void off.remove([r.id]); done(pending ? 'Stopped' : 'Removed from offline'); }}>
        {pending ? `Stop saving (${Math.round((r.have / Math.max(1, r.size)) * 100)}%)` : r.state === 'error' ? 'Remove' : 'Remove from offline'}
        {r.state === 'error' && <span className="row-sub">{r.error}</span>}
      </button>
    </>
  );
}

/** Offline rows for the menu of an album (or of a photo or video in it): save all of it, or take it off the phone. Library only. */
export function AlbumOfflineRows({ albumId, name, ctl }: { albumId: string; name: string; ctl: Ctl }) {
  const o = off.useOffline();
  if (getSpace() !== 'library' || albumId === 'offline') return null;
  const mine = o.inAlbum(albumId);
  return (
    <>
      <button className="row" onClick={() => ctl.swap((c) => <AlbumSaveDialog ctl={c} albumId={albumId} name={name} />)}>Save whole album for offline</button>
      {mine.length > 0 && (
        <button className="row" onClick={() => ctl.swap((c) => <RemoveAlbumDialog ctl={c} albumId={albumId} name={name} />)}>
          Remove album from offline<span className="row-sub">{mine.length} saved</span>
        </button>
      )}
    </>
  );
}

function RemoveAlbumDialog({ ctl, albumId, name }: { ctl: Ctl; albumId: string; name: string }) {
  const n = off.useOffline().inAlbum(albumId).length;
  return (
    <Confirm title="Remove from offline" danger label="Remove" onClose={ctl.close}
      text={`Remove ${n} offline ${n === 1 ? 'copy' : 'copies'} of "${name}" from this phone? The originals stay on the PC.`}
      onYes={async () => { await off.removeAlbum(albumId); ctl.close(); }} />
  );
}

/** Looks at the album, says what saving it takes, and starts. */
function AlbumSaveDialog({ ctl, albumId, name }: { ctl: Ctl; albumId: string; name: string }) {
  const o = off.useOffline();
  const [items, setItems] = useState<Item[] | null>(null);
  const [err, setErr] = useState('');
  const [free, setFree] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    void off.load();
    api.items(albumId).then((l) => { if (live) setItems(l); }).catch((e) => { if (live) setErr((e as Error).message); });
    void off.space().then((s) => { if (live && s) setFree(s.free - off.MARGIN); });
    return () => { live = false; };
  }, [albumId]);

  if (!off.supported()) {
    return <Dialog title="Save for offline" onClose={ctl.close}><p className="muted dlg-text">{NEEDS_APP}</p><div className="dlg-btns"><button className="btn" onClick={ctl.close}>OK</button></div></Dialog>;
  }
  const can = (items ?? []).filter(off.canSave);
  // Not on the phone yet, or a failed try.
  const fresh = can.filter((i) => { const r = o.get(i.id); return !r || r.state === 'error'; });
  // Also: saved while watching, which becomes "kept".
  const todo = can.filter((i) => { const r = o.get(i.id); return !r || r.state === 'error' || !r.pinned; });
  const bytes = fresh.reduce((n, i) => n + i.size, 0);
  const skipped = (items?.length ?? 0) - can.length;
  const tooBig = free !== null && bytes > free;

  const start = async () => {
    setBusy(true);
    const res = await off.save(todo, albumId, name);
    setBusy(false);
    if (!res.ok) { setErr(NO_ROOM); return; }
    ctl.close();
    toast(fresh.length ? `Saving ${fresh.length} ${fresh.length === 1 ? 'item' : 'items'} for offline` : 'Kept offline');
  };

  return (
    <Dialog title="Save album for offline" onClose={ctl.close}>
      {!items && !err && <div className="loading"><Spinner /></div>}
      {items && (
        <div className="dlg-text">
          <p className="muted" style={{ margin: '0 0 8px' }}>
            {todo.length === 0
              ? `Everything in "${name}" that a phone can play is already saved.`
              : `"${name}": ${fresh.length} ${fresh.length === 1 ? 'item' : 'items'} (${formatSize(bytes)}) will be saved on this phone. Keep the app open while it downloads.`}
          </p>
          {can.length - fresh.length > 0 && fresh.length > 0 && <p className="muted" style={{ margin: '0 0 8px' }}>{can.length - fresh.length} already saved.</p>}
          {skipped > 0 && <p className="muted" style={{ margin: '0 0 8px' }}>{skipped} can't be saved: they have to be converted, or phones can't open them.</p>}
          {free !== null && todo.length > 0 && <p className={tooBig ? 'error' : 'muted'} style={{ margin: 0 }}>{tooBig ? `This phone has room for about ${formatSize(Math.max(0, free))} more.` : `Room left on this phone: about ${formatSize(free)}.`}</p>}
        </div>
      )}
      {err && <p className="error dlg-text">{err}</p>}
      <div className="dlg-btns">
        <button className="btn" onClick={ctl.close} disabled={busy}>{todo.length === 0 && items ? 'Close' : 'Cancel'}</button>
        {items && todo.length > 0 && <button className="btn primary" disabled={busy || tooBig} onClick={start}>{busy ? <Spinner /> : 'Save'}</button>}
      </div>
    </Dialog>
  );
}

/** Small panel while photos and videos are being saved on purpose (what is kept from watching is quiet). */
export function OfflinePanel() {
  off.useOffline();
  const p = off.progress();
  if (!p || (!p.onPurpose && !p.error)) return null;
  return (
    <div className="upanel opanel">
      <div className="uhead">
        <div className="uhead-main">{p.error ? `Saving paused: ${p.error}` : `Saving for offline · ${p.count} left · ${p.pct}%`}</div>
        {p.error && <button className="link" onClick={off.resume}>Retry</button>}
        <button className="link danger-text" onClick={() => { void off.cancelPending(); }}>Cancel</button>
      </div>
      {!p.error && <div className="pbar"><div style={{ width: p.pct + '%' }} /></div>}
    </div>
  );
}

/** "Offline" in the More sheet. */
export function OfflineMoreRow({ open }: { open: () => void }) {
  const o = off.useOffline();
  const n = o.all.filter((r) => r.state === 'done').length;
  return (
    <button className="row" onClick={open}>
      <span className="row-main">Offline</span>
      <span className="row-sub">{n ? `${n} saved · ${formatSize(o.bytes)}` : 'Nothing saved'}</span>
    </button>
  );
}
