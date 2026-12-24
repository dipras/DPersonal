import { formatDate, formatSize, itemDetail } from './filters';
import { IconCheck, IconPlay } from './icons';
import { useLongPress } from './modal';
import Thumb from './Thumb';
import type { Item } from './api';

/** A photo or video as a row (the list layout of `Tile`): picture, name over what it is, then size and date. */
export default function ItemRow({ item, date, selecting, selected, onTap, onLong }: {
  item: Item; date: number; selecting: boolean; selected: boolean; onTap: () => void; onLong: () => void;
}) {
  const lp = useLongPress(onLong);
  return (
    <button data-id={item.id} className={'row-item' + (selected ? ' selected' : '')} onClick={onTap} aria-pressed={selecting ? selected : undefined} {...lp}>
      {selecting && <span className={'check inline' + (selected ? ' on' : '')}>{selected && <IconCheck />}</span>}
      <span className="row-thumb">
        <Thumb id={item.thumb} />
        {item.kind === 'video' && <span className="badge play"><IconPlay /></span>}
      </span>
      <span className="row-text">
        <span className="row-name">{item.name}</span>
        <span className="row-sub">{item.playable ? itemDetail(item) : itemDetail(item) + ' · not on phone'}</span>
      </span>
      <span className="row-side">
        <span>{formatSize(item.size)}</span>
        <span>{formatDate(date)}</span>
      </span>
    </button>
  );
}
