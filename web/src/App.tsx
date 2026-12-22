import { Fragment, useCallback, useEffect, useRef, useState } from 'react';
import { api, ApiError, getSpace, setAuthErrorHandler, setPrivateLockedHandler, setSpace, type Library, type Space } from './api';
import { emptyFilter, type Filter } from './filters';
import { ErrorScreen, LoginScreen, NoLibraryScreen } from './Screens';
import Home from './Home';
import AlbumView from './AlbumView';
import { ModalHost, PromptDialog, ToastHost, layerDepth, openModal, toast } from './modal';
import { UploadFab, UploadPanel } from './UploadUI';
import { resume as resumeUploads } from './uploadQueue';

type Phase = 'loading' | 'error' | 'novault' | 'login' | 'ready';
interface Nav { album: string | null; viewer: number | null; name?: string }
const HOME: Nav = { album: null, viewer: null };
const TAPS = 5, TAP_WINDOW = 3000;

export default function App() {
  const [phase, setPhase] = useState<Phase>('loading');
  const [nav, setNav] = useState<Nav>(HOME);
  const [filter, setFilter] = useState<Filter>(emptyFilter);
  const names = useRef(new Map<string, string>());
  const scrollY = useRef(0);
  const [priv, setPriv] = useState(false);
  const [space, setSpaceState] = useState<Space>('library');
  const taps = useRef<number[]>([]);
  const resetOnPop = useRef(false);
  const enterRef = useRef<(s: Space) => void>(() => {});
  const privRef = useRef(false);
  privRef.current = priv;

  const checkStatus = useCallback(async () => {
    try {
      const s = await api.status();
      setPriv(s.authed && s.private);
      if (!(s.authed && s.private) && getSpace() === 'private') enterRef.current('library');
      setPhase(!s.library ? 'novault' : !s.authed ? 'login' : 'ready');
    } catch { setPhase('error'); }
  }, []);

  // boot
  useEffect(() => {
    setAuthErrorHandler(() => setPhase('login'));
    setPrivateLockedHandler(() => {
      if (getSpace() !== 'private') return;
      setPriv(false);
      enterRef.current('library');
    });
    history.replaceState(HOME, '');
    void checkStatus();
    const pop = (e: PopStateEvent) => {
      if (resetOnPop.current) { resetOnPop.current = false; history.replaceState(HOME, ''); setNav(HOME); return; }
      setNav((e.state as Nav | null) ?? HOME);
    };
    window.addEventListener('popstate', pop);
    return () => { window.removeEventListener('popstate', pop); setAuthErrorHandler(null); setPrivateLockedHandler(null); };
  }, [checkStatus]);

  useEffect(() => { if (phase === 'ready') resumeUploads(); }, [phase]);

  // restore home scroll when coming back
  useEffect(() => {
    if (nav.album === null && phase === 'ready') window.scrollTo(0, scrollY.current);
  }, [nav.album, phase]);

  const push = (n: Nav) => { history.pushState(n, ''); setNav(n); };
  const openAlbum = (id: string) => { scrollY.current = window.scrollY; window.scrollTo(0, 0); push({ album: id, viewer: null }); };
  const openViewer = (i: number) => push({ ...nav, viewer: i });
  const back = () => history.back();

  // Switch space: nav, filter and all loaded data start over (the keyed subtree below remounts).
  const enterSpace = (sp: Space) => {
    const n = layerDepth();
    setSpace(sp); setSpaceState(sp);
    setFilter(emptyFilter);
    names.current.clear();
    scrollY.current = 0; window.scrollTo(0, 0);
    setNav(HOME);
    if (n > 0) { resetOnPop.current = true; history.go(-n); } else history.replaceState(HOME, '');
  };
  enterRef.current = enterSpace;

  // leaving the app while in private: show the library (recent-apps screenshot)
  useEffect(() => {
    if (space !== 'private') return;
    const vis = () => { if (document.visibilityState === 'hidden') enterRef.current('library'); };
    document.addEventListener('visibilitychange', vis);
    return () => document.removeEventListener('visibilitychange', vis);
  }, [space]);

  const titleTap = () => {
    const now = Date.now();
    taps.current = [...taps.current.filter((t) => now - t < TAP_WINDOW), now];
    if (taps.current.length < TAPS) return;
    taps.current = [];
    if (privRef.current) { enterSpace('private'); return; }
    openModal((c) => (
      <PromptDialog
        title="Code"
        label="OK"
        password
        onClose={c.close}
        onSubmit={async (code) => {
          try {
            await api.unlock(code);
            setPriv(true);
            enterSpace('private');
          } catch (e) {
            if (e instanceof ApiError && e.code === 'rate_limited') toast(e.message);
            else if (e instanceof ApiError && e.code === 'locked') { /* login screen shows */ }
            else toast('Wrong code.');
          }
        }}
      />
    ));
  };

  const lockPrivate = async () => {
    try { await api.lockPrivate(); } catch { /* ignore */ }
    setPriv(false);
    enterSpace('library');
  };

  const logout = async () => {
    try { await api.logout(); } catch { /* ignore */ }
    setSpace('library'); setSpaceState('library'); setPriv(false);
    setNav(HOME); history.replaceState(HOME, '');
    setFilter(emptyFilter);
    setPhase('login');
  };

  if (phase === 'loading') return <div className="center"><span className="spinner big" /></div>;
  if (phase === 'error') return <ErrorScreen onRetry={() => { setPhase('loading'); checkStatus(); }} />;
  if (phase === 'novault') return <NoLibraryScreen onRetry={() => { setPhase('loading'); checkStatus(); }} />;
  if (phase === 'login') return <LoginScreen onLoggedIn={() => { setPhase('loading'); checkStatus(); }} />;

  const albumName = nav.album === 'unsorted' ? 'Unsorted' : (nav.album && names.current.get(nav.album)) || 'Album';

  const dest: string | null = nav.album === null || nav.album === 'unsorted' ? null : nav.album;

  return (
    <>
      <Fragment key={space}>
      <div hidden={nav.album !== null}>
        <Home
          active={nav.album === null}
          filter={filter}
          setFilter={setFilter}
          viewerIndex={nav.album === null ? nav.viewer : null}
          openAlbum={(id) => openAlbum(id)}
          openViewer={openViewer}
          closeViewer={back}
          onLogout={logout}
          readOnly={!priv}
          space={space}
          onTitleTap={titleTap}
          onSpace={(sp) => { if (sp !== space) enterSpace(sp); }}
          onLockPrivate={lockPrivate}
          onMediaError={checkStatus}
          registerNames={(lib: Library) => { for (const a of lib.albums) names.current.set(a.id, a.name); }}
        />
      </div>
      {nav.album !== null && (
        <AlbumView
          albumId={nav.album}
          name={albumName}
          readOnly={!priv}
          viewerIndex={nav.viewer}
          back={back}
          openViewer={openViewer}
          closeViewer={back}
          onMediaError={checkStatus}
          registerNames={(lib: Library) => { for (const a of lib.albums) names.current.set(a.id, a.name); }}
        />
      )}
      {nav.viewer === null && (
        <UploadFab
          album={dest}
          readOnly={!priv}
          onAlbumCreated={(id, name) => { names.current.set(id, name); openAlbum(id); }}
        />
      )}
      </Fragment>
      <UploadPanel />
      <ModalHost />
      <ToastHost />
    </>
  );
}
