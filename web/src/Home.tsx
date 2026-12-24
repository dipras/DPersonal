import { useEffect, useMemo, useRef, useState } from 'react';
import { api, isAuthError, type Item, type Library, type Space } from './api';
import { matchesAlbum, matchesItem, tagFilterActive, albumMeta, formatDate, type Filter } from './filters';
import { albumMenu, itemMenu } from './edit';
import { IconMore, IconSearch, Spinner } from './icons';
import ItemRow from './ItemRow';
import { closeModal, useLongPress } from './modal';
import TagBar from './TagBar';
import Tile from './Tile';
import Thumb from './Thumb';
import { SortButton, itemDate, sortCards, sortItems, useSort } from './sort';
import { onUploadFinished } from './uploadQueue';
import { ViewButton, useView } from './view';
import Viewer from './Viewer';

interface CardInfo { id: string; name: string; cover: string | null; meta: string; tags: string[]; updated: number }

interface Props {
  active: boolean;
  filter: Filter;
  setFilter: (f: Filter) => void;
  viewerIndex: number | null;
  openAlbum: (id: string) => void;
  openViewer: (i: number) => void;
  closeViewer: () => void;
  searching: boolean;
  readOnly: boolean;
  space: Space;
  onTitleTap: () => void;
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

  const input = useRef<HTMLInputElement>(null);
  useEffect(() => { if (p.active && p.searching) input.current?.focus(); }, [p.active, p.searching]);

  const sort = useSort();
  const list = useView() === 'list';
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
    const out: CardInfo[] = [];
    if (lib.unsorted.count > 0 && matchesAlbum({ name: 'Unsorted', tags: [] }, filter)) {
      out.push({ id: 'unsorted', name: 'Unsorted', cover: lib.unsorted.cover, meta: albumMeta(lib.unsorted.count, lib.unsorted.photos, lib.unsorted.videos), tags: [], updated: 0 });
    }
    const albums = sortCards(lib.albums.filter((a) => matchesAlbum(a, filter)), sort);
    for (const a of albums) out.push({ id: a.id, name: a.name, cover: a.cover, meta: albumMeta(a.count, a.photos, a.videos), tags: a.tags, updated: a.updated });
    return out;
  }, [lib, filter, sort]);

  const media = useMemo(() => (filtering && unsorted ? sortItems(unsorted.filter((i) => matchesItem(i, filter)), sort) : []), [filtering, unsorted, filter, sort]);

  useEffect(() => { if (p.viewerIndex !== null && unsorted && media.length === 0) p.closeViewer(); }, [p.viewerIndex, unsorted, media.length]); // eslint-disable-line react-hooks/exhaustive-deps

  const loadSets = async () => [...(lib?.albums.map((a) => a.tags) ?? []), ...(hasUnsorted ? await api.items('unsorted') : []).map((i) => i.tags)];
  const sets = useMemo(
    () => (lib && (!hasUnsorted || unsorted) ? [...lib.albums.map((a) => a.tags), ...(unsorted ?? []).map((i) => i.tags)] : null),
    [lib, hasUnsorted, unsorted]);

  return (
    <div className="screen">
      <header className="topbar">
        <h1 className="brand" onClick={p.onTitleTap}>DPersonal</h1>
        {p.space === 'private' && !p.searching && <span className="space-name">Private</span>}
        {p.searching && <label className="search">
          <IconSearch />
          <input ref={input} type="search" placeholder="Search albums and tags" value={filter.q} onChange={(e) => setFilter({ ...filter, q: e.target.value })} />
        </label>}
        {!p.searching && <span className="spacer" />}
        {!p.searching && <ViewButton />}
        {!p.searching && <SortButton />}
      </header>
      {lib && <TagBar totals={lib.tag_counts} sets={sets} loadSets={loadSets} filter={filter} setFilter={setFilter} />}

      {!lib && !err && <div className="loading"><Spinner /></div>}
      {err && <p className="error pad">{err}</p>}

      {lib && (
        <>
          {cards.length === 0 && <p className="muted pad">{lib.albums.length === 0 && !hasUnsorted ? 'Nothing here yet.' : 'No albums match.'}</p>}
          <div className={list ? 'list' : 'grid albums'}>
            {cards.map((c) => {
              const Card = list ? AlbumRow : AlbumCard;
              return (
                <Card key={c.id} c={c} readOnly={p.readOnly} open={() => p.openAlbum(c.id)}
                  actions={() => albumMenu({ id: c.id, name: c.name, tags: c.tags }, lib.tags, { changed: () => { closeModal(); reload(); }, deleted: () => { closeModal(); reload(); } })} />
              );
            })}
          </div>

          {filtering && media.length > 0 && (
            <>
              <h2 className="section">Media</h2>
              <div className={list ? 'list' : 'grid tiles'}>
                {media.map((it, i) => {
                  const onLong = () => { if (!p.readOnly) itemMenu(it, 'unsorted', { done: () => { closeModal(); reload(); } }); };
                  return list
                    ? <ItemRow key={it.id} item={it} date={itemDate(it, sort)} selecting={false} selected={false} onTap={() => p.openViewer(i)} onLong={onLong} />
                    : <Tile key={it.id} item={it} selecting={false} selected={false} onTap={() => p.openViewer(i)} onLong={onLong} />;
                })}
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

interface CardProps { c: CardInfo; open: () => void; actions: () => void; readOnly: boolean }

/** An album as a row (the list layout of `AlbumCard`): small cover, name over its count and tags, the date of its newest media. */
function AlbumRow({ c, open, actions, readOnly }: CardProps) {
  const editable = c.id !== 'unsorted' && !readOnly;
  const lp = useLongPress(() => { if (editable) actions(); });
  return (
    <div className={'row-wrap' + (editable ? ' with-more' : '')}>
      <button className="row-item" onClick={open} {...lp}>
        <span className="row-thumb"><Thumb id={c.cover} /></span>
        <span className="row-text">
          <span className="row-name">{c.name}</span>
          <span className="row-sub">{c.tags.length ? c.meta + ' · ' + c.tags.map((t) => '#' + t).join(' ') : c.meta}</span>
        </span>
        <span className="row-side"><span>{formatDate(c.updated)}</span></span>
      </button>
      {editable && <button className="row-more" onClick={actions} aria-label={'Actions for ' + c.name}><IconMore /></button>}
    </div>
  );
}

function AlbumCard({ c, open, actions, readOnly }: CardProps) {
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
