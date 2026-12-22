import { useCallback, useEffect, useRef, useState } from 'react';
import { mediaUrl, type Item } from './api';
import { formatSize } from './filters';
import { IconBack, IconChevron, IconMore } from './icons';
import { coverFlow, deleteItemsFlow, itemTagsFlow, moveFlow } from './edit';
import { Sheet, closeModal, openModal } from './modal';

interface Props {
  items: Item[]; start: number; albumId: string; readOnly: boolean; // album id or 'unsorted'
  onClose: () => void; onMediaError: () => void; onChanged: () => void;
}

export default function Viewer({ items, start, albumId, readOnly, onClose, onMediaError, onChanged }: Props) {
  const [index, setIndex] = useState(start);
  const [bar, setBar] = useState(true);
  const item = items[Math.min(index, items.length - 1)];

  const go = useCallback((d: number) => {
    setIndex((i) => Math.min(items.length - 1, Math.max(0, Math.min(i, items.length - 1) + d)));
  }, [items.length]);

  useEffect(() => {
    document.body.classList.add('no-scroll');
    return () => document.body.classList.remove('no-scroll');
  }, []);

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (e.key === 'ArrowRight') go(1);
      else if (e.key === 'ArrowLeft') go(-1);
      else if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', k);
    return () => window.removeEventListener('keydown', k);
  }, [go, onClose]);

  const done = () => { closeModal(); onChanged(); };
  const menu = () => openModal((ctl) => (
    <Sheet title={item.name} onClose={ctl.close}>
      <div className="sheet-scroll">
        <button className="row" onClick={() => moveFlow([item.id], albumId, done)}>Move to…</button>
        {albumId === 'unsorted' && <button className="row" onClick={() => itemTagsFlow([item], done)}>Tags</button>}
        {albumId !== 'unsorted' && <button className="row" onClick={() => coverFlow(albumId, item.id, done)}>Set as album cover</button>}
        <button className="row danger-text" onClick={() => deleteItemsFlow([item.id], done)}>Delete</button>
      </div>
    </Sheet>
  ));

  // preload neighbours (images only)
  useEffect(() => {
    for (const d of [1, -1]) {
      const n = items[index + d];
      if (n && n.kind === 'image' && n.playable) new Image().src = mediaUrl(n.id);
    }
  }, [index, items]);

  return (
    <div className="viewer">
      <div className="stage-wrap" key={item.id}>
        {!item.playable ? (
          <div className="np-box" onClick={() => setBar((b) => !b)}>
            <div className="np-name">{item.name}</div>
            <div className="muted">{formatSize(item.size)}</div>
            <div className="error">Can't open on phone</div>
          </div>
        ) : item.kind === 'video' ? (
          <VideoStage item={item} onError={onMediaError} />
        ) : (
          <ImageStage item={item} onTap={() => setBar((b) => !b)} onSwipe={go} onError={onMediaError} />
        )}
      </div>

      <div className={'vbar' + (bar ? '' : ' hidden')}>
        <button className="icon-btn" onClick={onClose} aria-label="Back"><IconBack /></button>
        <div className="title">
          <div className="title-name">{item.name}</div>
          <div className="title-sub">{Math.min(index, items.length - 1) + 1} / {items.length}</div>
        </div>
        {!readOnly && <button className="icon-btn" onClick={() => menu()} aria-label="More"><IconMore /></button>}
      </div>
      {bar && index > 0 && <button className="navbtn l" onClick={() => go(-1)} aria-label="Previous"><IconChevron dir="l" /></button>}
      {bar && index < items.length - 1 && <button className="navbtn r" onClick={() => go(1)} aria-label="Next"><IconChevron dir="r" /></button>}
    </div>
  );
}

function VideoStage({ item, onError }: { item: Item; onError: () => void }) {
  const [failed, setFailed] = useState(false);
  if (failed) return <div className="np-box"><div className="np-name">{item.name}</div><div className="error">Failed to load.</div></div>;
  return (
    <video className="video" controls playsInline autoPlay src={mediaUrl(item.id)}
      onError={() => { setFailed(true); onError(); }} />
  );
}

interface G {
  start: { x: number; y: number; t: number; sx: number; sy: number } | null;
  moved: boolean;
  multi: boolean;
  pinch: { d: number; s: number; cx: number; cy: number } | null; // cx,cy: content point under midpoint
  lastTap: number;
  timer: number | undefined;
}

