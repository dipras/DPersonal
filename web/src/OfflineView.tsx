import { useEffect } from 'react';
import { formatSize } from './filters';
import { IconBack, IconCheck, IconImage, IconMore, IconPlay } from './icons';
import { itemMenu } from './edit';
import { Confirm, Sheet, closeModal, openModal, toast, useLongPress, type Ctl } from './modal';
import * as off from './offline';
import Viewer from './Viewer';

interface Props {
  /** The PC could not be reached: this is all there is, so it fills the screen. */
  standalone?: boolean;
  viewerIndex: number | null;
  openViewer: (i: number) => void;
  closeViewer: () => void;
  back: () => void;
  retry?: () => void;
}

const duration = (s: number) => {
  const t = Math.round(s), h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), sec = t % 60;
  return h ? `${h}:${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}` : `${m}:${String(sec).padStart(2, '0')}`;
};

/** What this phone has saved, by album. Tapping opens the same viewer as everywhere, playing from the phone. */
export default function OfflineView({ standalone, viewerIndex, openViewer, closeViewer, back, retry }: Props) {
  const o = off.useOffline();
  const sorted = [...o.all].sort((a, b) => a.albumName.localeCompare(b.albumName) || a.albumId.localeCompare(b.albumId) || b.item.modified - a.item.modified);
  const groups: { id: string; name: string; recs: off.Saved[] }[] = [];
  for (const r of sorted) {
    const g = groups[groups.length - 1];
    if (g && g.id === r.albumId) g.recs.push(r); else groups.push({ id: r.albumId, name: r.albumName, recs: [r] });
  }
  const ready = sorted.filter((r) => r.state === 'done');
  const flat = ready.map(off.localItem);

  // The viewer closes when its list becomes empty (the last copy was removed).
  useEffect(() => { if (viewerIndex !== null && flat.length === 0) closeViewer(); }, [viewerIndex, flat.length]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <div className="screen">
      <header className="topbar">
        {standalone ? (
          <>
            <h1 className="brand">DPersonal</h1>
            <span className="space-name">Offline</span>
            <span className="spacer" />
            {retry && <button className="link" onClick={retry}>Try again</button>}
          </>
        ) : (
          <>
            <button className="icon-btn" onClick={back} aria-label="Back"><IconBack /></button>
            <div className="title">
              <div className="title-name">Offline</div>
              <div className="title-sub">{ready.length} saved · {formatSize(o.bytes)}</div>
            </div>
          </>
        )}
        <button className="icon-btn" onClick={() => openModal((c) => <OfflineSettings ctl={c} />)} aria-label="Offline settings"><IconMore /></button>
      </header>

      {standalone && <p className="muted pad" style={{ paddingBottom: 0 }}>Can't reach your PC. This is what is saved on this phone: {ready.length} {ready.length === 1 ? 'item' : 'items'}, {formatSize(o.bytes)}.</p>}
      {groups.length === 0 && (
        <p className="muted pad">
          Nothing is saved on this phone yet. Open an album, tap ⋯ and choose “Save whole album for offline”, or just watch a video: it is kept here for you.
        </p>
      )}

      {groups.map((g) => (
        <section key={g.id}>
          <div className="ohead">
            <h2 className="section">{g.name} <span className="muted">· {g.recs.length} · {formatSize(g.recs.reduce((n, r) => n + r.have, 0))}</span></h2>
            <button className="icon-btn" aria-label={'Remove ' + g.name + ' from offline'} onClick={() => openModal((c) => <RemoveGroup ctl={c} id={g.id} name={g.name} n={g.recs.length} />)}><IconMore /></button>
          </div>
          <div className="grid tiles">
            {g.recs.map((r) => (
              <LocalTile key={r.id} r={r}
                onTap={() => openViewer(Math.max(0, ready.indexOf(r)))}
                onLong={() => itemMenu(off.localItem(r), 'offline', { done: closeModal, readOnly: true })} />
            ))}
          </div>
        </section>
      ))}

      {viewerIndex !== null && flat.length > 0 && (
        <Viewer items={flat} start={Math.min(viewerIndex, flat.length - 1)} albumId="offline" readOnly
          onClose={closeViewer} onMediaError={() => {}} onChanged={() => {}} />
      )}
    </div>
  );
}

function LocalTile({ r, onTap, onLong }: { r: off.Saved; onTap: () => void; onLong: () => void }) {
  const lp = useLongPress(onLong);
  const thumb = off.useLocalThumb(r.item.thumb);
  const done = r.state === 'done';
  return (
    <button data-id={r.id} className={'tile' + (done ? '' : ' pending')} onClick={done ? onTap : onLong} {...lp}>
      <div className="thumb">{thumb ? <img src={thumb} alt="" draggable={false} /> : <span className="thumb-ph"><IconImage /></span>}</div>
      {r.item.kind === 'video' && <span className="badge play"><IconPlay /></span>}
      {done && r.item.kind === 'video' && r.item.media && r.item.media.dur > 0 && <span className="badge dur">{duration(r.item.media.dur)}</span>}
      {!done && <span className="tile-state">{r.state === 'error' ? 'Failed' : r.state === 'paused' ? 'Paused' : Math.round((r.have / Math.max(1, r.size)) * 100) + '%'}</span>}
    </button>
  );
}

function RemoveGroup({ ctl, id, name, n }: { ctl: Ctl; id: string; name: string; n: number }) {
  return (
    <Confirm title="Remove from offline" danger label="Remove" onClose={ctl.close}
      text={`Remove ${n} offline ${n === 1 ? 'copy' : 'copies'} of "${name}" from this phone? The originals stay on the PC.`}
      onYes={async () => { await off.removeAlbum(id); ctl.close(); }} />
  );
}

function OfflineSettings({ ctl }: { ctl: Ctl }) {
  const o = off.useOffline();
  const watched = o.all.filter((r) => !r.pinned && r.state === 'done');
  const auto = off.autoOn();
  return (
    <Sheet title="Offline" onClose={ctl.close}>
      <div className="sheet-scroll">
        <button className="row" aria-pressed={auto} onClick={() => off.setAuto(!auto)}>
          <span className="row-main">Keep videos I watch</span>{auto && <IconCheck />}
        </button>
        <p className="muted sheet-hint" style={{ padding: '0 8px' }}>
          A video you have watched for a few seconds is also saved here (on Wi-Fi), up to about 4 GB. The oldest of these go first.
        </p>
        <button className="row" disabled={watched.length === 0} onClick={() => { void off.removeWatched(); ctl.close(); toast('Removed'); }}>
          Remove videos kept from watching<span className="row-sub">{formatSize(watched.reduce((n, r) => n + r.have, 0))}</span>
        </button>
        <button className="row danger-text" disabled={o.all.length === 0}
          onClick={() => ctl.swap((c) => (
            <Confirm title="Remove everything" danger label="Remove" onClose={c.close}
              text="Remove every offline copy from this phone? The originals stay on the PC."
              onYes={async () => { await off.removeAll(); c.close(); }} />
          ))}>
          Remove everything<span className="row-sub">{formatSize(o.bytes)}</span>
        </button>
      </div>
    </Sheet>
  );
}
