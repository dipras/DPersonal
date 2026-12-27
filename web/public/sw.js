// Service worker: makes the app installable, starts it fast, and lets it open when the PC can't be reached.
// It caches the app shell only (the page and its scripts/styles). Never /api: media, thumbnails and anything else
// from the library is fetched from the PC every time and never stored by this worker. (Photos and videos a person
// saves "for offline" are kept by the page itself, in the browser's own storage, see offline.ts.)
const CACHE = 'dpersonal-shell-v3';
const SHELL = ['/offline.html', '/manifest.webmanifest', '/icon.svg', '/icon-192.png'];
// The page of the app: the same file for every address, so one copy serves them all.
const PAGE = '/index.html';
// How long to wait for the PC before opening the copy of the page (a phone on another network just hangs).
const PATIENCE = 4000;

self.addEventListener('install', (e) => {
  e.waitUntil(
    (async () => {
      const cache = await caches.open(CACHE);
      await cache.addAll(SHELL);
      // The page and the files it uses. They were loaded before this worker took over, so it never saw them.
      const res = await fetch(PAGE, { cache: 'no-store' });
      const html = await res.text();
      const files = [...html.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map((m) => m[1]);
      await cache.addAll(files);
      await cache.put(PAGE, new Response(html, { headers: { 'Content-Type': 'text/html; charset=utf-8' } }));
      await self.skipWaiting();
    })(),
  );
});

self.addEventListener('activate', (e) => {
  e.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

/** The page from the PC; its copy when the PC doesn't answer in time. */
async function page(req) {
  const cache = await caches.open(CACHE);
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), PATIENCE);
  try {
    const res = await fetch(req, { signal: ctl.signal });
    clearTimeout(timer);
    // Keep the newest copy (only a real page: not a redirect or an error).
    if (res.ok && (res.headers.get('Content-Type') || '').startsWith('text/html')) cache.put(PAGE, res.clone());
    return res;
  } catch {
    clearTimeout(timer);
    return (await cache.match(PAGE)) || (await cache.match('/offline.html')) || Response.error();
  }
}

self.addEventListener('fetch', (e) => {
  const req = e.request;
  const url = new URL(req.url);
  if (req.method !== 'GET' || url.origin !== self.location.origin || url.pathname.startsWith('/api/') || url.pathname === '/ca.crt') return;

  // Hashed build files never change: cache first.
  if (url.pathname.startsWith('/assets/')) {
    e.respondWith(
      caches.match(req).then(
        (hit) =>
          hit ||
          fetch(req).then((res) => {
            if (res.ok) {
              const copy = res.clone();
              caches.open(CACHE).then((c) => c.put(req, copy));
            }
            return res;
          }),
      ),
    );
    return;
  }

  // The page itself comes from the PC. When the PC can't be reached (off, other network, new address) the app
  // opens from its copy and shows what is saved on the phone, or, with nothing saved, a page that says so.
  if (req.mode === 'navigate') e.respondWith(page(req));
});
