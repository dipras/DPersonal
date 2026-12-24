import { useSyncExternalStore } from 'react';
import type { Item } from './api';
import { IconCheck, IconSort } from './icons';
import { Sheet, openModal } from './modal';

/** Same six orders as the laptop's sort menu. */
export type SortBy = 'added' | 'date' | 'name';
export interface Sort { by: SortBy; desc: boolean }

const ORDERS: { s: Sort; label: string }[] = [
  { s: { by: 'added', desc: true }, label: 'Recently added' },
  { s: { by: 'added', desc: false }, label: 'First added' },
  { s: { by: 'date', desc: true }, label: 'Newest' },
  { s: { by: 'date', desc: false }, label: 'Oldest' },
  { s: { by: 'name', desc: false }, label: 'Name A–Z' },
  { s: { by: 'name', desc: true }, label: 'Name Z–A' },
];

const KEY = 'sort';
const DEFAULT: Sort = { by: 'date', desc: true }; // what the phone showed before sorting existed

function read(): Sort {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null');
    if (v && ORDERS.some((o) => o.s.by === v.by && o.s.desc === v.desc)) return { by: v.by, desc: v.desc };
  } catch { /* storage blocked or garbage */ }
  return DEFAULT;
}

let current = read();
const subs = new Set<() => void>();
function set(s: Sort) {
  current = s;
  try { localStorage.setItem(KEY, JSON.stringify(s)); } catch { /* storage blocked */ }
  subs.forEach((f) => f());
}
/** The chosen order, shared by the home page and albums, kept across visits. */
export const useSort = () => useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, () => current);

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
const byName = (a: string, b: string) => collator.compare(a, b);

export function sortItems<T extends Item>(items: T[], s: Sort): T[] {
  const dir = s.desc ? -1 : 1;
  return [...items].sort((a, b) => {
    const o = s.by === 'name' ? byName(a.name, b.name) : s.by === 'added' ? a.added - b.added : a.modified - b.modified;
    return o * dir || byName(a.name, b.name);
  });
}

/** The date a list shows for an item: the one it is sorted by (added to the library, or the file's own date). */
export const itemDate = (i: Item, s: Sort) => (s.by === 'added' ? i.added : i.modified);

/** Albums by their newest media (`updated`) or by name. */
export function sortCards<T extends { name: string; updated: number }>(cards: T[], s: Sort): T[] {
  const dir = s.desc ? -1 : 1;
  return [...cards].sort((a, b) => (s.by === 'name' ? byName(a.name, b.name) : a.updated - b.updated) * dir || byName(a.name, b.name));
}

function SortSheet({ close }: { close: () => void }) {
  const now = useSort();
  return (
    <Sheet title="Sort by" onClose={close}>
      <div className="sheet-scroll">
        {ORDERS.map((o) => {
          const on = o.s.by === now.by && o.s.desc === now.desc;
          return (
            <button key={o.label} className={'row' + (on ? ' accent' : '')} onClick={() => { set(o.s); close(); }}>
              <span className="row-main">{o.label}</span>
              {on && <IconCheck />}
            </button>
          );
        })}
      </div>
    </Sheet>
  );
}

export function SortButton() {
  const now = useSort();
  const label = ORDERS.find((o) => o.s.by === now.by && o.s.desc === now.desc)?.label ?? 'Sort';
  return (
    <button className="icon-btn" aria-label={'Sort: ' + label} onClick={() => openModal((ctl) => <SortSheet close={ctl.close} />)}><IconSort /></button>
  );
}
