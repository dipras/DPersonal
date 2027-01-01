import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { api, getSpace, hlsUrl, mediaUrl, skipSecs, subUrl, type Item, type Sub } from './api';
import { choose, convertible, needConvert, noConvert, setPref, useQuality, type Pref } from './quality';
import { IconCheck, IconChevron, IconFullscreen, IconMute, IconPause, IconPlay, IconSkipBack, IconSkipFwd, IconVolume, Spinner } from './icons';
import { openModal, Sheet, toast } from './modal';
import * as offline from './offline';

/** Where each video was left, until the page is closed. The owner's are also kept on the laptop. */
const positions = new Map<string, number>();
export const forgetPositions = () => positions.clear();
const RETRIES = 3;
const SAVE_EVERY = 15_000;
/** A video playing this long is also kept on the phone (see offline.ts). */
const KEEP_AFTER = 10_000;
/** Subtitles were turned off: keep them off for the next video too. */
let subsOff = false;
/** The volume set with the wheel, kept for the next video. */
let volume = 1;

/** Turns the volume up or down (0 to 1) and gives the new one. */
export const nudgeVolume = (v: HTMLVideoElement, d: number) => {
  volume = Math.min(1, Math.max(0, v.volume + d));
  v.volume = volume; v.muted = false;
  return volume;
};
/** The mouse is on a control, or a menu is open: the controls stay. */
export const controlsHeld = () => !!document.querySelector('.backdrop, .viewer .vbar:hover, .viewer .vtime:hover, .viewer .navbtn:hover');

