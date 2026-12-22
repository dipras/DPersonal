import { useEffect, useState } from 'react';
import { matchesTags, searchTags, tagCounts, tagFilterActive, toggleTag, type Filter, type TagState } from './filters';
import { IconCheck, IconMinus, IconTag } from './icons';
import { Sheet, openModal, type Ctl } from './modal';

interface Props {
  /** Albums and items with each tag. */
  totals: Record<string, number>;
  /** Tags of every album and item here; null while not loaded. */
  sets: string[][] | null;
  loadSets: () => Promise<string[][]>;
  filter: Filter;
  setFilter: (f: Filter) => void;
}
const byUse = (totals: Record<string, number>) => Object.keys(totals).sort((a, b) => totals[b] - totals[a] || a.localeCompare(b));

/** One line: the full list behind "Tags", the picked tags, then the most used ones (or those matching the search). */
export default function TagBar({ totals, sets, loadSets, filter, setFilter }: Props) {
  const all = byUse(totals);
  if (all.length === 0) return null;
  const picked = Object.entries(filter.tags);
  const now = sets && tagCounts(sets, filter);
  const free = all.filter((t) => !filter.tags[t] && (!now || now[t]));
  const found = filter.q.trim() ? searchTags(free, filter.q) : [];
  const offer = (found.length ? found : free).slice(0, 15);
  return (
    <div className="tagbar">
      <button className={'chip btn-chip tag-all' + (picked.length ? ' on' : '')} aria-haspopup="dialog"
        onClick={() => openModal((ctl) => <TagSheet ctl={ctl} totals={totals} loadSets={loadSets} initial={filter} onChange={setFilter} />)}>
        <IconTag />Tags{picked.length > 0 && <b>{picked.length}</b>}
      </button>
      <div className="tagrow" key={picked.map(([t, s]) => t + s).join()}>
        {picked.map(([t, s]) => (
          <button key={t} className={'chip btn-chip ' + s} onClick={() => setFilter(toggleTag(filter, t, s))} aria-label={`Remove ${s === 'exc' ? 'not ' : ''}${t}`}>
            {s === 'exc' && 'not '}#{t} <span aria-hidden="true">×</span>
          </button>
        ))}
        {picked.length > 0 && <button className="link" onClick={() => setFilter({ ...filter, tags: {} })}>Clear</button>}
        {offer.map((t) => (
          <button key={t} className="chip btn-chip" onClick={() => setFilter({ ...toggleTag(filter, t, 'inc'), q: found.length ? '' : filter.q })}>#{t}</button>
        ))}
      </div>
    </div>
  );
}

function TagSheet({ ctl, totals, loadSets, initial, onChange }: {
  ctl: Ctl; totals: Record<string, number>; loadSets: () => Promise<string[][]>; initial: Filter; onChange: (f: Filter) => void;
}) {
  const [f, setF] = useState(initial);
  const [q, setQ] = useState('');
  const [sets, setSets] = useState<string[][] | null>(null);
  useEffect(() => { let live = true; loadSets().then((s) => { if (live) setSets(s); }).catch(() => {}); return () => { live = false; }; }, []); // eslint-disable-line react-hooks/exhaustive-deps
  const change = (n: Filter) => { setF(n); onChange(n); };
  const set = (t: string, to: TagState) => change(toggleTag(f, t, to));
  const now = sets && tagCounts(sets, f);
  const found = searchTags(byUse(totals), q);
  // Tags that would leave nothing go last.
  const useful = (t: string) => !now || !!now[t] || !!f.tags[t];
  const list = [...found.filter(useful), ...found.filter((t) => !useful(t))];
  const results = sets && !f.q.trim() && tagFilterActive(f) ? sets.filter((s) => matchesTags(s, f)).length : null;
  const inc = Object.values(f.tags).filter((s) => s === 'inc').length;
  return (
    <Sheet title="Filter by tag" onClose={ctl.close}>
      <form onSubmit={(e) => { e.preventDefault(); if (q.trim() && list[0]) { set(list[0], 'inc'); setQ(''); } }}>
        <input className="field sheet-search" type="search" placeholder={`Search ${Object.keys(totals).length} tags`} value={q} onChange={(e) => setQ(e.target.value)} autoCapitalize="none" enterKeyHint="done" />
      </form>
      <div className="sheet-scroll tag-list">
        {list.map((t) => {
          const s = f.tags[t], n = s === 'exc' ? totals[t] : (now ? now[t] ?? 0 : totals[t]);
          return (
            <div key={t} className={'tag-row ' + (s ?? '') + (n || s ? '' : ' none')}>
              <button className="row" aria-pressed={s === 'inc'} onClick={() => set(t, s ?? 'inc')}>
                <span className="tick">{s === 'inc' ? <IconCheck /> : s === 'exc' ? <IconMinus /> : null}</span>
                <span className="row-main">#{t}</span>
                <span className="row-sub">{n}</span>
              </button>
              <button className="icon-btn" aria-pressed={s === 'exc'} aria-label={'Exclude ' + t} onClick={() => set(t, 'exc')}><IconMinus /></button>
            </div>
          );
        })}
        {list.length === 0 && <p className="muted pad">No tag matches.</p>}
      </div>
      <div className="tag-foot">
        {inc >= 2 && (
          <span className="seg small">
            <button className={f.mode === 'all' ? 'on' : ''} onClick={() => change({ ...f, mode: 'all' })}>All</button>
            <button className={f.mode === 'any' ? 'on' : ''} onClick={() => change({ ...f, mode: 'any' })}>Any</button>
          </span>
        )}
        {tagFilterActive(f) && <button className="link" onClick={() => change({ ...f, tags: {} })}>Clear</button>}
        <button className="btn primary" onClick={ctl.close}>{results === null ? 'Done' : `Show ${results} result${results === 1 ? '' : 's'}`}</button>
      </div>
    </Sheet>
  );
}
