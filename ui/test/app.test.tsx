// The app shell: who may see what, routing between pages, and opening and leaving projects.
import docsPage from '../docs/api/index.html?raw';
import { describe, expect, test } from 'vitest';
import { page } from 'vitest/browser';
import { App } from '../src/App';
import { get, set } from '../src/state/store';
import { levels, pushMeters } from '../src/lib/meters';
import { closeProject, loginPath, openProject, ago } from '../src/state/session';
import { authErrorText, safeNext } from '../src/components/account/SignIn';
import { renderUI, tick, until } from './render';
import { PID, server, SONG } from './server';
import { realFetch } from './setup';

const go = (path: string) => history.replaceState(null, '', path);
const text = () => document.body.textContent || '';
const button = (label: string) => until(() => [...document.querySelectorAll<HTMLElement>('button, a, [role="link"]')].find((b) => b.getAttribute('aria-label') === label || b.textContent?.trim() === label));

describe('signing in', () => {
  test('a signed-out visitor is sent to sign in, and comes back afterwards', async () => {
    server.signedIn = false;
    go('/p/p1?tab=mixer');
    await renderUI(<App />);
    await until(() => location.pathname === '/login');
    expect(location.search).toBe('?next=' + encodeURIComponent('/p/p1?tab=mixer'));
    const google = await button('Continue with Google');
    expect(google.getAttribute('href')).toBe('/auth/google/login?next=' + encodeURIComponent('/p/p1?tab=mixer'));
    const ref = [...document.querySelectorAll('a')].find((a) => a.textContent === 'API reference')!;
    expect(ref.getAttribute('href')).toBe('/docs/api/'); expect(ref.target).toBe('_blank');
    expect(text()).toContain('Make music together');
  });
  test('without Google configured the page says sign-in is not set up', async () => {
    server.signedIn = false; server.authConfig = { google: false };
    go('/login');
    await renderUI(<App />);
    await until(() => text().includes('Sign-in is not configured on this server'));
    expect(text()).not.toContain('Continue with Google');
  });
  test('a failed Google sign-in comes back as ?auth_error=: explained once, then out of the address', async () => {
    server.signedIn = false;
    go('/?auth_error=state&tab=x');
    await renderUI(<App />);
    await until(() => text().includes('The sign-in took too long or was started in another tab'));
    expect(location.pathname).toBe('/login');
    expect(new URLSearchParams(location.search).get('error')).toBeNull();
    expect(new URLSearchParams(location.search).get('next')).toBe('/?tab=x');
  });
  test('each failure reason reads as a sentence', () => {
    expect(authErrorText('cancelled')).toBe('You cancelled signing in with Google.');
    expect(authErrorText('access_denied')).toBe('You cancelled signing in with Google.');
    expect(authErrorText('code')).toContain('Google did not confirm');
    expect(authErrorText('unverified')).toContain('not verified');
    expect(authErrorText('weird')).toBe('Signing in did not complete (weird). Please try again.');
  });
  test('a failure on a page without other parameters', async () => {
    server.signedIn = false;
    go('/library?auth_error=cancelled');
    await renderUI(<App />);
    await until(() => text().includes('You cancelled signing in with Google.'));
    expect(location.search).toBe('?next=%2Flibrary');
  });
  test('someone already signed in goes on to where they were headed', async () => {
    go('/login?next=%2Flibrary');
    await renderUI(<App />);
    await until(() => location.pathname === '/library');
    await until(() => text().includes('Your sounds'));
  });
  test('next only leads to paths on this server', () => {
    expect(safeNext('/p/x')).toBe('/p/x');
    for (const bad of [null, 'https://evil.example', '//evil.example', '/login?next=/x']) expect(safeNext(bad)).toBe('/');
    expect(loginPath('/')).toBe('/login');
    expect(loginPath('/login?next=/x')).toBe('/login');
    expect(loginPath('/library')).toBe('/login?next=%2Flibrary');
  });
  test('an unreachable server counts as signed out with no sign-in', async () => {
    const fake = globalThis.fetch;
    globalThis.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
      const u = input instanceof Request ? input.url : String(input);
      if (u.includes('/auth/config') || u.includes('/api/me')) throw new TypeError('network down');
      return fake(input, init);
    };
    go('/');
    await renderUI(<App />);
    await until(() => location.pathname === '/login');
    await until(() => text().includes('Sign-in is not configured'));
  });
});