export const formatTime = (s: number) => {
  if (!Number.isFinite(s) || s < 0) s = 0;
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, sec = String(Math.floor(s) % 60).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`;
};

export const togglePlay = (v: HTMLVideoElement) => { if (v.paused) v.play().catch(() => {}); else v.pause(); };
export const seekBy = (v: HTMLVideoElement, d: number) => {
  if (Number.isFinite(v.duration)) v.currentTime = Math.min(v.duration, Math.max(0, v.currentTime + d));
};

/** The picture only; the controls are drawn by the viewer. Reconnects at the same position after a dropped connection. */
export function VideoSlide({ item, albumId, localSrc, poster, subs, sub, onVideo, onError }: {
  item: Item; albumId: string; /** shown, not started */ poster?: boolean; /** where the copy on this phone is, if it is played from there */ localSrc?: string;
  subs: Sub[]; sub: string | null; onVideo: (v: HTMLVideoElement | null) => void; onError: () => void;
}) {
  const box = useRef<HTMLVideoElement | null>(null);
  const wanted = useQuality(item).active;
  const q = item.local ? null : wanted; // a saved copy is the file as it is
  const [format, setFormat] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [failed, setFailed] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const errors = useRef(0);
  const played = useRef(false);
  /** The poster's frame isn't where playing begins. */
  const fromStart = useRef(false);
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);

  // Where it is: every few seconds, on pause, and when leaving.
  const last = useRef({ pos: 0, dur: 0, saved: 0, sent: 0, space: getSpace() });
  const save = useCallback(() => {
    const l = last.current;
    if ((item.resume === undefined && !item.local) || !l.dur || l.sent === l.pos) return;
    l.saved = Date.now(); l.sent = l.pos;
    if (item.local) offline.savePos(item.id, l.pos, l.dur); // kept on the phone; no PC to tell
    else api.savePosition(l.space, item.id, l.pos, l.dur);
  }, [item]);
  useEffect(() => {
    const hidden = () => { if (document.visibilityState === 'hidden') save(); };
    document.addEventListener('visibilitychange', hidden);
    return () => { document.removeEventListener('visibilitychange', hidden); save(); };
  }, [save]);
  const moved = (v: HTMLVideoElement) => {
    if (poster || !(v.currentTime > 0) || !Number.isFinite(v.duration)) return; // a poster isn't watching
    positions.set(item.id, v.currentTime);
    if (item.resume !== undefined) item.resume = v.currentTime;
    const l = last.current;
    l.pos = v.currentTime; l.dur = v.duration;
    if (!l.saved) l.saved = Date.now();
    else if (Date.now() - l.saved > SAVE_EVERY) save();
  };

  // Only the chosen track is in the page: browsers turn on others by themselves.
  const chosen = subs.find((s) => s.id === sub);
  const cues = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const v = box.current, t = v?.querySelector('track');
    if (v && t && cues.current) return drawCues(v, t.track, cues.current);
  }, [chosen, attempt, failed]);
  const attach = useCallback((v: HTMLVideoElement | null) => { box.current = v; onVideo(v); }, [onVideo]);

  const retry = () => { setFailed(false); setWaiting(false); setAttempt((a) => a + 1); };
  // Before the first picture: the original won't play here → converted; the converted won't → the original.
  const fallback = (code: number) => {
    if (played.current || item.local) return false;
    if (q !== null) { noConvert(item.id); toast("Couldn't convert this video, playing the original."); return true; }
    if (code >= 3 && convertible(item) && needConvert(item.id)) { toast('This phone can\'t play it as it is, converting it.'); return true; }
    return false;
  };
  const hlsFailed = () => {
    if (fallback(0)) return;
    setWaiting(false); setFailed(true); onError();
  };
  useEffect(() => {
    const v = box.current;
    if (q === null || !v) return;
    return attachHls(v, hlsUrl(item.id, q), hlsFailed);
  }, [q, attempt, item.id]); // eslint-disable-line react-hooks/exhaustive-deps
  // Watched for a while from the PC: keep a copy on the phone too (Library only; not for a converted video, and the
  // saving is quiet on a costly connection or when the phone is short of room).
  useEffect(() => {
    const v = box.current;
    if (!v || item.local || q !== null || getSpace() !== 'library') return;
    let t: number | undefined;
    const stop = () => window.clearTimeout(t);
    const start = () => { stop(); t = window.setTimeout(() => { void offline.autoSave(item, albumId); }, KEEP_AFTER); };
    v.addEventListener('playing', start);
    v.addEventListener('pause', stop);
    v.addEventListener('emptied', stop);
    if (!v.paused && v.readyState >= 3) start();
    return () => { stop(); v.removeEventListener('playing', start); v.removeEventListener('pause', stop); v.removeEventListener('emptied', stop); };
  }, [item, albumId, q, attempt]);
  const error = (e: React.SyntheticEvent<HTMLVideoElement>) => {
    if (fallback(e.currentTarget.error?.code ?? 0)) return;
    setFormat(item.mime === 'video/x-matroska' && !played.current && (e.currentTarget.error?.code ?? 0) >= 3);
    errors.current++;
    if (played.current && errors.current <= RETRIES) {
      setWaiting(true);
      timer.current = window.setTimeout(retry, 1000 * errors.current);
    } else { setWaiting(false); setFailed(true); onError(); }
  };

  if (failed) return <LoadFailed text={format ? "This browser can't play this video. Open it on the laptop." : item.local ? "This phone can't play this saved video." : undefined} onRetry={() => { errors.current = 0; retry(); }} />;
  return (
    <>
      <video key={attempt + ':' + (q ?? 0)} ref={attach} className="media" playsInline autoPlay={!poster} src={q === null ? localSrc ?? mediaUrl(item.id) : undefined}
        onLoadedMetadata={(e) => {
          const v = e.currentTarget;
          v.volume = volume;
          const at = (item.resume !== undefined && !played.current ? item.resume : positions.get(item.id)) ?? 0;
          fromStart.current = false;
          if (at > 1 && at < v.duration - 3) v.currentTime = at;
          // The very start is often black.
          else if (poster && v.duration > 3) { v.currentTime = 2; fromStart.current = true; }
          if (!v.videoWidth) toast("This browser can't show this video's picture. Open it on the laptop.");
        }}
        onPlay={(e) => { if (fromStart.current) { fromStart.current = false; e.currentTarget.currentTime = 0; } }}
        onPlaying={() => { played.current = true; errors.current = 0; }}
        onTimeUpdate={(e) => moved(e.currentTarget)}
        onPause={save}
        onEnded={() => { save(); positions.delete(item.id); if (item.local) offline.savePos(item.id, 0, 0); if (item.resume !== undefined) item.resume = item.local ? 0 : null; }}
        onError={error}>
        {chosen && <track key={chosen.id} kind="subtitles" label={chosen.label} srcLang={chosen.lang || undefined} src={chosen.url ?? subUrl(item.id, chosen.id)} />}
      </video>
      {chosen && <div className="cues" ref={cues} />}
      {waiting && <div className="reconnect">Reconnecting…</div>}
    </>
  );
}

/**
 * Draws the subtitles on the picture. The browser puts them at the bottom of the screen instead, which in portrait
 * is far below it. Returns the cleanup.
 */
function drawCues(v: HTMLVideoElement, track: TextTrack, out: HTMLElement) {
  const draw = () => {
    out.replaceChildren(...Array.from(track.activeCues ?? [], (c) => {
      const line = document.createElement('div');
      line.append((c as VTTCue).getCueAsHTML());
      return line;
    }));
  };
  const place = () => {
    if (!v.videoWidth || !v.clientWidth) return;
    const h = Math.min(v.clientHeight, v.clientWidth * v.videoHeight / v.videoWidth);
    out.style.setProperty('--pic', h + 'px');
    out.style.setProperty('--below', (v.clientHeight - h) / 2 + 'px');
  };
  // The iPhone's own fullscreen player only shows the browser's subtitles.
  const native = () => { track.mode = 'showing'; };
  const own = () => { track.mode = 'hidden'; draw(); };
  const size = new ResizeObserver(place);
  size.observe(v);
  v.addEventListener('resize', place);
  v.addEventListener('loadedmetadata', place);
  v.addEventListener('webkitbeginfullscreen', native);
  v.addEventListener('webkitendfullscreen', own);
  track.addEventListener('cuechange', draw);
  own(); place();
  return () => {
    size.disconnect();
    v.removeEventListener('resize', place);
    v.removeEventListener('loadedmetadata', place);
    v.removeEventListener('webkitbeginfullscreen', native);
    v.removeEventListener('webkitendfullscreen', own);
    track.removeEventListener('cuechange', draw);
  };
}

export function LoadFailed({ text, onRetry }: { text?: string; onRetry: () => void }) {
  return (
    <div className="np-box">
      <div>{text ?? "Couldn't load this."}</div>
      <button className="btn" onPointerDown={(e) => e.stopPropagation()} onClick={onRetry}>Try again</button>
    </div>
  );
}

/** The subtitles of a video and the chosen one. Added files start by themselves; tracks inside the video on request. */
export function useSubs(item: Item | null) {
  const [state, setState] = useState<{ item: string; subs: Sub[]; sub: string | null }>({ item: '', subs: [], sub: null });
  const id = item?.id;
  useEffect(() => {
    if (!id) return;
    let live = true;
    if (item?.local) { // a saved copy: its subtitles are on the phone too
      void offline.localSubs(id).then((subs) => { if (live) setState({ item: id, subs, sub: subsOff ? null : subs.find((s) => s.file)?.id ?? null }); });
      return () => { live = false; };
    }
    api.subs(id).then(({ subs, silent }) => {
      if (!live) return;
      setState({ item: id, subs, sub: subsOff ? null : subs.find((s) => s.file)?.id ?? null });
      if (silent) {
        if (item && convertible(item) && needConvert(item.id)) toast(`This phone can't play the sound (${silent}), converting the video.`);
        else toast(`Browsers can't play this video's sound (${silent}). Open it on the laptop.`);
      }
    }).catch(() => {});
    return () => { live = false; };
  }, [id]);
  const mine = state.item === id;
  return {
    subs: mine ? state.subs : NONE, sub: mine ? state.sub : null,
    pick: (sub: string | null) => { subsOff = sub === null; setState((s) => ({ ...s, sub })); },
  };
}
const NONE: Sub[] = [];
export type SubState = ReturnType<typeof useSubs>;

