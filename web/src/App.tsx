import { Fragment, useCallback, useEffect, useRef, useState } from 'react';
import { api, ApiError, getSpace, setAuthErrorHandler, setPrivateLockedHandler, setSpace, type Library, type Space } from './api';
import { emptyFilter, type Filter } from './filters';
import { ErrorScreen, LoginScreen, NoLibraryScreen } from './Screens';
import Home from './Home';
import AlbumView from './AlbumView';
import { ModalHost, PromptDialog, Sheet, ToastHost, closeModal, layerDepth, openModal, toast } from './modal';
import { IconLibrary, IconLock, IconMenu, IconSearch } from './icons';
import { forgetPositions } from './Video';
import { UploadButton, UploadPanel } from './UploadUI';
import { endPick, isPicking } from './picker';
import { resume as resumeUploads } from './uploadQueue';
import * as offline from './offline';
import OfflineView from './OfflineView';
import { OfflineMoreRow, OfflinePanel } from './OfflineUI';

/** 'offline': the PC can't be reached but copies are saved on this phone, so those are shown. */
type Phase = 'loading' | 'error' | 'novault' | 'login' | 'ready' | 'offline';
interface Nav { album: string | null; viewer: number | null; name?: string }
const HOME: Nav = { album: null, viewer: null };
/** The saved copies, as a screen of their own in the album slot. */
const OFFLINE = '@offline';
/** How long the start screen waits for the PC before showing what is saved on the phone. */
const REACH_MS = 4000;
const TAPS = 5, TAP_WINDOW = 3000;

