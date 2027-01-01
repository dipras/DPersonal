import { useLayoutEffect, useRef, useState } from 'react';
import { subsMenu, togglePlay, type SubState } from './Video';

const SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 2];

/** The menu of a right click on the photo or video being viewed. `video` is null on a photo. */
export function ContextMenu({ at, video, subs, close, onFullscreen, onPrev, onNext, onMore, onPlay }: {
  at: { x: number; y: number }; video: HTMLVideoElement | null; subs: SubState; close: () => void;
  onFullscreen: () => void; onPrev?: () => void; onNext?: () => void; onMore: () => void; /** a video not started yet */ onPlay?: () => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState(at);
  // Kept inside the window.
  useLayoutEffect(() => {
    const b = box.current;
    if (b) setPos({ x: Math.max(8, Math.min(at.x, window.innerWidth - b.offsetWidth - 8)), y: Math.max(8, Math.min(at.y, window.innerHeight - b.offsetHeight - 8)) });
  }, [at]);
  const row = (label: string, run?: () => void) => <button className="item" role="menuitem" disabled={!run} onClick={() => { close(); run?.(); }}>{label}</button>;

  return (
    <div className="cmenu" ref={box} role="menu" style={{ left: pos.x, top: pos.y }} onContextMenu={(e) => e.preventDefault()}>
      {video && row(video.paused ? 'Play' : 'Pause', () => togglePlay(video))}
      {onPlay && row('Play', onPlay)}
      {row('Previous', onPrev)}
      {row('Next', onNext)}
      {row(document.fullscreenElement ? 'Exit fullscreen' : 'Fullscreen', onFullscreen)}
      {video && (
        <>
          <hr />
          <div className="speeds">
            <span className="muted">Speed</span>
            {SPEEDS.map((s) => <button key={s} aria-pressed={video.playbackRate === s} onClick={() => { video.playbackRate = s; close(); }}>{s}×</button>)}
          </div>
          {row(video.loop ? 'Stop repeating' : 'Repeat this video', () => { video.loop = !video.loop; })}
          {subs.subs.length > 0 && row('Subtitles…', () => subsMenu(subs))}
        </>
      )}
      <hr />
      {row('More…', onMore)}
    </div>
  );
}