export function subsMenu({ subs, sub, pick }: SubState) {
  const choose = (id: string | null, close: () => void) => () => { pick(id); close(); };
  openModal((ctl) => (
    <Sheet title="Subtitles" onClose={ctl.close}>
      <div className="sheet-scroll">
        {[{ id: null, label: 'Off' }, ...subs].map((s) => (
          <button key={s.id ?? ''} className="row" aria-pressed={s.id === sub} onClick={choose(s.id, ctl.close)}>
            <span className="row-main">{s.label}</span>{s.id === sub && <IconCheck />}
          </button>
        ))}
      </div>
    </Sheet>
  ));
}

/** Loading state of the chosen track: large files take a few seconds. */
function useSubLoading(v: HTMLVideoElement, sub: string | null) {
  const [loading, setLoading] = useState(false);
  useEffect(() => {
    const t = sub === null ? null : v.querySelector('track');
    if (!t || t.readyState >= 2) { setLoading(false); return; }
    setLoading(true);
    const done = () => setLoading(false);
    const fail = () => { setLoading(false); toast("Couldn't load the subtitles."); };
    t.addEventListener('load', done); t.addEventListener('error', fail);
    return () => { t.removeEventListener('load', done); t.removeEventListener('error', fail); };
  }, [v, sub]);
  return loading;
}

