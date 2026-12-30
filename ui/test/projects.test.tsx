// The projects home and the contributors dialog.
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { page, userEvent } from 'vitest/browser';
import { Router } from 'wouter';
import { ProjectsHome } from '../src/components/projects/ProjectsHome';
import { ContributorsModal } from '../src/components/projects/ContributorsModal';
import { get, set } from '../src/state/store';
import { renderUI, until } from './render';
import { BOB, ME, PID, server } from './server';

const text = () => document.body.textContent || '';
const btn = (label: string | RegExp, root: ParentNode = document) => until(() => [...root.querySelectorAll<HTMLElement>('button, a, [role="menuitem"], [role="link"]')]
  .find((b) => (typeof label === 'string' ? b.getAttribute('aria-label') === label || b.textContent?.trim() === label : label.test(b.getAttribute('aria-label') || b.textContent || ''))));
const modal = () => until(() => document.querySelector<HTMLElement>('.mantine-Modal-content'));
const modalGone = () => until(() => !document.querySelector('.mantine-Modal-content'));
const notes = () => [...document.querySelectorAll('.mantine-Notification-root')].map((n) => n.textContent || '');

beforeEach(() => { set({ me: ME, authConfig: { google: true } }); history.replaceState(null, '', '/'); });

describe('projects home', () => {
  test('lists projects with role, owner, figures and when they changed', async () => {
    await renderUI(<ProjectsHome />);
    await until(() => text().includes('Night Drive'));
    expect(text()).toContain('120 BPM · 8 bars · 8 tracks');
    expect(text()).toContain('Edited 3 h ago');
    expect(text()).toContain('3 contributors');
    // the grid starts with the new-project tile; projects shared with you say so on their cover
    expect(document.querySelector('.pgrid > .pcard-new')).not.toBeNull();
    const cards = [...document.querySelectorAll('.pcard:not(.pcard-new)')];
    expect(cards[0].textContent).not.toContain('Shared with you'); expect(cards[1].textContent).toContain('Shared with you');
    expect(cards[0].querySelector('svg')).not.toBeNull(); // its cover
    expect(document.title).toBe('Projects — Web DAW');
  });
  test('on a phone the project list scrolls to the last card under a sticky top bar', async () => {
    const { innerWidth, innerHeight } = window;
    await page.viewport(375, 667);
    try {
      await renderUI(<div style={{ width: '100vw' }}><ProjectsHome /></div>);
      const last = await until(() => document.querySelector('.pcard[role="link"]:last-child'));
      const list = document.querySelector<HTMLElement>('.page')!;
      const bar = document.querySelector('.topbar')!;
      const top = bar.getBoundingClientRect().top;
      expect(last.getBoundingClientRect().bottom).toBeGreaterThan(window.innerHeight);
      expect(getComputedStyle(list).overflowY).toBe('auto');
      list.scrollTop = list.scrollHeight;
      expect(last.getBoundingClientRect().bottom).toBeLessThanOrEqual(window.innerHeight);
      expect(bar.getBoundingClientRect().top).toBe(top);
    } finally { await page.viewport(innerWidth, innerHeight); }
  });
  test('a card opens its project, by click or by Enter', async () => {
    await renderUI(<ProjectsHome />);
    (await btn('Open Night Drive')).click();
    expect(location.pathname).toBe('/p/p2');
    history.replaceState(null, '', '/');
    (await btn('Open Test Song')).dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    expect(location.pathname).toBe(`/p/${PID}`);
    history.replaceState(null, '', '/');
    (await btn('More for Test Song')).click();
    (await btn('Open')).click();
    expect(location.pathname).toBe(`/p/${PID}`);
  });
  test('new project: named, created, opened', async () => {
    await renderUI(<ProjectsHome />);
    (await btn('New project')).click();
    const input = (await modal()).querySelector('input')!;
    await userEvent.fill(input, 'Sunrise');
    (await btn('Create and open')).click();
    await until(() => location.pathname.startsWith('/p/p1') && location.pathname !== `/p/${PID}`);
    expect(server.projects[0].name).toBe('Sunrise');
  });
  test('new project that fails, and cancelling', async () => {
    await renderUI(<ProjectsHome />);
    await until(() => text().includes('Night Drive'));
    server.failures['/api/projects'] = [400, 'name taken'];
    (await btn('New project')).click();
    await userEvent.fill((await modal()).querySelector('input')!, 'X');
    (await btn('Create and open')).click();
    await until(() => notes().some((t) => t.includes('name taken')));
    (await btn('Cancel')).click(); await modalGone();
  });
  test('the owner renames; an editor leaves', async () => {
    await renderUI(<ProjectsHome />);
    (await btn('More for Test Song')).click();
    await until(() => document.querySelectorAll('[role="menuitem"]').length === 4);
    expect([...document.querySelectorAll('[role="menuitem"]')].map((m) => m.textContent)).toEqual(['Open', 'Rename…', 'Contributors…', 'Delete…']);
    (await btn('Rename…')).click();
    const input = (await modal()).querySelector('input')!;
    input.focus(); document.execCommand('selectAll'); document.execCommand('insertText', false, 'Renamed');
    input.form!.requestSubmit();
    await until(() => text().includes('Renamed'));
    await modalGone();
    (await btn('More for Night Drive')).click();
    await until(() => document.querySelectorAll('[role="menuitem"]').length === 3);
    expect([...document.querySelectorAll('[role="menuitem"]')].map((m) => m.textContent)).toEqual(['Open', 'Contributors…', 'Leave project']);
    (await btn('Leave project')).click();
    (await until(() => [...document.querySelectorAll<HTMLElement>('.mantine-Modal-content button')].find((b) => b.textContent === 'Leave'))).click();
    await until(() => !document.querySelector('[aria-label="Open Night Drive"]'));
    await until(() => notes().some((t) => t.includes('You left “Night Drive”')));
  });
  test('renaming to the same name changes nothing; a refused rename or leave is reported', async () => {
    await renderUI(<ProjectsHome />);
    (await btn('More for Test Song')).click(); (await btn('Rename…')).click();
    (await modal()).querySelector('input')!.form!.requestSubmit();
    await modalGone();
    expect(server.calls.filter((c) => c.method === 'PATCH')).toHaveLength(0);
    server.failures[`/api/projects/${PID}`] = [403, 'no renaming today'];
    (await btn('More for Test Song')).click(); (await btn('Rename…')).click();
    const input = (await modal()).querySelector('input')!;
    input.focus(); document.execCommand('selectAll'); document.execCommand('insertText', false, 'Other');
    input.form!.requestSubmit();
    await until(() => notes().some((t) => t.includes('no renaming today')));
    await modalGone();
    server.failures['/api/projects/p2/members'] = [500, 'cannot leave'];
    (await btn('More for Night Drive')).click(); (await btn('Leave project')).click();
    (await until(() => [...document.querySelectorAll<HTMLElement>('.mantine-Modal-content button')].find((b) => b.textContent === 'Leave'))).click();
    await until(() => notes().some((t) => t.includes('cannot leave')));
  });
  test('delete is confirmed by typing the name', async () => {
    await renderUI(<ProjectsHome />);
    (await btn('More for Test Song')).click(); (await btn('Delete…')).click();
    const m = await modal();
    const del = [...m.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent === 'Delete project')!;
    expect(del.disabled).toBe(true);
    await userEvent.fill(m.querySelector('input')!, 'Test Song');
    expect(del.disabled).toBe(false);
    del.click();
    await until(() => !document.querySelector('[aria-label="Open Test Song"]'));
    await until(() => notes().some((t) => t.includes('Deleted “Test Song”')));
  });
  test('a refused delete is reported; cancel closes', async () => {
    await renderUI(<ProjectsHome />);
    (await btn('More for Test Song')).click(); (await btn('Delete…')).click();
    const m = await modal();
    await userEvent.fill(m.querySelector('input')!, 'Test Song');
    server.failures[`/api/projects/${PID}`] = [403, 'not yours'];
    m.querySelector('form')!.requestSubmit();
    await until(() => notes().some((t) => t.includes('not yours')));
    (await btn('Cancel')).click(); await modalGone();
  });
  test('an empty list invites the first project; a failed load says why', async () => {
    server.projects = [];
    const r = await renderUI(<ProjectsHome />);
    await until(() => text().includes('Your songs will live here.'));
    expect(document.querySelector('.pcard-new')).not.toBeNull();
    await r.unmount();
    server.failures['/api/projects'] = [500, 'database offline'];
    await renderUI(<ProjectsHome />);
    await until(() => text().includes('database offline'));
  });
  test('with many projects, a search box filters by name or owner', async () => {
    for (let i = 0; i < 6; i++) server.projects.push({ ...server.projects[0], id: 'x' + i, name: `Sketch ${i}` });
    await renderUI(<ProjectsHome />);
    const search = await until(() => document.querySelector<HTMLInputElement>('[aria-label="Search projects"]'));
    await userEvent.fill(search, 'bob');
    await until(() => document.querySelectorAll('.pcard').length === 1);
    await userEvent.fill(search, 'zzz');
    await until(() => text().includes('No project matches “zzz”'));
  });
  test('Contributors… opens the dialog', async () => {
    await renderUI(<ProjectsHome />);
    (await btn('More for Test Song')).click(); (await btn('Contributors…')).click();
    await until(() => text().includes('Contributors · Test Song'));
    expect(get().sharing).toBe(PID);
  });
});

