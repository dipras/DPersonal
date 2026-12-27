import { useState } from 'react';
import { api, isAuthError, isPrivateLocked, type Album, type Item, type Library } from './api';
import { albumMeta, itemRows } from './filters';
import { Confirm, PromptDialog, Sheet, closeModal, openModal, toast, type Ctl } from './modal';
import * as offline from './offline';
import { AlbumOfflineRows, ItemOfflineRows } from './OfflineUI';

export const fail = (e: unknown) => { if (!isAuthError(e) && !isPrivateLocked(e)) toast((e as Error).message || 'Something went wrong'); };

export type Target = { album: string | null } | { newName: string };

export async function withLibrary(cb: (lib: Library) => void) {
  try { cb(await api.library()); } catch (e) { fail(e); }
}

async function resolveTarget(t: Target): Promise<string | null> {
  return 'newName' in t ? (await api.createAlbum(t.newName)).id : t.album;
}

const normTag = (t: string) => t.trim().replace(/^#+/, '').toLowerCase().replace(/\s+/g, ' ').trim();

/* ---------- album picker ---------- */
function AlbumPicker({ ctl, title, albums, showUnsorted, hint, onPick }: {
  ctl: Ctl; title: string; albums: Album[]; showUnsorted: boolean; hint?: string;
  onPick: (t: Target) => void | Promise<void>;
}) {
  const [q, setQ] = useState('');
  const [busy, setBusy] = useState(false);
  const list = albums.filter((a) => a.name.toLowerCase().includes(q.trim().toLowerCase()));
  const pick = async (t: Target) => { if (busy) return; setBusy(true); try { await onPick(t); } finally { setBusy(false); } };
  const newAlbum = () => ctl.swap((c) => (
    <PromptDialog title="New album" label="Create" onClose={c.close} onSubmit={(name) => onPick({ newName: name })} />
  ));
  return (
    <Sheet title={title} onClose={ctl.close}>
      {hint && <p className="muted sheet-hint">{hint}</p>}
      <div className="sheet-scroll">
        {showUnsorted && <button className="row" onClick={() => pick({ album: null })}>Unsorted</button>}
        <button className="row accent" onClick={newAlbum}>New album…</button>
        {albums.length > 6 && <input className="field sheet-search" type="search" placeholder="Search albums" value={q} onChange={(e) => setQ(e.target.value)} />}
        {list.map((a) => (
          <button key={a.id} className="row" onClick={() => pick({ album: a.id })}>
            <span className="row-main">{a.name}</span>
            <span className="row-sub">{albumMeta(a.count, a.photos, a.videos)}</span>
          </button>
        ))}
        {list.length === 0 && albums.length > 0 && <p className="muted pad">No albums match.</p>}
      </div>
    </Sheet>
  );
}

export function pickAlbum(o: {
  title: string; albums: Album[]; showUnsorted: boolean; hint?: string; onPick: (t: Target) => void | Promise<void>;
}) {
  openModal((ctl) => <AlbumPicker ctl={ctl} {...o} />);
}

/* ---------- tag editor ---------- */
function TagEditor({ ctl, title, initial, suggestions, onSave }: {
  ctl: Ctl; title: string; initial: string[]; suggestions: string[]; onSave: (tags: string[]) => void | Promise<void>;
}) {
  const [tags, setTags] = useState(initial);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const add = (raw: string) => {
    const t = normTag(raw);
    if (t && !tags.includes(t)) setTags([...tags, t]);
    setText('');
  };
  const q = normTag(text);
  const sugg = suggestions.filter((s) => !tags.includes(s) && (!q || s.includes(q))).slice(0, 12);
  return (
    <Sheet title={title} onClose={ctl.close}>
      <div className="sheet-scroll">
        <div className="chips edit">
          {tags.length === 0 && <span className="muted">No tags</span>}
          {tags.map((t) => (
            <span key={t} className="chip big">#{t}
              <button aria-label={'Remove ' + t} onClick={() => setTags(tags.filter((x) => x !== t))}>×</button>
            </span>
          ))}
        </div>
        <form className="tag-form" onSubmit={(e) => { e.preventDefault(); add(text); }}>
          <input className="field" placeholder="Add a tag" value={text} onChange={(e) => setText(e.target.value)} autoCapitalize="none" enterKeyHint="done" />
          <button className="btn" disabled={!q}>Add</button>
        </form>
        {sugg.length > 0 && (
          <div className="chips edit">
            {sugg.map((s) => <button key={s} className="chip big btn-chip" onClick={() => add(s)}>+ #{s}</button>)}
          </div>
        )}
      </div>
      <div className="dlg-btns">
        <button className="btn" onClick={ctl.close} disabled={busy}>Cancel</button>
        <button className="btn primary" disabled={busy}
          onClick={async () => { setBusy(true); try { await onSave(q && !tags.includes(q) ? [...tags, q] : tags); } finally { setBusy(false); } }}>Save</button>
      </div>
    </Sheet>
  );
}

export function editTags(title: string, initial: string[], suggestions: string[], onSave: (tags: string[]) => void | Promise<void>) {
  openModal((ctl) => <TagEditor ctl={ctl} title={title} initial={initial} suggestions={suggestions} onSave={onSave} />);
}

/* ---------- flows ---------- */
type Done = () => void;

export function moveFlow(ids: string[], from: string, onDone: Done) {
  void withLibrary((lib) => pickAlbum({
    title: `Move ${ids.length} item${ids.length === 1 ? '' : 's'} to…`,
    albums: lib.albums.filter((a) => a.id !== from),
    showUnsorted: from !== 'unsorted',
    onPick: async (t) => {
      try { await api.moveItems(ids, await resolveTarget(t)); onDone(); } catch (e) { fail(e); }
    },
  }));
}

export function itemTagsFlow(items: Item[], onDone: Done) {
  void withLibrary((lib) => {
    const initial = items[0].tags.filter((t) => items.every((i) => i.tags.includes(t)));
    editTags(items.length === 1 ? 'Edit tags' : `Edit tags (${items.length} items)`, initial, lib.tags, async (tags) => {
      const add = tags.filter((t) => !initial.includes(t)), remove = initial.filter((t) => !tags.includes(t));
      if (!add.length && !remove.length) { closeModal(); return; }
      try { await api.tagItems(items.map((i) => i.id), add, remove); onDone(); } catch (e) { fail(e); }
    });
  });
}

export function deleteItemsFlow(ids: string[], onDone: Done) {
  openModal((ctl) => (
    <Confirm title="Delete" danger label="Delete" onClose={ctl.close}
      text={`Delete ${ids.length} item${ids.length === 1 ? '' : 's'} permanently?`}
      onYes={async () => { try { await api.deleteItems(ids); onDone(); } catch (e) { fail(e); } }} />
  ));
}

export function coverFlow(albumId: string, itemId: string, onDone: Done) {
  api.patchAlbum(albumId, { cover: itemId }).then(() => { toast('Cover updated'); onDone(); }).catch(fail);
}

/** What is known about a photo or video: a label and its value per row. */
function ItemDetails({ item, onClose }: { item: Item; onClose: () => void }) {
  return (
    <Sheet title="Details" onClose={onClose}>
      <div className="sheet-scroll detail-rows">
        {itemRows(item).map(([k, v]) => (
          <div className="detail-row" key={k}><span className="detail-k">{k}</span><span className="detail-v">{v}</span></div>
        ))}
      </div>
    </Sheet>
  );
}

/**
 * The menu of a photo or video (the dots in the viewer, or a long press). Library items can be saved for offline,
 * and so can their whole album; the owner also gets Move, Set cover (or Tags), Select and Delete. Everyone gets
 * Details. `readOnly`: without the owner's rows.
 */
export function itemMenu(item: Item, albumId: string, o: { done: Done; select?: Done; readOnly?: boolean }) {
  openModal((ctl) => (
    <Sheet title={item.name} onClose={ctl.close}>
      <div className="sheet-scroll">
        <ItemOfflineRows item={item} albumId={albumId} ctl={ctl} />
        <AlbumOfflineRows albumId={albumId} name={albumNameOf(albumId)} ctl={ctl} />
        {!o.readOnly && <button className="row" onClick={() => moveFlow([item.id], albumId, o.done)}>Move</button>}
        {!o.readOnly && (albumId === 'unsorted'
          ? <button className="row" onClick={() => itemTagsFlow([item], o.done)}>Tags</button>
          : <button className="row" onClick={() => coverFlow(albumId, item.id, o.done)}>Set cover</button>)}
        {!o.readOnly && o.select && <button className="row" onClick={o.select}>Select</button>}
        <button className="row" onClick={() => ctl.swap((c) => <ItemDetails item={item} onClose={c.close} />)}>Details</button>
        {!o.readOnly && <button className="row danger-text" onClick={() => deleteItemsFlow([item.id], o.done)}>Delete</button>}
      </div>
    </Sheet>
  ));
}

const albumNameOf = (id: string) => (id === 'unsorted' ? 'Unsorted' : offline.albumName(id));

export function albumTagsFlow(album: { id: string; tags: string[] }, allTags: string[], onChanged: Done) {
  editTags('Album tags', album.tags, allTags, async (tags) => {
    try { await api.patchAlbum(album.id, { tags }); closeModal(); onChanged(); } catch (e) { fail(e); }
  });
}

/** Action sheet for an album: Save for offline, and for the owner Rename, Edit tags, Delete (`readOnly`: only the first). */
export function albumMenu(album: { id: string; name: string; tags: string[] }, allTags: string[], o: { changed: Done; deleted: Done; readOnly?: boolean }) {
  openModal((ctl) => (
    <Sheet title={album.name} onClose={ctl.close}>
      <div className="sheet-scroll">
        <AlbumOfflineRows albumId={album.id} name={album.name} ctl={ctl} />
        {!o.readOnly && (
          <>
            <button className="row" onClick={() => ctl.swap((c) => (
              <PromptDialog title="Rename album" initial={album.name} label="Rename" onClose={c.close}
                onSubmit={async (name) => {
                  if (name === album.name) { c.close(); return; }
                  try { await api.patchAlbum(album.id, { name }); closeModal(); o.changed(); } catch (e) { fail(e); }
                }} />
            ))}>Rename</button>
            <button className="row" onClick={() => ctl.swap((c) => (
              <TagEditor ctl={c} title="Album tags" initial={album.tags} suggestions={allTags}
                onSave={async (tags) => {
                  try { await api.patchAlbum(album.id, { tags }); closeModal(); o.changed(); } catch (e) { fail(e); }
                }} />
            ))}>Edit tags</button>
            <button className="row danger-text" onClick={() => ctl.swap((c) => (
              <Confirm title="Delete album" danger label="Delete" onClose={c.close}
                text={`Delete "${album.name}"? Its media moves to Unsorted.`}
                onYes={async () => { try { await api.deleteAlbum(album.id); o.deleted(); } catch (e) { fail(e); } }} />
            ))}>Delete album</button>
          </>
        )}
      </div>
    </Sheet>
  ));
}