const EVENTS = ['timeupdate', 'durationchange', 'play', 'pause', 'ended', 'seeking', 'seeked', 'volumechange', 'ratechange', 'waiting', 'playing', 'canplay'];
const SPEEDS = [1, 1.25, 1.5, 2, 0.5];
const HIDE_AFTER = 3000;

export function VideoControls({ item, v, subs, visible, setVisible, onFullscreen, onPrev, onNext }: {
  item: Item; v: HTMLVideoElement; subs: SubState; visible: boolean; setVisible: (b: boolean) => void; onFullscreen: () => void;
  onPrev?: () => void; onNext?: () => void;
}) {
  const [, tick] = useReducer((n: number) => n + 1, 0);
  const [poke, touch] = useReducer((n: number) => n + 1, 0);
  const [scrub, setScrub] = useState<number | null>(null);
  const subLoading = useSubLoading(v, subs.sub);
  const quality = useQuality(item);
  const scrubRef = useRef<number | null>(null);

  useEffect(() => {
    EVENTS.forEach((e) => v.addEventListener(e, tick));
    // A middle click pause in fullscreen leaves the picture clear.
    const show = () => { if (!(document.fullscreenElement && matchMedia('(pointer: fine)').matches)) setVisible(true); };
    v.addEventListener('pause', show);
    tick();
    return () => { EVENTS.forEach((e) => v.removeEventListener(e, tick)); v.removeEventListener('pause', show); };
  }, [v]); // eslint-disable-line react-hooks/exhaustive-deps

  // Watching counts as activity, so the laptop doesn't auto-lock in the middle of a film.
  useEffect(() => {
    const t = window.setInterval(() => { if (!v.paused) api.keepAlive().catch(() => {}); }, 60_000);
    return () => window.clearInterval(t);
  }, [v]);

  const playing = !v.paused && !v.ended;
  const buffering = playing && v.readyState < 3;
  useEffect(() => {
    if (!visible || !playing || buffering || scrub !== null) return;
    const t = window.setTimeout(() => { if (!controlsHeld()) setVisible(false); }, HIDE_AFTER);
    return () => window.clearTimeout(t);
  }, [visible, playing, buffering, scrub, poke]); // eslint-disable-line react-hooks/exhaustive-deps

  const dur = Number.isFinite(v.duration) ? v.duration : 0;
  const now = scrub ?? v.currentTime;
  const commit = () => {
    if (scrubRef.current === null) return;
    v.currentTime = scrubRef.current;
    scrubRef.current = null; setScrub(null);
  };
  const nextSpeed = () => { v.playbackRate = SPEEDS[(SPEEDS.indexOf(v.playbackRate) + 1) % SPEEDS.length]; };

  return (
    <>
      {buffering && !visible && <div className="vcenter"><Spinner /></div>}
      <div className={'vcenter fade' + (visible ? '' : ' hidden')} onClickCapture={touch}>
        <button className="vbtn" onClick={() => seekBy(v, -skipSecs)} aria-label={`Back ${skipSecs} seconds`}><IconSkipBack secs={skipSecs} /></button>
        <button className="vbtn main" onClick={() => togglePlay(v)} aria-label={playing ? 'Pause' : 'Play'}>
          {buffering ? <Spinner /> : playing ? <IconPause /> : <IconPlay />}
        </button>
        <button className="vbtn" onClick={() => seekBy(v, skipSecs)} aria-label={`Forward ${skipSecs} seconds`}><IconSkipFwd secs={skipSecs} /></button>
      </div>
      <div className="vtime" onClickCapture={touch}>
        <div className="vtime-row">
          <button className="icon-btn pn" onClick={onPrev} disabled={!onPrev} aria-label="Previous video"><IconChevron dir="l" /></button>
          <button className="icon-btn pn" onClick={() => togglePlay(v)} aria-label={playing ? 'Pause' : 'Play'}>{playing ? <IconPause /> : <IconPlay />}</button>
          <button className="icon-btn pn" onClick={onNext} disabled={!onNext} aria-label="Next video"><IconChevron dir="r" /></button>
          <span className="vclock">{formatTime(now)} <span>/ {formatTime(dur)}</span></span>
          {subs.subs.length > 0 && (
            <button className={'icon-btn cc' + (subs.sub !== null ? ' on' : '')} onClick={() => subsMenu(subs)} aria-label="Subtitles">{subLoading ? <Spinner /> : 'CC'}</button>
          )}
          {quality.can && !item.local && (quality.sizes.length > 0 || quality.active !== null) && (
            <button className={'icon-btn q' + (quality.active !== null ? ' on' : '')} onClick={() => qualityMenu(item)} aria-label="Quality">
              {quality.active !== null ? quality.active + 'p' : item.media?.label ?? 'HD'}
            </button>
          )}
          <button className="icon-btn speed" onClick={nextSpeed} aria-label="Playback speed">{v.playbackRate}×</button>
          <button className="icon-btn" onClick={() => { v.muted = !v.muted; }} aria-label={v.muted ? 'Unmute' : 'Mute'}>{v.muted ? <IconMute /> : <IconVolume />}</button>
          <button className="icon-btn" onClick={onFullscreen} aria-label="Fullscreen"><IconFullscreen /></button>
        </div>
        <input className="scrub" type="range" min={0} max={dur || 1} step="any" value={Math.min(now, dur || 1)} disabled={!dur}
          aria-label="Position" aria-valuetext={formatTime(now)} style={{ '--p': (dur ? (now / dur) * 100 : 0) + '%' } as React.CSSProperties}
          onChange={(e) => { scrubRef.current = +e.target.value; setScrub(+e.target.value); }}
          onPointerUp={commit} onTouchEnd={commit} onKeyUp={commit} onBlur={commit} />
      </div>
    </>
  );
}

