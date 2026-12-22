import { useEffect, useMemo, useState } from 'react';
import { api, isAuthError, type Item, type Library, type Space } from './api';
import { emptyFilter, matchesAlbum, matchesItem, tagFilterActive, albumMeta, type Filter } from './filters';
import { albumMenu } from './edit';
import { IconLock, IconMore, IconSearch, Spinner } from './icons';
import { closeModal, useLongPress } from './modal';
import Tile from './Tile';
import Thumb from './Thumb';
import { onUploadFinished } from './uploadQueue';
import Viewer from './Viewer';

interface Props {
  active: boolean;
  filter: Filter;
  setFilter: (f: Filter) => void;
  viewerIndex: number | null;
  openAlbum: (id: string) => void;
  openViewer: (i: number) => void;
  closeViewer: () => void;
  onLogout: () => void;
  readOnly: boolean;
  space: Space;
  onTitleTap: () => void;
  onSpace: (s: Space) => void;
  onLockPrivate: () => void;
  registerNames: (l: Library) => void;
  onMediaError: () => void;
}

export default function Home(p: Props) {
  const { filter, setFilter } = p;
  const [lib, setLib] = useState<Library | null>(null);
  const [err, setErr] = useState('');
  const [unsorted, setUnsorted] = useState<Item[] | null>(null);
  const [rev, setRev] = useState(0);
  const reload = () => setRev((r) => r + 1);
  useEffect(() => onUploadFinished(reload), []);

  useEffect(() => {
    if (!p.active) return;
    let dead = false;
    setErr('');
    api.library().then((l) => { if (!dead) { p.registerNames(l); setLib(l); } })
      .catch((e) => { if (!dead && !isAuthError(e)) setErr(e.message); });
    return () => { dead = true; };
  }, [p.active, rev]);

  const filtering = tagFilterActive(filter);
  const hasUnsorted = !!lib && lib.unsorted.count > 0;

  useEffect(() => {
    if (!p.active || !filtering || !hasUnsorted) return;
    let dead = false;
    api.items('unsorted').then((r) => { if (!dead) setUnsorted(r); }).catch(() => {});
    return () => { dead = true; };
  }, [p.active, filtering, hasUnsorted, rev]);

  const cards = useMemo(() => {
    if (!lib) return [];
    const list: { id: string; name: string; cover: string | null; meta: string; tags: string[] }[] = [];
    if (lib.unsorted.count > 0 && matchesAlbum({ name: 'Unsorted', tags: [] }, filter)) {
      list.push({ id: 'unsorted', name: 'Unsorted', cover: lib.unsorted.cover, meta: albumMeta(lib.unsorted.count, lib.unsorted.photos, lib.unsorted.videos), tags: [] });
    }
    for (const a of lib.albums) {
      if (matchesAlbum(a, filter)) list.push({ id: a.id, name: a.name, cover: a.cover, meta: albumMeta(a.count, a.photos, a.videos), tags: a.tags });
    }
    return list;
  }, [lib, filter]);

  const media = useMemo(() => (filtering && unsorted ? unsorted.filter((i) => matchesItem(i, filter)) : []), [filtering, unsorted, filter]);

  useEffect(() => { if (p.viewerIndex !== null && unsorted && media.length === 0) p.closeViewer(); }, [p.viewerIndex, unsorted, media.length]); // eslint-disable-line react-hooks/exhaustive-deps

  const cycle = (t: string) => {
    const tags = { ...filter.tags };
    const s = tags[t];
    if (!s) tags[t] = 'inc'; else if (s === 'inc') tags[t] = 'exc'; else delete tags[t];
    setFilter({ ...filter, tags });
  };
  const incCount = Object.values(filter.tags).filter((s) => s === 'inc').length;
  const anyFilter = filtering || filter.q.trim() !== '';

  return (
    <div className="screen">
      <header className="topbar">
        <h1 className="brand" onClick={p.onTitleTap}>DPersonal</h1>
        <label className="search">
          <IconSearch />
          <input type="search" placeholder="Search albums" value={filter.q} onChange={(e) => setFilter({ ...filter, q: e.target.value })} />
        </label>
        <button className="icon-btn" onClick={p.onLogout} aria-label="Lock"><IconLock /></button>
      </header>
      {!p.readOnly && (
        <div className="spacebar">
          <span className="seg small">
            <button className={p.space === 'library' ? 'on' : ''} onClick={() => p.onSpace('library')}>Library</button>
            <button className={p.space === 'private' ? 'on' : ''} onClick={() => p.onSpace('private')}>Private</button>
          </span>
          <button className="link" onClick={p.onLockPrivate}>Lock</button>
        </div>
      )}

      {lib && lib.tags.length > 0 && (
        <div className="tagbar">
          <div className="tagrow">
            {lib.tags.map((t) => (
              <button key={t} className={'chip btn-chip ' + (filter.tags[t] ?? '')} onClick={() => cycle(t)}>#{t}</button>
            ))}
          </div>
          {(incCount >= 2 || anyFilter) && (
            <div className="tagtools">
              {incCount >= 2 && (
                <span className="seg small">
                  <button className={filter.mode === 'all' ? 'on' : ''} onClick={() => setFilter({ ...filter, mode: 'all' })}>All</button>
                  <button className={filter.mode === 'any' ? 'on' : ''} onClick={() => setFilter({ ...filter, mode: 'any' })}>Any</button>
                </span>
              )}
              {anyFilter && <button className="link" onClick={() => setFilter({ ...emptyFilter, mode: filter.mode })}>Clear</button>}
            </div>
          )}
        </div>
      )}

      {!lib && !err && <div className="loading"><Spinner /></div>}
      {err && <p className="error pad">{err}</p>}

      {lib && (
        <>
          {cards.length === 0 && <p className="muted pad">{lib.albums.length === 0 && !hasUnsorted ? 'Nothing here yet.' : 'No albums match.'}</p>}
          <div className="grid albums">
            {cards.map((c) => (
              <AlbumCard key={c.id} c={c} readOnly={p.readOnly} open={() => p.openAlbum(c.id)}
                actions={() => albumMenu({ id: c.id, name: c.name, tags: c.tags }, lib.tags, { changed: () => { closeModal(); reload(); }, deleted: () => { closeModal(); reload(); } })} />
            ))}
          </div>

          {filtering && media.length > 0 && (
            <>
              <h2 className="section">Media</h2>
              <div className="grid tiles">
                {media.map((it, i) => (
                  <Tile key={it.id} item={it} selecting={false} selected={false} onTap={() => p.openViewer(i)} onLong={() => {}} />
                ))}
              </div>
            </>
          )}
        </>
      )}

      {p.viewerIndex !== null && media.length > 0 && (
        <Viewer items={media} start={Math.min(p.viewerIndex, media.length - 1)} albumId="unsorted" readOnly={p.readOnly} onClose={p.closeViewer} onMediaError={p.onMediaError} onChanged={reload} />
      )}
    </div>
  );
}

function AlbumCard({ c, open, actions, readOnly }: {
  c: { id: string; name: string; cover: string | null; meta: string; tags: string[] };
  open: () => void; actions: () => void; readOnly: boolean;
}) {
  const editable = c.id !== 'unsorted' && !readOnly;
  const lp = useLongPress(() => { if (editable) actions(); });
  return (
    <div className="card-wrap">
      <button className="card" onClick={open} {...lp}>
        <Thumb id={c.cover} />
        <div className="card-body">
          <div className="card-name" title={c.name}>{c.name}</div>
          <div className="card-meta">{c.meta}</div>
          <div className="chips">
            {c.tags.slice(0, 2).map((t) => <span key={t} className="chip clip">#{t}</span>)}
            {c.tags.length > 2 && <span className="chip more">+{c.tags.length - 2}</span>}
          </div>
        </div>
      </button>
      {editable && <button className="card-more" onClick={actions} aria-label={'Actions for ' + c.name}><IconMore /></button>}
    </div>
  );
}
