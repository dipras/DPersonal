import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { mediaUrl, skipSecs, thumbUrl, type Item } from './api';
import { formatSize, mediaInfo } from './filters';
import { IconBack, IconChevron, IconFullscreen, IconMore, IconPlay } from './icons';
import { itemMenu } from './edit';
import { ContextMenu } from './ContextMenu';
import { closeModal } from './modal';
import { useLocalThumb, useLocalUrl } from './offline';
import { LoadFailed, VideoControls, VideoSlide, controlsHeld, nudgeVolume, seekBy, togglePlay, useSubs, type SubState } from './Video';

interface Props {
  items: Item[]; start: number; albumId: string; readOnly: boolean; // album id or 'unsorted'
  onClose: () => void; onMediaError: () => void; onChanged: () => void; onSelect?: (id: string) => void;
}
interface Pt { x: number; y: number }
type Mode = 'none' | 'swipe' | 'dismiss' | 'pan' | 'pinch';

const GAP = 16, SLIDE_MS = 240, DOUBLE_MS = 280, LONG_MS = 450;
/** The share of the width, from either edge, that counts as the left or right side. */
const SIDE_AREA = 0.38;
/** Mouse on a video: the time for a double click, and how long the controls stay after the mouse stops. */
const DBL_CLICK_MS = 400, IDLE_MS = 2500;
const withMouse = () => matchMedia('(pointer: fine)').matches;
const doc = document as Document & { webkitFullscreenElement?: Element };
const orientation = () => screen.orientation as (ScreenOrientation & { lock?: (o: string) => Promise<void> }) | undefined;
const exitFullscreen = () => { if (document.fullscreenElement) document.exitFullscreen().catch(() => {}); };