/** Plays a converted video (see /api/hls). Safari does HLS itself; elsewhere hls.js is loaded when first needed. Returns the cleanup. */
function attachHls(v: HTMLVideoElement, url: string, failed: () => void) {
  if (v.canPlayType('application/vnd.apple.mpegurl')) {
    v.src = url;
    return () => { v.removeAttribute('src'); v.load(); };
  }
  let dead = false;
  let hls: { destroy: () => void } | undefined;
  import('hls.js').then(({ default: Hls }) => {
    if (dead) return;
    if (!Hls.isSupported()) { failed(); return; }
    const h = new Hls({ maxBufferLength: 30, backBufferLength: 30 });
    hls = h;
    let net = 0, media = 0;
    h.on(Hls.Events.ERROR, (_e, d) => {
      if (!d.fatal) return;
      const code = d.response?.code;
      // The laptop couldn't convert it, or doesn't know the video (yet).
      if (code === 502 || code === 504 || code === 404) { failed(); return; }
      if (d.type === Hls.ErrorTypes.NETWORK_ERROR && net++ < 3) { h.startLoad(); return; }
      if (d.type === Hls.ErrorTypes.MEDIA_ERROR && media++ < 2) { h.recoverMediaError(); return; }
      failed();
    });
    h.loadSource(url);
    h.attachMedia(v);
  }).catch(() => { if (!dead) failed(); });
  return () => { dead = true; hls?.destroy(); };
}

/** Quality: the original, a smaller size made on the laptop, or automatic. */
export function qualityMenu(item: Item) {
  openModal((ctl) => <QualitySheet item={item} close={ctl.close} />);
}

function QualitySheet({ item, close }: { item: Item; close: () => void }) {
  const { pref, sizes } = useQuality(item);
  const auto = choose(item, 'auto');
  const original = item.media?.label ?? 'Original';
  const rows: { pref: Pref; label: string; note?: string }[] = [
    { pref: 'auto', label: 'Auto', note: auto === null ? 'Original now' : `${auto}p now` },
    { pref: 'original', label: 'Original', note: original },
    ...sizes.map((s) => ({ pref: s as Pref, label: `${s}p` })),
  ];
  return (
    <Sheet title="Quality" onClose={close}>
      <div className="sheet-scroll">
        {rows.map((r) => (
          <button key={r.pref} className="row" aria-pressed={r.pref === pref} onClick={() => { setPref(r.pref); close(); }}>
            <span className="row-main">{r.label}{r.note && <span className="muted"> · {r.note}</span>}</span>{r.pref === pref && <IconCheck />}
          </button>
        ))}
        <div className="muted" style={{ padding: '10px 16px', fontSize: 12 }}>
          Smaller sizes are made on the laptop the first time and kept for a few days. The first seconds take a moment.
        </div>
      </div>
    </Sheet>
  );
}
