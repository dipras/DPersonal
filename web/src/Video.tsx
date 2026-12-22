import { useEffect, useReducer, useRef, useState } from 'react';
import { api, mediaUrl, type Item } from './api';
import { IconBack10, IconFullscreen, IconFwd10, IconMute, IconPause, IconPlay, IconVolume, Spinner } from './icons';

/** Where each video was left, until the page is closed. */
const positions = new Map<string, number>();
export const forgetPositions = () => positions.clear();
const RETRIES = 3;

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
export function VideoSlide({ item, onVideo, onError }: { item: Item; onVideo: (v: HTMLVideoElement | null) => void; onError: () => void }) {
  const [attempt, setAttempt] = useState(0);
  const [failed, setFailed] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const errors = useRef(0);
  const played = useRef(false);
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const retry = () => { setFailed(false); setWaiting(false); setAttempt((a) => a + 1); };
  const error = () => {
    errors.current++;
    if (played.current && errors.current <= RETRIES) {
      setWaiting(true);
      timer.current = window.setTimeout(retry, 1000 * errors.current);
    } else { setWaiting(false); setFailed(true); onError(); }
  };

  if (failed) return <LoadFailed onRetry={() => { errors.current = 0; retry(); }} />;
  return (
    <>
      <video key={attempt} ref={onVideo} className="media" playsInline autoPlay src={mediaUrl(item.id)}
        onLoadedMetadata={(e) => {
          const v = e.currentTarget, at = positions.get(item.id) ?? 0;
          if (at > 1 && at < v.duration - 3) v.currentTime = at;
        }}
        onPlaying={() => { played.current = true; errors.current = 0; }}
        onTimeUpdate={(e) => { if (e.currentTarget.currentTime > 0) positions.set(item.id, e.currentTarget.currentTime); }}
        onEnded={() => positions.delete(item.id)}
        onError={error} />
      {waiting && <div className="reconnect">Reconnecting…</div>}
    </>
  );
}

export function LoadFailed({ onRetry }: { onRetry: () => void }) {
  return (
    <div className="np-box">
      <div>Couldn't load this.</div>
      <button className="btn" onPointerDown={(e) => e.stopPropagation()} onClick={onRetry}>Try again</button>
    </div>
  );
}

const EVENTS = ['timeupdate', 'durationchange', 'play', 'pause', 'ended', 'seeking', 'seeked', 'volumechange', 'ratechange', 'waiting', 'playing', 'canplay'];
const SPEEDS = [1, 1.25, 1.5, 2, 0.5];
const HIDE_AFTER = 3000;

export function VideoControls({ v, visible, setVisible, onFullscreen }: {
  v: HTMLVideoElement; visible: boolean; setVisible: (b: boolean) => void; onFullscreen: () => void;
}) {
  const [, tick] = useReducer((n: number) => n + 1, 0);
  const [poke, touch] = useReducer((n: number) => n + 1, 0);
  const [scrub, setScrub] = useState<number | null>(null);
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
