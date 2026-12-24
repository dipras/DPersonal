import { useEffect, useRef, useState } from 'react';
import { thumbUrl, type Item } from './api';
import { IconCheck, IconPlay } from './icons';
import { useLongPress } from './modal';
import Thumb from './Thumb';

/** Frames in a video's filmstrip (the server cuts it into this many equal parts). */
const FRAMES = 6;
/** A touch held this long starts the preview; the action menu comes later, for videos with a preview. */
const PREVIEW_AFTER = 250;
const MENU_AFTER = 800;
const FRAME_MS = 400;

const duration = (s: number) => {
  const t = Math.round(s), h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), sec = t % 60;
  return h ? `${h}:${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}` : `${m}:${String(sec).padStart(2, '0')}`;
};

export default function Tile({ item, selecting, selected, onTap, onLong }: {
  item: Item; selecting: boolean; selected: boolean; onTap: () => void; onLong: () => void;
}) {
  const strip = item.kind === 'video' && !selecting ? item.strip : null;
  const lp = useLongPress(onLong, strip ? MENU_AFTER : undefined);
  const [frame, setFrame] = useState<number | null>(null);
  const timer = useRef<number>();
  const ticker = useRef<number>();
  const stop = () => { window.clearTimeout(timer.current); window.clearInterval(ticker.current); setFrame(null); };
  useEffect(() => stop, []);
  useEffect(() => { if (selecting) stop(); }, [selecting]);

  const preload = () => { if (strip) new Image().src = thumbUrl(strip); };
  const scrub = (e: React.PointerEvent) => {
    const r = e.currentTarget.getBoundingClientRect();
    setFrame(Math.max(0, Math.min(FRAMES - 1, Math.floor(((e.clientX - r.left) / r.width) * FRAMES))));
  };

  const handlers = strip ? {
    ...lp,
    // Mouse: the pointer scrubs through the frames. Touch: hold, and they play.
    onPointerEnter: (e: React.PointerEvent) => { if (e.pointerType === 'mouse') { preload(); scrub(e); } },
    onPointerMove: (e: React.PointerEvent) => { lp.onPointerMove(e); if (e.pointerType === 'mouse') scrub(e); },
    onPointerDown: (e: React.PointerEvent) => {
      lp.onPointerDown(e);
      if (e.pointerType === 'mouse') return;
      preload();
      timer.current = window.setTimeout(() => {
        setFrame(0);
        ticker.current = window.setInterval(() => setFrame((f) => ((f ?? 0) + 1) % FRAMES), FRAME_MS);
      }, PREVIEW_AFTER);
    },
    onPointerUp: (e: React.PointerEvent) => { lp.onPointerUp(); if (e.pointerType !== 'mouse') stop(); },
    onPointerCancel: (e: React.PointerEvent) => { lp.onPointerCancel(); if (e.pointerType !== 'mouse') stop(); },
    onPointerLeave: () => { lp.onPointerLeave(); stop(); },
  } : lp;

  return (
    <button data-id={item.id} className={'tile' + (selected ? ' selected' : '')} onClick={onTap} aria-pressed={selecting ? selected : undefined} {...handlers}>
      <Thumb id={item.thumb} />
      {strip && frame !== null && (
        <span className="strip" style={{ backgroundImage: `url(${thumbUrl(strip)})`, backgroundPosition: `${(frame * 100) / (FRAMES - 1)}% 0` }} />
      )}
      {item.kind === 'video' && <span className="badge play"><IconPlay /></span>}
      {item.kind === 'video' && item.media && <span className="badge res">{item.media.label}</span>}
      {item.kind === 'video' && item.media && item.media.dur > 0 && <span className="badge dur">{duration(item.media.dur)}</span>}
      {!item.playable && <span className="badge np">not on phone</span>}
      {selecting && <span className={'check' + (selected ? ' on' : '')}>{selected && <IconCheck />}</span>}
    </button>
  );
}
