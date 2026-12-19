import { useEffect } from 'react';
import { Center, Loader } from '@mantine/core';
import { Redirect, Route, Switch, useLocation, useSearch } from 'wouter';
import { runFrame, useDaw } from './state/store';
import { stepMeters } from './lib/meters';
import { loadSession, loginPath } from './state/session';
import { initMidi } from './state/midi';
import { SignIn, safeNext } from './components/account/SignIn';
import { ProjectsHome } from './components/projects/ProjectsHome';
import { LibraryPage } from './components/library/LibraryPage';
import { Editor, NotFound } from './components/editor/Editor';

export { MOBILE_QUERY } from './components/editor/Editor';

let started = false;
/** The frame loop: meters, then every view that draws per frame. Runs for the app's lifetime. */
function startFrames() {
  if (started) return; started = true;
  const frame = (now: number) => { stepMeters(now); runFrame(now); requestAnimationFrame(frame); };
  requestAnimationFrame(frame);
}

function Loading() { return <Center h="100dvh"><Loader color="accent" type="bars" size="sm" /></Center>; }

function LoginRoute() {
  const me = useDaw((s) => s.me);
  const search = useSearch();
  return me ? <Redirect to={safeNext(new URLSearchParams(search).get('next'))} replace /> : <SignIn />;
}

/** Pages: sign-in, projects, library, and the editor of one project. Signed-out visitors go to sign-in. */
export function App() {
  const me = useDaw((s) => s.me);
  const [loc] = useLocation();
  useEffect(() => { loadSession(); startFrames(); initMidi(); }, []);
  if (me === undefined) return <Loading />;
  if (me === null && !loc.startsWith('/login')) {
    // a failed Google sign-in comes back as ?auth_error=<reason>: the sign-in page explains it
    const q = new URLSearchParams(location.search), failed = q.get('auth_error');
    q.delete('auth_error');
    const back = loc + (q.toString() ? `?${q}` : '');
    const to = loginPath(back);
    return <Redirect to={failed ? `${to}${to.includes('?') ? '&' : '?'}error=${encodeURIComponent(failed)}` : to} replace />;
  }
  return (
    <Switch>
      <Route path="/login"><LoginRoute /></Route>
      <Route path="/"><ProjectsHome /></Route>
      <Route path="/library"><LibraryPage /></Route>
      <Route path="/p/:pid">{(p) => <Editor key={p.pid} pid={p.pid} />}</Route>
      <Route><NotFound what="page" /></Route>
    </Switch>
  );
}