export default function App() {
  const [phase, setPhase] = useState<Phase>('loading');
  const [nav, setNav] = useState<Nav>(HOME);
  const [filter, setFilter] = useState<Filter>(emptyFilter);
  const names = useRef(new Map<string, string>());
  const scrollY = useRef(0);
  const [priv, setPriv] = useState(false);
  const [space, setSpaceState] = useState<Space>('library');
  const [searching, setSearching] = useState(false);
  const taps = useRef<number[]>([]);
  const resetOnPop = useRef(false);
  const enterRef = useRef<(s: Space) => void>(() => {});
  const privRef = useRef(false);
  privRef.current = priv;

  const checkStatus = useCallback(async () => {
    try {
      const s = await api.status(REACH_MS);
      setPriv(s.authed && s.private);
      if (!(s.authed && s.private) && getSpace() === 'private') enterRef.current('library');
      setPhase(!s.library ? 'novault' : !s.authed ? 'login' : 'ready');
    } catch { setPhase((await offline.hasAny()) ? 'offline' : 'error'); }
  }, []);

  /** After a media error: maybe we were logged out. If the laptop can't be reached, stay and let the viewer retry. */
  const recheck = useCallback(async () => {
    try {
      const s = await api.status();
      if (!s.authed || !s.library) void checkStatus();
      else if (!s.private) { setPriv(false); if (getSpace() === 'private') enterRef.current('library'); }
    } catch { /* offline */ }
  }, [checkStatus]);

  // boot
  useEffect(() => {
    setAuthErrorHandler(() => setPhase('login'));
    setPrivateLockedHandler(() => {
      setPriv(false);
      if (getSpace() === 'private') enterRef.current('library');
    });
    history.scrollRestoration = 'manual'; // going back must not undo our own scrolling
    history.replaceState(HOME, '');
    void checkStatus();
    const pop = (e: PopStateEvent) => {
      if (resetOnPop.current) { resetOnPop.current = false; history.replaceState(HOME, ''); setNav(HOME); return; }
      setNav((e.state as Nav | null) ?? HOME);
    };
    window.addEventListener('popstate', pop);
    return () => { window.removeEventListener('popstate', pop); setAuthErrorHandler(null); setPrivateLockedHandler(null); };
  }, [checkStatus]);

  useEffect(() => {
    if (phase === 'ready') resumeUploads();
    offline.setReachable(phase === 'ready'); // saving for offline only runs while the PC answers
  }, [phase]);

  const registerNames = (lib: Library) => { for (const a of lib.albums) names.current.set(a.id, a.name); offline.rememberNames(lib); };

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
    setFilter(emptyFilter); setSearching(false);
    names.current.clear();
    scrollY.current = 0; window.scrollTo(0, 0);
    setNav(HOME);
    if (n > 0) { resetOnPop.current = true; history.go(-n); } else history.replaceState(HOME, '');
  };
  enterRef.current = enterSpace;

  // leaving the app while in private: show the library (recent-apps screenshot). Not for the file picker, which
  // covers the page too: switching then would send the chosen files to the library.
  useEffect(() => {
    if (space !== 'private') return;
    const vis = () => {
      if (document.visibilityState !== 'hidden') endPick();
      else if (!isPicking()) enterRef.current('library');
    };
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
        title="Master password"
        label="OK"
        password
        onClose={c.close}
        onSubmit={async (password) => {
          try {
            await api.unlock(password);
            setPriv(true);
            enterSpace('private');
          } catch (e) {
            if (e instanceof ApiError && e.code === 'rate_limited') toast(e.message);
            else if (e instanceof ApiError && e.code === 'locked') { /* login screen shows */ }
            else toast('Wrong master password.');
          }
        }}
      />
    ));
  };

  const lockPrivate = async () => {
    try { await api.lockPrivate(); } catch { /* ignore */ }
    setPriv(false); forgetPositions();
    enterSpace('library');
  };

  const openSpace = (sp: Space) => {
    if (sp !== space) { enterSpace(sp); return; }
    if (searching) { setSearching(false); setFilter({ ...filter, q: '' }); }
    if (nav.album !== null) back(); else window.scrollTo({ top: 0, behavior: 'smooth' });
  };
  const openSearch = () => { if (nav.album !== null) back(); setSearching(true); };
  /** Closing the sheet takes a history step; the screen is pushed once that has happened (as for a new album). */
  const openOffline = () => {
    window.addEventListener('popstate', () => setTimeout(() => openAlbum(OFFLINE), 0), { once: true });
    closeModal();
  };
  const openMore = () => openModal((c) => (
    <Sheet title="More" onClose={c.close}>
      <div className="sheet-scroll">
        {space === 'library' && <OfflineMoreRow open={openOffline} />}
        {priv && <button className="row" onClick={() => { void lockPrivate(); }}>Lock private</button>}
        <button className="row danger-text" onClick={() => { closeModal(); void logout(); }}>Log out</button>
      </div>
    </Sheet>
  ));

  const logout = async () => {
    try { await api.logout(); } catch { /* ignore */ }
    setSpace('library'); setSpaceState('library'); setPriv(false);
    setNav(HOME); history.replaceState(HOME, '');
    setFilter(emptyFilter); setSearching(false); forgetPositions();
    setPhase('login');
  };

  if (phase === 'loading') return <div className="center"><span className="spinner big" /></div>;
  if (phase === 'error') return <ErrorScreen onRetry={() => { setPhase('loading'); checkStatus(); }} />;
  if (phase === 'novault') return <NoLibraryScreen onRetry={() => { setPhase('loading'); checkStatus(); }} />;
  if (phase === 'login') return <LoginScreen onLoggedIn={() => { setPhase('loading'); checkStatus(); }} />;
  if (phase === 'offline') {
    return (
      <>
        <OfflineView standalone viewerIndex={nav.viewer} openViewer={openViewer} closeViewer={back} back={back}
          retry={() => { setPhase('loading'); void checkStatus(); }} />
        <ModalHost />
        <ToastHost />
      </>
    );
  }

  const albumName = nav.album === 'unsorted' ? 'Unsorted' : (nav.album && names.current.get(nav.album)) || 'Album';

  const dest: string | null = nav.album === null || nav.album === 'unsorted' || nav.album === OFFLINE ? null : nav.album;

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
          searching={searching}
          readOnly={!priv}
          space={space}
          onTitleTap={titleTap}
          onMediaError={recheck}
          registerNames={registerNames}
        />
      </div>
      {nav.album === OFFLINE && (
        <OfflineView viewerIndex={nav.viewer} openViewer={openViewer} closeViewer={back} back={back} />
      )}
      {nav.album !== null && nav.album !== OFFLINE && (
        <AlbumView
          albumId={nav.album}
          name={albumName}
          readOnly={!priv}
          viewerIndex={nav.viewer}
          back={back}
          openViewer={openViewer}
          closeViewer={back}
          onMediaError={recheck}
          registerNames={registerNames}
        />
      )}
      </Fragment>
      {nav.viewer === null && (
        <nav className="tabs">
          <Tab label="Library" on={space === 'library' && !searching} onClick={() => openSpace('library')}><IconLibrary /></Tab>
          {priv && <Tab label="Private" on={space === 'private' && !searching} onClick={() => openSpace('private')}><IconLock /></Tab>}
          {priv && <UploadButton album={dest} onAlbumCreated={(id, name) => { names.current.set(id, name); openAlbum(id); }} />}
          <Tab label="Search" on={searching} onClick={openSearch}><IconSearch /></Tab>
          <Tab label="More" on={false} onClick={openMore}><IconMenu /></Tab>
        </nav>
      )}
      <UploadPanel />
      <OfflinePanel />
      <ModalHost />
      <ToastHost />
    </>
  );
}

function Tab({ label, on, onClick, children }: { label: string; on: boolean; onClick: () => void; children: React.ReactNode }) {
  return <button className={'tab' + (on ? ' on' : '')} aria-current={on ? 'page' : undefined} onClick={onClick}>{children}{label}</button>;
}
