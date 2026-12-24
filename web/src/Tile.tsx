import type { Item } from './api';
import { IconCheck, IconPlay } from './icons';
import { useLongPress } from './modal';
import Thumb from './Thumb';

export default function Tile({ item, selecting, selected, onTap, onLong }: {
  item: Item; selecting: boolean; selected: boolean; onTap: () => void; onLong: () => void;
}) {
  const lp = useLongPress(onLong);
  return (
    <button data-id={item.id} className={'tile' + (selected ? ' selected' : '')} onClick={onTap} aria-pressed={selecting ? selected : undefined} {...lp}>
      <Thumb id={item.thumb} />
      {item.kind === 'video' && <span className="badge play"><IconPlay /></span>}
      {item.kind === 'video' && item.media && <span className="badge res">{item.media.label}</span>}
      {!item.playable && <span className="badge np">not on phone</span>}
      {selecting && <span className={'check' + (selected ? ' on' : '')}>{selected && <IconCheck />}</span>}
    </button>
  );
}