describe('pages and the editor', () => {
  test('projects, then a project, then back: the editor connects and lets go', async () => {
    go('/');
    await renderUI(<App />);
    await until(() => text().includes('Night Drive'));
    (await button('Open Test Song')).click();
    await until(() => location.pathname === `/p/${PID}`);
    await until(() => get().connected && get().project);
    expect(new URL(server.ws.url).pathname).toBe(`${SONG}/ws`);
    expect(document.title).toBe('Test Song — Web DAW');
    // the frame loop runs the meters
    pushMeters({ bass: [1, 1] });
    await until(() => levels.bass && levels.bass.db[0] < -1);
    const ws = server.ws;
    (await button('Web DAW — your projects')).click();
    await until(() => location.pathname === '/');
    expect(ws.readyState).toBe(3);
    expect(get()).toMatchObject({ pid: null, project: null, connected: false });
  });
  test('switching straight from one project to another connects to the new one', async () => {
    go(`/p/${PID}`);
    await renderUI(<App />);
    await until(() => get().connected);
    history.pushState(null, '', '/p/p2'); dispatchEvent(new PopStateEvent('popstate'));
    await until(() => get().pid === 'p2' && get().connected);
    expect(new URL(server.ws.url).pathname).toBe('/api/projects/p2/ws');
  });
  test('a project that does not exist, or a page that does not, says so with the way back', async () => {
    go('/p/nope');
    const r = await renderUI(<App />);
    await until(() => text().includes('This project cannot be opened'));
    expect(text()).toContain('you are not one of its contributors');
    (await button('Back to your projects')).click();
    await until(() => location.pathname === '/');
    await r.unmount();
    go('/somewhere');
    await renderUI(<App />);
    await until(() => text().includes('Nothing here'));
  });
  test('another failure while opening shows its message', async () => {
    server.failures['/api/devices'] = [500, 'registry exploded'];
    go(`/p/${PID}`);
    await renderUI(<App />);
    await until(() => text().includes('registry exploded'));
  });
  test('the library page', async () => {
    go('/library');
    await renderUI(<App />);
    await until(() => text().includes('Kick 808'));
    expect(document.title).toBe('Library — Web DAW');
  });
  test('a narrow screen gets the phone layout', async () => {
    await page.viewport(390, 844);
    go(`/p/${PID}`);
    await renderUI(<App />);
    await until(() => get().connected && get().mobile);
    expect(get().headerW).toBe(84);
    expect(document.querySelector('.mobile-nav')).not.toBeNull();
    set({ commentsOpen: true });
    await until(() => document.querySelector('.mantine-Drawer-content'));
    await page.viewport(1400, 900);
  });
});

describe('opening projects', () => {
  test('a slow open that is overtaken by another does not win', async () => {
    const first = openProject(PID);
    const second = openProject('p2');
    await Promise.all([first, second]);
    expect(get().pid).toBe('p2');
    expect(get().info!.name).toBe('Night Drive');
    closeProject(); closeProject();
    expect(get().pid).toBeNull();
  });
  test('a project closed while it loads stays closed', async () => {
    const p = openProject(PID);
    await tick();
    closeProject();
    await p;
    expect(get().project).toBeNull();
    expect(get().connected).toBe(false);
  });
  test('when the registry fails it is asked for again next time', async () => {
    server.failures['/api/devices'] = [500, 'later'];
    await expect(openProject(PID)).rejects.toThrow('later');
    closeProject();
    await openProject(PID);
    expect(get().registry).not.toBeNull();
    closeProject();
  });
  test('relative times', () => {
    const now = 1_800_000_000;
    expect(ago(now - 10, now)).toBe('just now');
    expect(ago(now - 600, now)).toBe('10 min ago');
    expect(ago(now - 3 * 3600, now)).toBe('3 h ago');
    expect(ago(now - 4 * 86400, now)).toBe('4 d ago');
    expect(ago(now - 90 * 86400, now)).toMatch(/\d{4}/);
  });
});

describe('API reference', () => {
  test('is a page of its own, running the Redoc bundle shipped with the app on the served spec', async () => {
    const html = await (await realFetch('/docs/api/index.html')).text();
    expect(html).toContain('<title>Web DAW API reference</title>');
    // the page's own script (the dev server moves inline module scripts into separate files, so
    // read the source): Redoc 3's bundle is an ES module the page imports, then calls its `init`
    expect(docsPage).toContain('<script type="module">');
    expect(docsPage).toContain("'/docs/api/redoc.standalone.js'");
    expect(docsPage).toContain("init('/openapi.json'");
    // images from this server only (Redoc would fetch its badge from a CDN)
    expect(docsPage).toContain(`img-src 'self'`);
    expect(html).toContain('href="/"');
    const js = await realFetch('/docs/api/redoc.standalone.js');
    expect(js.ok).toBe(true);
    expect(js.headers.get('content-type')).toContain('javascript');
    expect((await js.text()).length).toBeGreaterThan(100_000);
    // and it really is what the page expects: a module exporting init (not a global `Redoc`)
    const bundle = '/docs/api/redoc.standalone.js'; // a variable: loaded by the browser, not resolved by Vite
    const redoc = await import(/* @vite-ignore */ bundle);
    expect(typeof redoc.init).toBe('function');
  });
});