function ImageStage({ item, onTap, onSwipe, onError }: { item: Item; onTap: () => void; onSwipe: (d: number) => void; onError: () => void }) {
  const stage = useRef<HTMLDivElement>(null);
  const img = useRef<HTMLImageElement>(null);
  const st = useRef({ s: 1, x: 0, y: 0 });
  const ptrs = useRef(new Map<number, { x: number; y: number }>());
  const g = useRef<G>({ start: null, moved: false, multi: false, pinch: null, lastTap: 0, timer: undefined });
  const [failed, setFailed] = useState(false);

  useEffect(() => () => window.clearTimeout(g.current.timer), []);

  const apply = (anim = false) => {
    const el = img.current;
    if (!el) return;
    el.style.transition = anim ? 'transform .2s ease-out' : 'none';
    el.style.transform = `translate(${st.current.x}px, ${st.current.y}px) scale(${st.current.s})`;
  };
  const clamp = () => {
    const el = img.current, sg = stage.current;
    if (!el || !sg) return;
    const s = st.current.s;
    const mx = Math.max(0, (el.offsetWidth * s - sg.clientWidth) / 2);
    const my = Math.max(0, (el.offsetHeight * s - sg.clientHeight) / 2);
    st.current.x = Math.min(mx, Math.max(-mx, st.current.x));
    st.current.y = Math.min(my, Math.max(-my, st.current.y));
  };
  // coordinates relative to stage centre
  const rel = (px: number, py: number) => {
    const r = stage.current!.getBoundingClientRect();
    return { x: px - r.left - r.width / 2, y: py - r.top - r.height / 2 };
  };
  const pts = () => [...ptrs.current.values()];

  const down = (e: React.PointerEvent) => {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    ptrs.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const gg = g.current;
    if (ptrs.current.size === 1) {
      gg.start = { x: e.clientX, y: e.clientY, t: Date.now(), sx: st.current.x, sy: st.current.y };
      gg.moved = false; gg.multi = false;
    } else if (ptrs.current.size === 2) {
      const [a, b] = pts();
      const m = rel((a.x + b.x) / 2, (a.y + b.y) / 2);
      gg.multi = true; gg.moved = true;
      gg.pinch = { d: Math.hypot(a.x - b.x, a.y - b.y) || 1, s: st.current.s, cx: (m.x - st.current.x) / st.current.s, cy: (m.y - st.current.y) / st.current.s };
    }
  };

  const move = (e: React.PointerEvent) => {
    if (!ptrs.current.has(e.pointerId)) return;
    ptrs.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const gg = g.current;
    if (ptrs.current.size >= 2 && gg.pinch) {
      const [a, b] = pts();
      const d = Math.hypot(a.x - b.x, a.y - b.y) || 1;
      const s = Math.min(6, Math.max(0.8, gg.pinch.s * d / gg.pinch.d));
      const m = rel((a.x + b.x) / 2, (a.y + b.y) / 2);
      st.current = { s, x: m.x - gg.pinch.cx * s, y: m.y - gg.pinch.cy * s };
      clamp(); apply();
      return;
    }
    if (!gg.start || gg.multi) return;
    const dx = e.clientX - gg.start.x, dy = e.clientY - gg.start.y;
    if (Math.abs(dx) + Math.abs(dy) > 10) gg.moved = true;
    if (!gg.moved) return;
    if (st.current.s > 1.02) {
      st.current.x = gg.start.sx + dx; st.current.y = gg.start.sy + dy;
      clamp(); apply();
    } else {
      st.current.x = dx; st.current.y = 0;
      apply();
    }
  };

  const up = (e: React.PointerEvent) => {
    if (!ptrs.current.delete(e.pointerId)) return;
    const gg = g.current;
    if (ptrs.current.size === 1) {
      // pinch ended, continue panning with the remaining finger
      const [r] = pts();
      gg.pinch = null;
      gg.start = { x: r.x, y: r.y, t: Date.now(), sx: st.current.x, sy: st.current.y };
      return;
    }
    if (ptrs.current.size > 0) return;
    const start = gg.start;
    gg.start = null; gg.pinch = null;
    if (gg.multi) {
      gg.multi = false;
      if (st.current.s < 1.05) { st.current = { s: 1, x: 0, y: 0 }; apply(true); }
      return;
    }
    if (!start) return;
    const dx = e.clientX - start.x, dy = e.clientY - start.y;
    const zoomed = st.current.s > 1.02;
    if (!gg.moved) {
      if (Date.now() - start.t > 400) return;
      const now = Date.now();
      if (now - gg.lastTap < 300) {
        window.clearTimeout(gg.timer); gg.lastTap = 0;
        if (zoomed) st.current = { s: 1, x: 0, y: 0 };
        else {
          const m = rel(e.clientX, e.clientY), s = 2.5;
          st.current = { s, x: m.x * (1 - s), y: m.y * (1 - s) };
          clamp();
        }
        apply(true);
      } else {
        gg.lastTap = now;
        gg.timer = window.setTimeout(onTap, 260);
      }
      return;
    }
    if (!zoomed) {
      if (Math.abs(dx) > 60 && Math.abs(dx) > Math.abs(dy) * 1.5) onSwipe(dx < 0 ? 1 : -1);
      st.current = { s: 1, x: 0, y: 0 };
      apply(true);
    }
  };

  const cancel = (e: React.PointerEvent) => {
    ptrs.current.delete(e.pointerId);
    if (ptrs.current.size === 0) { g.current.start = null; g.current.multi = false; g.current.pinch = null; st.current = { s: 1, x: 0, y: 0 }; apply(true); }
  };

  if (failed) return <div className="np-box"><div className="np-name">{item.name}</div><div className="error">Failed to load.</div></div>;
  return (
    <div ref={stage} className="stage" onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={cancel}>
      <img ref={img} src={mediaUrl(item.id)} alt={item.name} draggable={false} onError={() => { setFailed(true); onError(); }} />
    </div>
  );
}
