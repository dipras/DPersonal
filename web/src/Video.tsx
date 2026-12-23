import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { api, getSpace, mediaUrl, subUrl, type Item, type Sub } from './api';
import { IconBack10, IconCheck, IconFullscreen, IconFwd10, IconMute, IconPause, IconPlay, IconVolume, Spinner } from './icons';
import { openModal, Sheet, toast } from './modal';

/** Where each video was left, until the page is closed. The owner's are also kept on the laptop. */
const positions = new Map<string, number>();
export const forgetPositions = () => positions.clear();
const RETRIES = 3;
const SAVE_EVERY = 15_000;
/** Subtitles were turned off: keep them off for the next video too. */
let subsOff = false;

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
export function VideoSlide({ item, subs, sub, onVideo, onError }: {
  item: Item; subs: Sub[]; sub: string | null; onVideo: (v: HTMLVideoElement | null) => void; onError: () => void;
}) {
  const box = useRef<HTMLVideoElement | null>(null);
  const [format, setFormat] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [failed, setFailed] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const errors = useRef(0);
  const played = useRef(false);
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);

  // Where it is: every few seconds, on pause, and when leaving.
  const last = useRef({ pos: 0, dur: 0, saved: 0, sent: 0, space: getSpace() });
  const save = useCallback(() => {
    const l = last.current;
    if (item.resume === undefined || !l.dur || l.sent === l.pos) return;
    l.saved = Date.now(); l.sent = l.pos;
    api.savePosition(l.space, item.id, l.pos, l.dur);
  }, [item]);
  useEffect(() => {
    const hidden = () => { if (document.visibilityState === 'hidden') save(); };
    document.addEventListener('visibilitychange', hidden);
    return () => { document.removeEventListener('visibilitychange', hidden); save(); };
  }, [save]);
  const moved = (v: HTMLVideoElement) => {
    if (!(v.currentTime > 0) || !Number.isFinite(v.duration)) return;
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
  const error = (e: React.SyntheticEvent<HTMLVideoElement>) => {
    setFormat(item.mime === 'video/x-matroska' && !played.current && (e.currentTarget.error?.code ?? 0) >= 3);
    errors.current++;
    if (played.current && errors.current <= RETRIES) {
      setWaiting(true);
      timer.current = window.setTimeout(retry, 1000 * errors.current);
    } else { setWaiting(false); setFailed(true); onError(); }
  };

  if (failed) return <LoadFailed text={format ? "This browser can't play this video. Open it on the laptop." : undefined} onRetry={() => { errors.current = 0; retry(); }} />;
  return (
    <>
      <video key={attempt} ref={attach} className="media" playsInline autoPlay src={mediaUrl(item.id)}
        onLoadedMetadata={(e) => {
          const v = e.currentTarget;
          const at = (item.resume !== undefined && !played.current ? item.resume : positions.get(item.id)) ?? 0;
          if (at > 1 && at < v.duration - 3) v.currentTime = at;
          if (!v.videoWidth) toast("This browser can't show this video's picture. Open it on the laptop.");
        }}
        onPlaying={() => { played.current = true; errors.current = 0; }}
        onTimeUpdate={(e) => moved(e.currentTarget)}
        onPause={save}
        onEnded={() => { save(); positions.delete(item.id); if (item.resume !== undefined) item.resume = null; }}
        onError={error}>
        {chosen && <track key={chosen.id} kind="subtitles" label={chosen.label} srcLang={chosen.lang || undefined} src={subUrl(item.id, chosen.id)} />}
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
    api.subs(id).then(({ subs, silent }) => {
      if (!live) return;
      setState({ item: id, subs, sub: subsOff ? null : subs.find((s) => s.file)?.id ?? null });
      if (silent) toast(`Browsers can't play this video's sound (${silent}). Open it on the laptop.`);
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

export function VideoControls({ v, subs, visible, setVisible, onFullscreen }: {
  v: HTMLVideoElement; subs: SubState; visible: boolean; setVisible: (b: boolean) => void; onFullscreen: () => void;
}) {
  const [, tick] = useReducer((n: number) => n + 1, 0);
  const [poke, touch] = useReducer((n: number) => n + 1, 0);
  const [scrub, setScrub] = useState<number | null>(null);
  const subLoading = useSubLoading(v, subs.sub);
  const scrubRef = useRef<number | null>(null);

  useEffect(() => {
    EVENTS.forEach((e) => v.addEventListener(e, tick));
    const show = () => setVisible(true);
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
    const t = window.setTimeout(() => setVisible(false), HIDE_AFTER);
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
        <button className="vbtn" onClick={() => seekBy(v, -10)} aria-label="Back 10 seconds"><IconBack10 /></button>
        <button className="vbtn main" onClick={() => togglePlay(v)} aria-label={playing ? 'Pause' : 'Play'}>
          {buffering ? <Spinner /> : playing ? <IconPause /> : <IconPlay />}
        </button>
        <button className="vbtn" onClick={() => seekBy(v, 10)} aria-label="Forward 10 seconds"><IconFwd10 /></button>
      </div>
      <div className="vtime" onClickCapture={touch}>
        <div className="vtime-row">
          <span className="vclock">{formatTime(now)} <span>/ {formatTime(dur)}</span></span>
          {subs.subs.length > 0 && (
            <button className={'icon-btn cc' + (subs.sub !== null ? ' on' : '')} onClick={() => subsMenu(subs)} aria-label="Subtitles">{subLoading ? <Spinner /> : 'CC'}</button>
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
