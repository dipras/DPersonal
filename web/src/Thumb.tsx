import { useEffect, useRef, useState } from 'react';
import { thumbUrl } from './api';
import { IconImage } from './icons';

/** Renders the <img> only once the tile is near the viewport (albums can hold thousands of items). */
export default function Thumb({ id, alt = '' }: { id: string | null; alt?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const el = ref.current;
    if (!el || !id || near) return;
    const io = new IntersectionObserver(
      (es) => { if (es.some((e) => e.isIntersecting)) { setNear(true); io.disconnect(); } },
      { rootMargin: '800px 0px' },
    );
    io.observe(el);
    return () => io.disconnect();
  }, [id, near]);

  return (
    <div ref={ref} className="thumb">
      {id && near && !failed ? (
        <img src={thumbUrl(id)} alt={alt} loading="lazy" decoding="async" draggable={false} onError={() => setFailed(true)} />
      ) : (
        <span className="thumb-ph"><IconImage /></span>
      )}
    </div>
  );
}