describe('contributors', () => {
  const open = async (pid = PID) => { set({ sharing: pid }); await renderUI(<Router><ContributorsModal pid={pid} /></Router>); await until(() => text().includes('Agent token')); };
  test('the owner sees everyone, invites by email, and is told who joins how', async () => {
    await open();
    expect(text()).toContain('Contributors · Test Song');
    expect(text()).toContain('Ada Lovelace (you)');
    expect(text()).toContain('Invited · carol@example.com');
    const email = document.querySelector<HTMLInputElement>('input[inputmode="email"]')!;
    await userEvent.fill(email, 'not an email');
    (await btn('Add')).click();
    await until(() => text().includes('That does not look like an email address.'));
    await userEvent.fill(email, 'dave@example.com');
    (await btn('Add')).click();
    await until(() => text().includes('Invited · dave@example.com'));
    await until(() => notes().some((t) => t.includes('Invited dave@example.com')));
    server.members[PID] = server.members[PID].filter((m) => m.id !== BOB.id);
    await userEvent.fill(email, BOB.email);
    (await btn('Add')).click();
    await until(() => notes().some((t) => t.includes('Bob Moog can now work on this project')));
    await userEvent.fill(email, BOB.email);
    (await btn('Add')).click();
    await until(() => text().includes('already a contributor'));
  });
  test('the owner changes roles; handing over asks first', async () => {
    await open();
    const role = await until(() => document.querySelector<HTMLSelectElement>('[aria-label="Role of bob@example.com"]'));
    role.value = 'owner'; role.dispatchEvent(new Event('change', { bubbles: true }));
    (await btn('Cancel')).click();
    expect(server.members[PID].find((m) => m.id === BOB.id)!.role).toBe('editor');
    role.value = 'owner'; role.dispatchEvent(new Event('change', { bubbles: true }));
    (await btn('Make owner')).click();
    await until(() => server.members[PID].find((m) => m.id === BOB.id)!.role === 'owner');
    await until(() => !document.querySelector('[aria-label="Role of bob@example.com"]'));
    expect(text()).toContain('Only the owner can add or remove contributors.');
  });
  test('choosing the same role does nothing; a refused change is reported and the list reloaded', async () => {
    await open();
    const r = await until(() => document.querySelector<HTMLSelectElement>('[aria-label="Role of bob@example.com"]'));
    r.value = 'editor'; r.dispatchEvent(new Event('change', { bubbles: true }));
    expect(server.calls.filter((c) => c.method === 'PATCH')).toHaveLength(0);
    server.failures[`/api/projects/${PID}/members/${BOB.id}`] = [500, 'not now'];
    r.value = 'owner'; r.dispatchEvent(new Event('change', { bubbles: true }));
    (await btn('Make owner')).click();
    await until(() => notes().some((t) => t.includes('not now')));
    expect(server.members[PID].find((m) => m.id === BOB.id)!.role).toBe('editor');
  });
  test('the owner removes a contributor (after asking) and cancels an invitation (at once)', async () => {
    await open();
    (await btn('Cancel the invitation of carol@example.com')).click();
    await until(() => !text().includes('carol@example.com'));
    (await btn('Remove bob@example.com')).click();
    (await until(() => [...document.querySelectorAll<HTMLElement>('button')].find((b) => b.textContent === 'Remove'))).click();
    await until(() => !text().includes('bob@example.com'));
  });
  test('the agent token: copy, and the owner replaces it', async () => {
    const write = vi.fn(async () => {}); Object.defineProperty(navigator, 'clipboard', { value: { writeText: write }, configurable: true });
    await open();
    const field = await until(() => document.querySelector<HTMLInputElement>('input[aria-label="Agent token"]'));
    await until(() => field.value === 'agent-token-1');
    (await btn('Copy the agent token')).click();
    await until(() => write.mock.calls.length === 1);
    (await btn('Replace the agent token')).click();
    (await btn('Replace')).click();
    await until(() => field.value !== 'agent-token-1' && field.value.startsWith('agent-token-'));
    server.failures[`/api/projects/${PID}/agent-token`] = [500, 'vault closed'];
    (await btn('Replace the agent token')).click();
    (await btn('Replace')).click();
    await until(() => notes().some((t) => t.includes('vault closed')));
  });
  test('an editor sees the list read-only and can leave', async () => {
    await open('p2');
    expect(document.querySelector('input[inputmode="email"]')).toBeNull();
    expect(document.querySelector('select')).toBeNull();
    expect(document.querySelector('[aria-label="Replace the agent token"]')).toBeNull();
    (await btn('Leave project')).click();
    (await until(() => [...document.querySelectorAll<HTMLElement>('button')].find((b) => b.textContent === 'Leave'))).click();
    await until(() => get().sharing === null);
    expect(server.members.p2.some((m) => m.id === ME.id)).toBe(false);
  });
  test('leaving the project open in the editor goes back to the projects', async () => {
    set({ pid: 'p2' });
    history.replaceState(null, '', '/p/p2');
    await open('p2');
    (await btn('Leave project')).click();
    (await until(() => [...document.querySelectorAll<HTMLElement>('button')].find((b) => b.textContent === 'Leave'))).click();
    await until(() => location.pathname === '/');
  });
  test('failures: the list, the token and leaving', async () => {
    server.failures['/api/projects/p2/members'] = [500, 'members unavailable'];
    server.failures['/api/projects/p2/agent-token'] = [500, 'token unavailable'];
    set({ sharing: 'p2' });
    await renderUI(<Router><ContributorsModal pid="p2" /></Router>);
    await until(() => text().includes('members unavailable'));
  });
  test('a refused leave is reported; closing the dialog clears it', async () => {
    await open('p2');
    server.failures['/api/projects/p2/members/u1'] = [500, 'stay'];
    (await btn('Leave project')).click();
    (await until(() => [...document.querySelectorAll<HTMLElement>('button')].find((b) => b.textContent === 'Leave'))).click();
    await until(() => notes().some((t) => t.includes('stay')));
    await until(() => document.querySelectorAll('.mantine-Modal-content').length === 1);
    (document.querySelector('.mantine-Modal-close') as HTMLElement).click();
    await until(() => get().sharing === null);
  });
  test('the project open in the editor refreshes its details and members after a change', async () => {
    set({ pid: PID, members: [] });
    await open();
    await until(() => get().members.length === 3);
    (await btn('Cancel the invitation of carol@example.com')).click();
    await until(() => get().members.length === 2 && get().info?.id === PID);
  });
  test('the agent token cannot be read', async () => {
    server.failures[`/api/projects/${PID}/agent-token`] = [403, 'token hidden'];
    set({ sharing: PID });
    await renderUI(<Router><ContributorsModal pid={PID} /></Router>);
    await until(() => text().includes('token hidden'));
  });
});
