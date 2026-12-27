import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, getSpace, isAuthError, type Item, type Library } from './api';
import { albumMenu, coverFlow, deleteItemsFlow, itemMenu, itemTagsFlow, moveFlow } from './edit';
import { IconBack, IconClose, IconMore, Spinner } from './icons';
import { exitSelection, unwindLayers, useSelectionLayer } from './modal';
import { emptyFilter, matchesItem, tagCounts, type Filter } from './filters';
import TagBar from './TagBar';
import ItemRow from './ItemRow';
import Tile from './Tile';
import { SortButton, itemDate, sortItems, useSort } from './sort';
import { onUploadFinished } from './uploadQueue';
import { ViewButton, useView } from './view';
import Viewer from './Viewer';

interface Props {
  albumId: string;
  name: string;
  readOnly: boolean;
  viewerIndex: number | null;
  back: () => void;
  openViewer: (i: number) => void;
  closeViewer: () => void;
  onMediaError: () => void;
  registerNames: (l: Library) => void;
}
type Kind = 'all' | 'image' | 'video';

export default function AlbumView(p: Props) {
  const [items, setItems] = useState<Item[] | null>(null);
  const [lib, setLib] = useState<Library | null>(null);
  const [err, setErr] = useState('');
  const [kind, setKind] = useState<Kind>('all');
  const [filter, setFilter] = useState<Filter>(emptyFilter);
  const [sel, setSel] = useState<Set<string> | null>(null);
  const alive = useRef(true);
  const isUnsorted = p.albumId === 'unsorted';

  useSelectionLayer(sel !== null, () => setSel(null));

  const load = useCallback(() => {
    Promise.all([api.items(p.albumId), api.library()]).then(([it, l]) => {
      if (!alive.current) return;
      setItems(it); setLib(l); p.registerNames(l);
      setSel((s) => (s ? new Set([...s].filter((id) => it.some((x) => x.id === id))) : s));
    }).catch((e) => { if (alive.current && !isAuthError(e)) setErr(e.message); });
  }, [p.albumId]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    alive.current = true;
    setItems(null); setErr(''); setSel(null); setFilter(emptyFilter);
    load();
    return () => { alive.current = false; };
  }, [load]);
  useEffect(() => onUploadFinished(load), [load]);

  const sort = useSort();
  const rows = useView() === 'list';
  const album = lib?.albums.find((a) => a.id === p.albumId);
  const name = isUnsorted ? 'Unsorted' : album?.name ?? p.name;
  const list = useMemo(() => sortItems((items ?? []).filter((i) => (kind === 'all' || i.kind === kind) && matchesItem(i, filter)), sort), [items, kind, filter, sort]);
  // Only Unsorted items have their own tags.
  const sets = useMemo(() => (isUnsorted ? (items ?? []).filter((i) => kind === 'all' || i.kind === kind).map((i) => i.tags) : []), [isUnsorted, items, kind]);
  const totals = useMemo(() => tagCounts(sets), [sets]);

  // viewer closes when its list becomes empty (last item deleted/moved)
  useEffect(() => { if (p.viewerIndex !== null && items && list.length === 0) p.closeViewer(); }, [p.viewerIndex, items, list.length]); // eslint-disable-line react-hooks/exhaustive-deps

  const selected = sel ? list.filter((i) => sel.has(i.id)) : [];
  const ids = selected.map((i) => i.id);
  const toggle = (id: string) => setSel((s) => { const n = new Set(s); if (n.has(id)) n.delete(id); else n.add(id); return n; });

  const afterEdit = () => { unwindLayers(); load(); };
  /** From the long-press menu: close it (and the viewer), then start selecting with this item. */
  const startSelecting = (id: string) => {
    window.addEventListener('popstate', () => setTimeout(() => setSel(new Set([id])), 0), { once: true });
    unwindLayers(p.viewerIndex !== null ? 1 : 0);
  };
  const menu = () => {
    const a = isUnsorted ? { id: 'unsorted', name: 'Unsorted', tags: [] as string[] } : album;
    if (!a) return;
    albumMenu(a, lib?.tags ?? [], {
      changed: load,
      deleted: () => unwindLayers(1), // pops the sheet and leaves the album
      readOnly: p.readOnly || isUnsorted, // everyone can save an album for offline; only the owner edits (never Unsorted)
    });
  };
  // Library: the sheet has Save for offline for everyone. Private: only the owner's edits, which Unsorted has none of.
  const hasMenu = getSpace() === 'library' || (!isUnsorted && !p.readOnly);

  return (
    <div className="screen">
      {sel ? (
        <header className="topbar">
          <button className="icon-btn" onClick={exitSelection} aria-label="Cancel selection"><IconClose /></button>
          <div className="title"><div className="title-name">{sel.size} selected</div></div>
          <button className="link" onClick={() => setSel(new Set(sel.size === list.length ? [] : list.map((i) => i.id)))}>
            {sel.size === list.length && list.length > 0 ? 'Select none' : 'Select all'}
          </button>
        </header>
      ) : (
        <header className="topbar">
          <button className="icon-btn" onClick={p.back} aria-label="Back"><IconBack /></button>
          <div className="title">
            <div className="title-name">{name}</div>
            {items && <div className="title-sub">{list.length} item{list.length === 1 ? '' : 's'}</div>}
          </div>
          <ViewButton />
          <SortButton />
          {hasMenu && <button className="icon-btn" onClick={menu} aria-label="Album actions" disabled={!album && !isUnsorted}><IconMore /></button>}
        </header>
      )}
      <div className="seg-wrap">
        <span className="seg">
          {(['all', 'image', 'video'] as Kind[]).map((k) => (
            <button key={k} className={kind === k ? 'on' : ''} onClick={() => setKind(k)}>
              {k === 'all' ? 'All' : k === 'image' ? 'Photos' : 'Videos'}
            </button>
          ))}
        </span>
      </div>

      {isUnsorted && !sel && <TagBar totals={totals} sets={sets} loadSets={async () => sets} filter={filter} setFilter={setFilter} />}

      {!items && !err && <div className="loading"><Spinner /></div>}
      {err && <p className="error pad">{err}</p>}
      {items && list.length === 0 && <p className="muted pad">Nothing here.</p>}

      <div className={rows ? 'list' : 'grid tiles'}>
        {list.map((it, i) => {
          const common = {
            item: it, selecting: sel !== null, selected: !!sel?.has(it.id),
            onTap: () => (sel ? toggle(it.id) : p.openViewer(i)),
            onLong: () => { if (!p.readOnly) { if (sel) toggle(it.id); else itemMenu(it, p.albumId, { done: afterEdit, select: () => startSelecting(it.id) }); } },
          };
          return rows ? <ItemRow key={it.id} {...common} date={itemDate(it, sort)} /> : <Tile key={it.id} {...common} />;
        })}
      </div>

      {sel && (
        <div className="selbar">
          <button disabled={!ids.length} onClick={() => moveFlow(ids, p.albumId, afterEdit)}>Move</button>
          {isUnsorted && <button disabled={!ids.length} onClick={() => itemTagsFlow(selected, afterEdit)}>Tags</button>}
          {!isUnsorted && <button disabled={ids.length !== 1} onClick={() => coverFlow(p.albumId, ids[0], afterEdit)}>Set cover</button>}
          <button className="danger-text" disabled={!ids.length} onClick={() => deleteItemsFlow(ids, afterEdit)}>Delete</button>
        </div>
      )}

      {p.viewerIndex !== null && list.length > 0 && (
        <Viewer items={list} start={Math.min(p.viewerIndex, list.length - 1)} albumId={p.albumId} readOnly={p.readOnly}
          onClose={p.closeViewer} onMediaError={p.onMediaError} onChanged={load} onSelect={startSelecting} />
      )}
    </div>
  );
}
