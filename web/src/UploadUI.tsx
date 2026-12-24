import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { api, getSpace, type Space } from './api';
import { IconPlus } from './icons';
import { closeModal, openModal, PromptDialog, toast } from './modal';
import { beginPick, endPick } from './picker';
import * as up from './uploadQueue';

const ACCEPT = 'image/*,video/*,.zip,.rar,.heic,.heif,.mkv,.avi,.wmv,.flv,.3gp,.ts,.m2ts,.mts,.mpg,.mpeg,.ogv';

/** "+" in the tab bar: upload media (into `album`, or Unsorted when null) or create an album. Shown only with the master password entered. */
export function UploadButton({ album, onAlbumCreated }: { album: string | null; onAlbumCreated: (id: string, name: string) => void }) {
  const input = useRef<HTMLInputElement>(null);
  const [menu, setMenu] = useState(false);
  // Where the files were meant to go when the picker was opened. The picker covers the page, which may have
  // moved on (another space, back to home) by the time files are chosen.
  const target = useRef<{ space: Space; album: string | null } | null>(null);

  useEffect(() => {
    if (!menu) return;
    const close = (e: Event) => { if (!(e.target as Element).closest?.('.fab-wrap')) setMenu(false); };
    document.addEventListener('pointerdown', close);
    return () => document.removeEventListener('pointerdown', close);
  }, [menu]);

  // Dismissing the picker fires no "change"; browsers that know about it say "cancel".
  useEffect(() => {
    const el = input.current;
    const cancelled = () => { target.current = null; endPick(); };
    el?.addEventListener('cancel', cancelled);
    return () => el?.removeEventListener('cancel', cancelled);
  }, []);

  const openPicker = () => {
    target.current = { space: getSpace(), album };
    beginPick();
    input.current?.click();
  };

  const onChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = Array.from(e.target.files ?? []);
    e.target.value = '';
    const t = target.current;
    target.current = null;
    endPick();
    if (files.length) up.enqueue(files, t ? t.album : album, t ? t.space : getSpace());
  };

  const newAlbum = () => {
    setMenu(false);
    openModal((c) => (
      <PromptDialog
        title="New album"
        label="Create"
        onClose={c.close}
        onSubmit={async (name) => {
          try {
            const { id } = await api.createAlbum(name);
            // Open the new album once the dialog's history entry is gone.
            window.addEventListener('popstate', () => setTimeout(() => onAlbumCreated(id, name), 0), { once: true });
            closeModal();
          } catch (err) {
            toast((err as Error).message || 'Could not create the album');
          }
        }}
      />
    ));
  };

  return (
    <div className="fab-wrap">
      <input ref={input} type="file" multiple accept={ACCEPT} hidden onChange={onChange} />
      {menu && (
        <div className="fab-menu" role="menu">
          <button role="menuitem" onClick={() => { setMenu(false); openPicker(); }}>
            Upload media
            <small>{album ? 'Into this album' : 'Into Unsorted'} · ZIP/RAR/7z become albums</small>
          </button>
          <button role="menuitem" onClick={newAlbum}>New album</button>
        </div>
      )}
      <button className={'tab-add' + (menu ? ' open' : '')} onClick={() => setMenu(!menu)} aria-label="Add" aria-expanded={menu}><span><IconPlus /></span></button>
    </div>
  );
}
const stateText = (i: up.UItem): string => {
  switch (i.state) {
    case 'queued': return 'Waiting';
    case 'uploading': return `Uploading ${Math.round((i.sent / Math.max(1, i.file.size)) * 100)}%`;
    case 'importing': return `Encrypting… ${Math.round(i.progress * 100)}%`;
    case 'canceled': return 'Canceled';
    case 'error': return i.message || 'Failed';
    case 'done': {
      const p: string[] = [];
      if (i.imported) p.push(`✓ ${i.imported} imported`);
      if (i.duplicates) p.push(i.duplicates === 1 && !i.imported ? 'duplicate' : `${i.duplicates} duplicate`);
      if (i.failed) p.push(i.imported || i.duplicates ? `${i.failed} failed` : i.message || 'Failed');
      return p.join(' · ') || 'Done';
    }
  }
};

export function UploadPanel() {
  const s = useSyncExternalStore(up.subscribe, up.getSnap);
  const [open, setOpen] = useState(false);
  if (s.items.length === 0) return null;

  const total = s.items.filter((i) => i.state !== 'canceled').length;
  const finished = s.items.filter((i) => i.state === 'done' || i.state === 'error').length;
  const cur = s.items.find((i) => i.state === 'uploading' || i.state === 'importing');
  const hasFailed = s.items.some((i) => i.state === 'error');
  const idle = !s.running && !s.paused;

  let pct = 0;
  if (cur) pct = cur.state === 'uploading' ? cur.sent / Math.max(1, cur.file.size) : cur.progress;
  const overall = total ? Math.min(100, Math.round(((finished + pct) / total) * 100)) : 0;
  const title = idle ? (s.summary ?? 'Done') : s.paused ? 'Paused: log in to continue'
    : `Uploading ${Math.min(total, finished + 1)}/${total} · ${overall}%`;

  return (
    <div className={'upanel' + (open ? ' open' : '')}>
      <div className="uhead">
        <button className="uhead-main" onClick={() => setOpen(!open)} aria-expanded={open}>{title}</button>
        {idle && hasFailed && <button className="link" onClick={up.retryFailed}>Retry</button>}
        {idle ? (
          <button className="icon-btn" onClick={up.dismiss} aria-label="Dismiss">×</button>
        ) : (
          <button className="link danger-text" onClick={up.cancelAll}>Cancel</button>
        )}
      </div>
      {!idle && <div className="pbar"><div style={{ width: overall + '%' }} className={cur?.state === 'importing' ? 'imp' : ''} /></div>}
      {open && (
        <ul className="ulist">
          {s.items.map((i) => (
            <li key={i.key} className={i.state}>
              <div className="uname">
                <span>{i.file.name}</span>
                <span className={'ustate' + (i.state === 'error' ? ' error' : '')}>{stateText(i)}</span>
              </div>
              {(i.state === 'queued' || i.state === 'uploading' || i.state === 'importing') && (
                <button className="link" onClick={() => up.cancel(i.key)} aria-label="Cancel file">✕</button>
              )}
              {i.state === 'error' && <button className="link" onClick={() => up.retry(i.key)}>Retry</button>}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