/** Full-screen photos and videos: swipe between them, pull down to close, tap for the controls. */
export default function Viewer({ items, start, albumId, readOnly, onClose, onMediaError, onChanged, onSelect }: Props) {
  const [rawIndex, setIndex] = useState(start);
  const [bar, setBar] = useState(true);
  const [video, setVideo] = useState<HTMLVideoElement | null>(null);
  const [skip, setSkip] = useState<{ side: 'l' | 'r'; secs: number; n: number } | null>(null);
  const [full, setFull] = useState(() => !!document.fullscreenElement);
  const [osd, setOsd] = useState<{ text: string; n: number } | null>(null);
  const [moved, setMoved] = useState(0);
  const [menu, setMenu] = useState<Pt | null>(null);
  // With a mouse, a video reached by browsing is shown, not played: its frame with a play button.
  const [poster, setPoster] = useState(false);
  const started = useRef(0);
  const mouse = useRef({ used: false, x: -1, y: -1, at: 0, area: '', clicked: 0 });
  const index = Math.min(rawIndex, items.length - 1);
  const item = items[index];
  const isVideo = item.kind === 'video' && item.playable;
  const onPoster = isVideo && poster;
  const subs = useSubs(isVideo ? item : null);

  const root = useRef<HTMLDivElement>(null);
  const track = useRef<HTMLDivElement>(null);
  const zoomEl = useRef<HTMLDivElement>(null);
  const z = useRef({ s: 1, x: 0, y: 0 });
  const ptrs = useRef(new Map<number, Pt>());
  const g = useRef({
    mode: 'none' as Mode, from: { x: 0, y: 0, t: 0, zx: 0, zy: 0 }, moved: false, multi: false,
    pinch: { d: 1, s: 1, cx: 0, cy: 0 }, lastTap: 0, lastSide: '' as string, chain: 0, busy: false,
  });
  const timers = useRef<{ tap?: number; long?: number; slide?: number; skip?: number; osd?: number }>({});
  useEffect(() => () => Object.values(timers.current).forEach((t) => window.clearTimeout(t)), []);

  const setTrack = (x: number, y: number, anim: boolean) => {
    const t = track.current, r = root.current;
    if (!t || !r) return;
    t.style.transition = anim ? `transform ${SLIDE_MS}ms cubic-bezier(.2,.7,.3,1)` : 'none';
    t.style.transform = `translate3d(${x}px, ${y}px, 0)`;
    r.style.setProperty('--dim', String(1 - Math.min(0.7, Math.abs(y) / 500)));
  };
  const applyZoom = (anim = false) => {
    const el = zoomEl.current;
    if (!el) return;
    el.style.transition = anim ? 'transform .2s ease-out' : 'none';
    el.style.transform = `translate(${z.current.x}px, ${z.current.y}px) scale(${z.current.s})`;
  };

  // A new item is in the middle: the strip starts from zero again, before anything is painted.
  useLayoutEffect(() => {
    setMenu(null);
    z.current = { s: 1, x: 0, y: 0 };
    g.current.busy = false; g.current.mode = 'none';
    setTrack(0, 0, false); applyZoom();
    if (item.kind === 'video' || !item.playable) setBar(true);
    // Keep the grid behind at this item, for when the viewer closes.
    document.querySelectorAll<HTMLElement>(`[data-id="${item.id}"]`).forEach((e) => { if (e.offsetParent) e.scrollIntoView({ block: 'nearest' }); });
  }, [item.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const go = useCallback((d: number) => {
    const gg = g.current;
    if (gg.busy) return;
    if (!items[index + d]) { setTrack(0, 0, true); return; }
    gg.busy = true;
    setTrack(-d * (window.innerWidth + GAP), 0, true);
    // From the player to the next video in the player; from a photo or a poster to a poster.
    const playing = isVideo && !poster;
    timers.current.slide = window.setTimeout(() => { setPoster(!playing && withMouse()); setIndex(index + d); }, SLIDE_MS);
  }, [items, index, isVideo, poster]);

  const play = () => {
    if (!video) return;
    started.current = Date.now();
    setPoster(false);
    video.play().catch(() => {});
  };
  /** Esc and the back button: from a playing video to its poster first. */
  const back = () => {
    if (!isVideo || poster || !video || !withMouse()) { onClose(); return; }
    exitFullscreen();
    video.pause();
    setPoster(true); setBar(true);
  };

  useEffect(() => {
    document.body.classList.add('no-scroll');
    return () => { document.body.classList.remove('no-scroll'); exitFullscreen(); };
  }, []);

  // ---- fullscreen: button, or by turning the phone while a video is open
  const enterFullscreen = async (lock: boolean) => {
    // The whole page, so sheets and messages stay visible on top.
    if (document.documentElement.requestFullscreen) {
      await document.documentElement.requestFullscreen();
      if (lock && video && video.videoWidth > video.videoHeight && matchMedia('(pointer: coarse)').matches) await orientation()?.lock?.('landscape');
    } else (video as (HTMLVideoElement & { webkitEnterFullscreen?: () => void }) | null)?.webkitEnterFullscreen?.(); // iPhone
  };
  const toggleFullscreen = () => {
    if (doc.fullscreenElement) exitFullscreen(); else enterFullscreen(true).catch(() => {});
  };
  /** Only the photo on the screen. The phone's own back leaves fullscreen; then the bar returns. */
  const fullPhoto = () => { setBar(false); if (!doc.fullscreenElement) enterFullscreen(false).catch(() => {}); };
  useEffect(() => {
    const f = () => { setFull(!!document.fullscreenElement); if (!document.fullscreenElement) setBar(true); };
    document.addEventListener('fullscreenchange', f);
    return () => document.removeEventListener('fullscreenchange', f);
  }, []);
  useEffect(() => {
    const o = orientation();
    if (!video || !o?.addEventListener || !matchMedia('(pointer: coarse)').matches) return;
    const turned = () => {
      if (o.type.startsWith('landscape')) { if (!doc.fullscreenElement) enterFullscreen(false).catch(() => {}); } else exitFullscreen();
    };
    o.addEventListener('change', turned);
    return () => o.removeEventListener('change', turned);
  }, [video]); // eslint-disable-line react-hooks/exhaustive-deps

  const skipBy = (side: 'l' | 'r') => {
    if (!video) return;
    seekBy(video, side === 'l' ? -skipSecs : skipSecs);
    setSkip((s) => ({ side, secs: s?.side === side ? s.secs + skipSecs : skipSecs, n: (s?.n ?? 0) + 1 }));
    window.clearTimeout(timers.current.skip);
    timers.current.skip = window.setTimeout(() => setSkip(null), 700);
  };

  // ---- mouse on a video, as on the laptop: a double click on the left or right skips 10 s; in the middle a
  // click pauses and a double click is fullscreen. The wheel is the volume. The controls come when the mouse moves.
  const areaAt = (x: number) => { const share = x / window.innerWidth; return share < SIDE_AREA ? 'l' : share > 1 - SIDE_AREA ? 'r' : 'c'; };
  const mouseClick = (x: number) => {
    if (!video) return;
    const m = mouse.current, now = Date.now(), area = areaAt(x);
    if (onPoster) { // clicked through like a photo; the middle starts it
      if (area === 'c') play(); else go(area === 'l' ? -1 : 1);
      return;
    }
    if (area === 'c' && now - started.current < DBL_CLICK_MS) return; // the rest of a double click that started it
    const again = area === m.area && now - m.clicked < DBL_CLICK_MS;
    m.area = area; m.clicked = now;
    if (area === 'c') {
      togglePlay(video); // twice for a double click, which leaves it as it was
      if (again) { m.clicked = 0; toggleFullscreen(); }
    } else if (again) skipBy(area);
  };
  /** Right click with a mouse. (A finger held down has its own menu.) */
  const contextMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    if (matchMedia('(pointer: fine)').matches && item.playable) setMenu({ x: e.clientX, y: e.clientY });
  };
  const hover = (e: React.PointerEvent) => {
    const m = mouse.current;
    if (e.pointerType !== 'mouse' || !isVideo || poster || (e.clientX === m.x && e.clientY === m.y)) return;
    m.used = true; m.x = e.clientX; m.y = e.clientY;
    setBar(true);
    if (Date.now() - m.at > 200) { m.at = Date.now(); setMoved((n) => n + 1); }
  };
  // Resting mouse: the controls go. In a window they stay while paused.
  useEffect(() => {
    if (!bar || !video || !isVideo || poster || !mouse.current.used) return;
    const t = window.setTimeout(() => { if ((full || !video.paused) && !controlsHeld()) setBar(false); }, IDLE_MS);
    return () => window.clearTimeout(t);
  }, [bar, moved, full, video, isVideo, poster]);
  const wheel = (e: React.WheelEvent) => {
    if (!isVideo || poster || !video || e.ctrlKey || !e.deltaY) return;
    // One notch is about 100 px, or 3 lines; a touchpad sends smaller steps.
    const notches = Math.max(-1, Math.min(1, -e.deltaY / (e.deltaMode ? 3 : 100)));
    const level = nudgeVolume(video, notches * 0.05);
    setOsd((o) => ({ text: `Volume ${Math.round(level * 100)}%`, n: (o?.n ?? 0) + 1 }));
    window.clearTimeout(timers.current.osd);
    timers.current.osd = window.setTimeout(() => setOsd(null), 1000);
  };

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (e.ctrlKey || e.metaKey || e.altKey || document.querySelector('.backdrop')) return;
      const inRange = t instanceof HTMLInputElement;
      if (e.key === 'Escape') { if (menu) setMenu(null); else back(); }
      else if (e.key === 'PageDown') go(1);
      else if (e.key === 'PageUp') go(-1);
      else if (onPoster && (e.key === 'k' || e.key === 'Enter' || e.key === ' ') && t.tagName !== 'BUTTON') { e.preventDefault(); play(); }
      else if (e.key === 'ArrowRight' && !inRange) { if (video && !onPoster) skipBy('r'); else go(1); }
      else if (e.key === 'ArrowLeft' && !inRange) { if (video && !onPoster) skipBy('l'); else go(-1); }
      else if (video && (e.key === 'k' || (e.key === ' ' && t.tagName !== 'BUTTON'))) { e.preventDefault(); togglePlay(video); }
      else if (video && e.key === 'm') video.muted = !video.muted;
      else if (video && e.key === 'c' && subs.subs.length) subs.pick(subs.sub === null ? subs.subs[0].id : null);
      else if (e.key === 'f') toggleFullscreen();
    };
    window.addEventListener('keydown', k);
    return () => window.removeEventListener('keydown', k);
  });

  // ---- gestures
  const rel = (p: Pt) => ({ x: p.x - window.innerWidth / 2, y: p.y - window.innerHeight / 2 });
  const clamp = () => {
    const el = zoomEl.current?.querySelector('img:last-of-type') as HTMLImageElement | null;
    const W = window.innerWidth, H = window.innerHeight;
    let w = W, h = H;
    if (el?.naturalWidth) { const f = Math.min(W / el.naturalWidth, H / el.naturalHeight); w = el.naturalWidth * f; h = el.naturalHeight * f; }
    const { s } = z.current, mx = Math.max(0, (w * s - W) / 2), my = Math.max(0, (h * s - H) / 2);
    z.current.x = Math.min(mx, Math.max(-mx, z.current.x));
    z.current.y = Math.min(my, Math.max(-my, z.current.y));
  };
  const begin = (p: Pt) => {
    g.current.from = { x: p.x, y: p.y, t: Date.now(), zx: z.current.x, zy: z.current.y };
  };

  const down = (e: React.PointerEvent) => {
    if (menu) { setMenu(null); return; } // a click beside the menu only closes it
    if (e.pointerType === 'mouse' && isVideo && !poster && video && e.button === 1) { togglePlay(video); return; }
    if (e.button !== 0 || g.current.busy) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    ptrs.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const gg = g.current;
    window.clearTimeout(timers.current.long);
    if (ptrs.current.size === 1) {
      if (!readOnly) timers.current.long = window.setTimeout(longPress, LONG_MS);
      begin({ x: e.clientX, y: e.clientY });
      gg.mode = 'none'; gg.moved = false; gg.multi = false;
    } else if (ptrs.current.size === 2) {
      gg.multi = true; gg.moved = true;
      setTrack(0, 0, gg.mode === 'swipe' || gg.mode === 'dismiss');
      gg.mode = 'none';
      if (item.kind !== 'image' || !item.playable) return;
      const [a, b] = [...ptrs.current.values()];
      const m = rel({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
      gg.mode = 'pinch';
      gg.pinch = { d: Math.hypot(a.x - b.x, a.y - b.y) || 1, s: z.current.s, cx: (m.x - z.current.x) / z.current.s, cy: (m.y - z.current.y) / z.current.s };
    }
  };

  const move = (e: React.PointerEvent) => {
    if (!ptrs.current.has(e.pointerId)) return;
    ptrs.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const gg = g.current;
    if (gg.mode === 'pinch') {
      if (ptrs.current.size < 2) return;
      const [a, b] = [...ptrs.current.values()];
      const s = Math.min(6, Math.max(0.8, (gg.pinch.s * (Math.hypot(a.x - b.x, a.y - b.y) || 1)) / gg.pinch.d));
      const m = rel({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
      z.current = { s, x: m.x - gg.pinch.cx * s, y: m.y - gg.pinch.cy * s };
      clamp(); applyZoom();
      return;
    }
    const dx = e.clientX - gg.from.x, dy = e.clientY - gg.from.y;
    if (gg.mode === 'none') {
      if (gg.multi || Math.hypot(dx, dy) < 10) return;
      gg.moved = true;
      window.clearTimeout(timers.current.long);
      gg.mode = z.current.s > 1.02 ? 'pan' : Math.abs(dx) > Math.abs(dy) ? 'swipe' : 'dismiss';
    }
    if (gg.mode === 'pan') {
      z.current.x = gg.from.zx + dx; z.current.y = gg.from.zy + dy;
      clamp(); applyZoom();
    } else if (gg.mode === 'swipe') {
      setTrack(items[index + (dx < 0 ? 1 : -1)] ? dx : dx / 3, 0, false); // resists at the ends
    } else setTrack(0, Math.max(0, dy), false);
  };

  const up = (e: React.PointerEvent) => {
    if (!ptrs.current.delete(e.pointerId)) return;
    window.clearTimeout(timers.current.long);
    const gg = g.current;
    if (ptrs.current.size === 1) {
      // One finger left after a pinch: keep panning with it.
      begin([...ptrs.current.values()][0]);
      gg.mode = z.current.s > 1.02 ? 'pan' : 'none';
      return;
    }
    if (ptrs.current.size > 0) return;
    const mode = gg.mode, dt = Math.max(1, Date.now() - gg.from.t);
    const dx = e.clientX - gg.from.x, dy = e.clientY - gg.from.y;
    gg.mode = 'none';
    if (gg.multi) {
      if (z.current.s < 1.05) { z.current = { s: 1, x: 0, y: 0 }; applyZoom(true); }
      return;
    }
    if (mode === 'swipe') {
      const far = Math.abs(dx) > window.innerWidth * 0.3 || (Math.abs(dx) > 30 && Math.abs(dx) / dt > 0.4);
      if (far) go(dx < 0 ? 1 : -1); else setTrack(0, 0, true);
    } else if (mode === 'dismiss') {
      if (dy > 120 || (dy > 40 && dy / dt > 0.6)) onClose(); else setTrack(0, 0, true);
    } else if (!gg.moved && dt < 400) {
      if (e.pointerType === 'mouse' && isVideo && video) mouseClick(e.clientX); else tap({ x: e.clientX, y: e.clientY }, e.pointerType === 'mouse');
    }
  };

  const cancel = (e: React.PointerEvent) => {
    window.clearTimeout(timers.current.long);
    ptrs.current.delete(e.pointerId);
    if (ptrs.current.size) return;
    g.current.mode = 'none';
    if (!g.current.busy) setTrack(0, 0, true);
    if (z.current.s < 1.05) { z.current = { s: 1, x: 0, y: 0 }; applyZoom(true); }
  };

  const tap = (p: Pt, mouseTap: boolean) => {
    const gg = g.current, now = Date.now(), side = areaAt(p.x);
    // Photo: right side = next, left side = previous. The middle shows the bar, or zooms on a double tap
    // (with a mouse, a double click there is fullscreen, as on a video).
    if (item.kind === 'image' && side !== 'c' && z.current.s <= 1.02) {
      window.clearTimeout(timers.current.tap);
      gg.lastTap = 0; gg.chain = 0;
      go(side === 'r' ? 1 : -1);
      return;
    }
    // Double tap; on a video every further tap skips another 10 s.
    const again = now - gg.lastTap < DOUBLE_MS || now < gg.chain;
    if (again && (!video || (side !== 'c' && side === gg.lastSide))) {
      window.clearTimeout(timers.current.tap);
      if (video) { gg.lastTap = now; gg.chain = now + 600; skipBy(side as 'l' | 'r'); return; }
      gg.lastTap = 0;
      if (item.kind !== 'image' || !item.playable) return;
      if (mouseTap) { toggleFullscreen(); return; }
      if (z.current.s > 1.02) z.current = { s: 1, x: 0, y: 0 };
      else { const m = rel(p), s = 2.5; z.current = { s, x: m.x * (1 - s), y: m.y * (1 - s) }; clamp(); }
      applyZoom(true);
      return;
    }
    gg.lastTap = now; gg.lastSide = side; gg.chain = 0;
    window.clearTimeout(timers.current.tap);
    timers.current.tap = window.setTimeout(() => setBar((b) => !b), DOUBLE_MS);
  };

  const done = () => { closeModal(); onChanged(); };
  const longPress = () => {
    ptrs.current.clear(); // the finger lifting is not a tap
    g.current.lastTap = 0; g.current.chain = 0;
    navigator.vibrate?.(15);
    itemMenu(item, albumId, { done, select: onSelect && (() => onSelect(item.id)) });
  };
  /** The dots: the same menu, also for people who can't edit (they get Save for offline and Details). */
  const more = () => itemMenu(item, albumId, { done, select: onSelect && !readOnly ? () => onSelect(item.id) : undefined, readOnly });
  const shown = [index - 1, index, index + 1].filter((i) => items[i]);

  return (
    <div className={'viewer' + (skip ? ' skipping' : '') + (bar ? ' bar' : '') + (full && !bar && isVideo ? ' nocursor' : '')} ref={root} onPointerMove={hover}>
      <div className="stage" onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={cancel} onContextMenu={contextMenu}
        onWheel={wheel} onMouseDown={(e) => { if (e.button === 1) e.preventDefault(); /* no autoscroll */ }}>
        <div className="track" ref={track}>
          {shown.map((i) => (
            <div key={items[i].id} className="slide" style={{ transform: `translateX(calc(${i - index} * (100% + ${GAP}px)))` }} aria-hidden={i !== index}>
              <div className="zoom" ref={i === index ? zoomEl : undefined}>
                <Slide item={items[i]} albumId={albumId} current={i === index} poster={poster} subs={subs} onVideo={setVideo} onError={onMediaError} />
              </div>
            </div>
          ))}
        </div>
      </div>

      {skip && <div key={skip.n} className={'skip ' + skip.side}><span>{skip.side === 'l' ? '−' : '+'}{skip.secs} s</span></div>}

      {menu && (
        <ContextMenu at={menu} video={isVideo && !poster ? video : null} onPlay={onPoster ? play : undefined} subs={subs} close={() => setMenu(null)} onFullscreen={toggleFullscreen}
          onPrev={index > 0 ? () => go(-1) : undefined} onNext={index < items.length - 1 ? () => go(1) : undefined} onMore={more} />
      )}
      {osd && <div key={osd.n} className="osd">{osd.text}</div>}

      <div className={'vbar fade' + (bar ? '' : ' hidden')}>
        <button className="icon-btn" onClick={back} aria-label="Back"><IconBack /></button>
        <div className="title">
          <div className="title-name">{item.name}</div>
          <div className="title-sub">{index + 1} / {items.length}{item.media ? ' · ' + mediaInfo(item.media) : ''}</div>
        </div>
        {item.kind === 'image' && <button className="icon-btn" onClick={fullPhoto} aria-label="Fullscreen"><IconFullscreen /></button>}
        <button className="icon-btn" onClick={more} aria-label="More"><IconMore /></button>
      </div>
      {index > 0 && <button className={'navbtn l fade' + (bar ? '' : ' hidden')} onClick={() => go(-1)} aria-label="Previous"><IconChevron dir="l" /></button>}
      {index < items.length - 1 && <button className={'navbtn r fade' + (bar ? '' : ' hidden')} onClick={() => go(1)} aria-label="Next"><IconChevron dir="r" /></button>}

      {onPoster && <button className="vbtn main poster-play" onClick={play} aria-label="Play"><IconPlay /></button>}

      {isVideo && !poster && video && (
        <div className={'vfoot fade' + (bar ? '' : ' hidden')}>
          <VideoControls key={item.id} item={item} v={video} subs={subs} visible={bar} setVisible={setBar} onFullscreen={toggleFullscreen}
            onPrev={index > 0 ? () => go(-1) : undefined} onNext={index < items.length - 1 ? () => go(1) : undefined} />
        </div>
      )}
    </div>
  );
}

function Slide({ item, albumId, current, poster, subs, onVideo, onError }: {
  item: Item; albumId: string; current: boolean; poster: boolean; subs: SubState; onVideo: (v: HTMLVideoElement | null) => void; onError: () => void;
}) {
  const [loaded, setLoaded] = useState(false);
  const [failed, setFailed] = useState(false);
  // A copy kept on this phone is played from there. (A photo's neighbours are read ahead; a video's only when it is the one on screen.)
  const local = useLocalUrl(item, item.kind === 'image' || current);
  const localThumb = useLocalThumb(item.local ? item.thumb : null);
  const thumb = item.local ? localThumb : item.thumb ? thumbUrl(item.thumb) : null;
  return (
    <>
      {thumb && !loaded && <img className="media" src={thumb} alt="" draggable={false} />}
      {!item.playable ? (
        <div className="np-box dim">
          <div className="np-name">{item.name}</div>
          <div className="muted">{formatSize(item.size)}</div>
          <div>Can't open on phone</div>
        </div>
      ) : item.kind === 'video' ? (
        current && (!item.local || local) && <VideoSlide item={item} poster={poster} albumId={albumId} localSrc={local ?? undefined} subs={subs.subs} sub={subs.sub} onVideo={onVideo} onError={onError} />
      ) : failed ? <LoadFailed onRetry={() => setFailed(false)} /> : (!item.local || local) && (
        <img className={'media full' + (loaded ? ' in' : '')} src={item.local ? local! : mediaUrl(item.id)} alt={item.name} draggable={false} decoding="async"
          onLoad={() => setLoaded(true)} onError={() => { setFailed(true); if (current) onError(); }} />
      )}
    </>
  );
}
