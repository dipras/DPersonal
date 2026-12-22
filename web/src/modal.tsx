import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { Spinner } from './icons';

/* ---------- history layers ----------
 * A modal pushes one history entry ({ov:1}), selection mode pushes one ({sel:1}).
 * Android back pops them before the app navigates. Layers are only ever left via popstate. */

export interface Ctl { close: () => void; swap: (r: Render) => void }
export type Render = (c: Ctl) => ReactNode;

let current: Render | null = null;
let version = 0;
const subs = new Set<() => void>();
const emit = () => { version++; subs.forEach((f) => f()); };
const stateFlags = () => (history.state ?? {}) as { ov?: number; sel?: number };

export function openModal(r: Render) {
  if (!current) history.pushState({ ...stateFlags(), ov: 1 }, '');
  current = r; emit();
}
export function closeModal() {
  if (!current) return;
  if (stateFlags().ov) history.back(); // popstate handler clears it
  else { current = null; emit(); }
}
window.addEventListener('popstate', () => {
  if (current && !stateFlags().ov) { current = null; emit(); }
});

export const layerDepth = () => { const s = stateFlags(); return (s.ov ? 1 : 0) + (s.sel ? 1 : 0); };
/** Pop every open layer (modal + selection) in one step, plus `extra` entries (e.g. leave the album). */
export function unwindLayers(extra = 0) {
  const n = layerDepth() + extra;
  if (n > 0) history.go(-n);
}

export function useSelectionLayer(active: boolean, exit: () => void) {
  const ex = useRef(exit); ex.current = exit;
  useEffect(() => {
    if (!active) return;
    history.pushState({ ...stateFlags(), sel: 1 }, '');
    document.body.classList.add('selecting');
    const pop = () => { if (!stateFlags().sel) ex.current(); };
    window.addEventListener('popstate', pop);
    return () => { window.removeEventListener('popstate', pop); document.body.classList.remove('selecting'); };
  }, [active]);
}
/** Leave selection mode (user pressed x). */
export const exitSelection = () => { if (stateFlags().sel) history.back(); };

export function ModalHost() {
  useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, () => version);
  if (!current) return null;
  const ctl: Ctl = { close: closeModal, swap: (r) => { current = r; emit(); } };
  return <>{current(ctl)}</>;
}

/* ---------- building blocks ---------- */

export function Sheet({ title, onClose, children }: { title?: string; onClose: () => void; children: ReactNode }) {
  return (
    <div className="backdrop" onClick={onClose}>
      <div className="sheet" role="dialog" aria-label={title} onClick={(e) => e.stopPropagation()}>
        <div className="grab" />
        {title && <h2 className="sheet-title">{title}</h2>}
        {children}
      </div>
    </div>
  );
}

export function Dialog({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  return (
    <div className="backdrop center-b" onClick={onClose}>
      <div className="dialog" role="dialog" aria-label={title} onClick={(e) => e.stopPropagation()}>
        <h2 className="sheet-title">{title}</h2>
        {children}
      </div>
    </div>
  );
}

export function Confirm({ title, text, label, danger, onYes, onClose }: {
  title: string; text: string; label: string; danger?: boolean; onYes: () => void | Promise<void>; onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  return (
    <Dialog title={title} onClose={onClose}>
      <p className="muted dlg-text">{text}</p>
      <div className="dlg-btns">
        <button className="btn" onClick={onClose} disabled={busy}>Cancel</button>
        <button className={'btn primary' + (danger ? ' danger' : '')} disabled={busy}
          onClick={async () => { setBusy(true); try { await onYes(); } finally { setBusy(false); } }}>{label}</button>
      </div>
    </Dialog>
  );
}

export function PromptDialog({ title, initial = '', label, password, onSubmit, onClose }: {
  title: string; initial?: string; label: string; password?: boolean; onSubmit: (v: string) => void | Promise<void>; onClose: () => void;
}) {
  const [v, setV] = useState(initial);
  const [busy, setBusy] = useState(false);
  return (
    <Dialog title={title} onClose={onClose}>
      <form onSubmit={async (e) => {
        e.preventDefault();
        if (!v.trim() || busy) return;
        setBusy(true); try { await onSubmit(password ? v : v.trim()); } finally { setBusy(false); }
      }}>
        <input className="field" autoFocus value={v} onChange={(e) => setV(e.target.value)} maxLength={120}
          {...(password ? { type: 'password', autoComplete: 'off' } : {})} />
        <div className="dlg-btns">
          <button type="button" className="btn" onClick={onClose} disabled={busy}>Cancel</button>
          <button className="btn primary" disabled={busy || !v.trim()}>{busy && password ? <Spinner /> : label}</button>
        </div>
      </form>
    </Dialog>
  );
}

/* ---------- toast ---------- */
let toastMsg = '';
let toastId = 0;
const tsubs = new Set<() => void>();
let toastTimer: number | undefined;
export function toast(msg: string) {
  toastMsg = msg; toastId++;
  tsubs.forEach((f) => f());
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => { toastMsg = ''; tsubs.forEach((f) => f()); }, 4000);
}
export function ToastHost() {
  useSyncExternalStore((f) => { tsubs.add(f); return () => { tsubs.delete(f); }; }, () => toastId + toastMsg);
  return toastMsg ? <div className="toast" role="status">{toastMsg}</div> : null;
}

/* ---------- long press ---------- */
export function useLongPress(cb: () => void, ms = 450) {
  const t = useRef<number>();
  const fired = useRef(false);
  const pos = useRef({ x: 0, y: 0 });
  const fn = useRef(cb); fn.current = cb;
  const cancel = () => window.clearTimeout(t.current);
  return {
    onPointerDown: (e: React.PointerEvent) => {
      fired.current = false; pos.current = { x: e.clientX, y: e.clientY }; cancel();
      t.current = window.setTimeout(() => { fired.current = true; navigator.vibrate?.(15); fn.current(); }, ms);
    },
    onPointerMove: (e: React.PointerEvent) => {
      if (Math.hypot(e.clientX - pos.current.x, e.clientY - pos.current.y) > 10) cancel();
    },
    onPointerUp: cancel, onPointerCancel: cancel, onPointerLeave: cancel,
    onContextMenu: (e: React.MouseEvent) => e.preventDefault(),
    onClickCapture: (e: React.MouseEvent) => {
      if (fired.current) { e.preventDefault(); e.stopPropagation(); fired.current = false; }
    },
  };
}
