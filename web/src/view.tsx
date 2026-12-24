import { useSyncExternalStore } from 'react';
import { IconGrid, IconList } from './icons';

/** Pictures side by side, or one row each with the size, date and length. */
export type View = 'grid' | 'list';

const KEY = 'view';

function read(): View {
  try { return localStorage.getItem(KEY) === 'list' ? 'list' : 'grid'; } catch { return 'grid'; /* storage blocked */ }
}

let current = read();
const subs = new Set<() => void>();
export function setView(v: View) {
  current = v;
  try { localStorage.setItem(KEY, v); } catch { /* storage blocked */ }
  subs.forEach((f) => f());
}
/** The chosen layout, shared by the home page and albums, kept across visits. */
export const useView = () => useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, () => current);

/** Switches to the other layout; shows the icon of the one it switches to. */
export function ViewButton() {
  const now = useView();
  const next: View = now === 'grid' ? 'list' : 'grid';
  return (
    <button className="icon-btn" aria-label={'Show as ' + next} onClick={() => setView(next)}>
      {next === 'list' ? <IconList /> : <IconGrid />}
    </button>
  );
}
