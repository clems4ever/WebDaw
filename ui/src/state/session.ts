// Who is signed in, their projects and sample library, and opening a project in the editor.
import { navigate } from 'wouter/use-browser-location';
import { binary, client, ok, setUnauthorisedHandler, type AuthConfig, type Member, type ProjectInfo, type Role, type Sample, type User } from '../api/client';
import type { Registry } from '../lib/types';
import { resetMeters } from '../lib/meters';
import { get, live, set } from './store';
import { audioOff, closeMix, connect, disconnect, fetchComments, fetchProject, stopRecord } from './actions';

/** The sign-in page, coming back to `next` afterwards. */
export const loginPath = (next = location.pathname + location.search) => (next && next !== '/' && !next.startsWith('/login') ? `/login?next=${encodeURIComponent(next)}` : '/login');

setUnauthorisedHandler(() => {
  if (get().me === null && location.pathname.startsWith('/login')) return;
  set({ me: null });
  if (!location.pathname.startsWith('/login')) navigate(loginPath(), { replace: true });
});

// ----------------------------------------------------------------- session
/** What this server offers for signing in, and who is signed in (null: nobody). */
export async function loadSession() {
  const [config, me] = await Promise.all([
    ok(client.GET('/auth/config')).catch(() => ({ google: false }) as AuthConfig),
    client.GET('/api/me').then((r) => (r.response.ok ? (r.data as User) : null)).catch(() => null),
  ]);
  set({ authConfig: config, me });
  return me;
}
/** Where Google sign-in starts (a full page navigation, not a fetch). */
export const googleLoginUrl = (next: string) => `/auth/google/login?next=${encodeURIComponent(next || '/')}`;
export async function signOut() {
  closeProject();
  await fetch('/auth/logout', { method: 'POST', credentials: 'include' }).catch(() => {});
  set({ me: null, members: [], info: null });
  navigate('/login');
}

// ---------------------------------------------------------------- projects
export const listProjects = () => ok(client.GET('/api/projects'));
export const createProject = (name: string) => ok(client.POST('/api/projects', { body: { name } }));
export const getProjectInfo = (pid: string) => ok(client.GET('/api/projects/{pid}', { params: { path: { pid } } }));
export async function renameProject(pid: string, name: string) {
  const info = await ok(client.PATCH('/api/projects/{pid}', { params: { path: { pid } }, body: { name } }));
  if (get().pid === pid) { set({ info }); document.title = info.name + ' — Web DAW'; }
  return info;
}
export const deleteProject = (pid: string) => ok(client.DELETE('/api/projects/{pid}', { params: { path: { pid } } }));

// ----------------------------------------------------------------- members
export async function listMembers(pid: string) {
  const members = await ok(client.GET('/api/projects/{pid}/members', { params: { path: { pid } } }));
  if (get().pid === pid) set({ members });
  return members;
}
export const addMember = (pid: string, email: string, role: Role) => ok(client.POST('/api/projects/{pid}/members', { params: { path: { pid } }, body: { email, role } }));
export const setMemberRole = (pid: string, mid: string, role: Role) => ok(client.PATCH('/api/projects/{pid}/members/{mid}', { params: { path: { pid, mid } }, body: { role } }));
export const removeMember = (pid: string, mid: string) => ok(client.DELETE('/api/projects/{pid}/members/{mid}', { params: { path: { pid, mid } } }));
export const getAgentToken = (pid: string) => ok(client.GET('/api/projects/{pid}/agent-token', { params: { path: { pid } } }));
export const rotateAgentToken = (pid: string) => ok(client.POST('/api/projects/{pid}/agent-token', { params: { path: { pid } } }));
/** The member entry of the signed-in user in a list. */
export const myMember = (members: Member[]) => members.find((m) => !m.pending && m.id === get().me?.id);

// ----------------------------------------------------------------- library
export const listSamples = () => ok(client.GET('/api/samples'));
export const uploadSample = (name: string, file: Blob) => ok(client.POST('/api/samples', { params: { query: { name } }, ...binary(file) }));
export const renameSample = (sid: string, name: string) => ok(client.PATCH('/api/samples/{sid}', { params: { path: { sid } }, body: { name } }));
export const deleteSample = (sid: string) => ok(client.DELETE('/api/samples/{sid}', { params: { path: { sid } } }));
export const samplePeaks = (sid: string) => ok(client.GET('/api/samples/{sid}/peaks', { params: { path: { sid } } }));
export const sampleAudioUrl = (sid: string) => `/api/samples/${encodeURIComponent(sid)}/audio`;
/** Copy a library sample into the open project; returns its path there. */
export const copySampleIntoProject = (pid: string, sample: Sample) => ok(client.POST('/api/projects/{pid}/library', { params: { path: { pid } }, body: { sample_id: sample.id } }));

// ------------------------------------------------------------------ editor
/** Open a project in the editor: load its song and details, and connect to it live. */
export async function openProject(pid: string): Promise<ProjectInfo> {
  if (get().pid !== pid) closeProject();
  set({ pid });
  // the device registry is the same for every project: loaded once, kept in the store
  const [registry, info] = await Promise.all([get().registry ?? ok(client.GET('/api/devices')).then((r) => r as unknown as Registry), getProjectInfo(pid)]);
  if (get().pid !== pid) return info;
  set({ registry, info });
  document.title = info.name + ' — Web DAW';
  await fetchProject();
  if (get().pid !== pid) return info;
  listMembers(pid).catch(() => {});
  connect();
  fetchComments();
  return info;
}
/** Leave the project in the editor: stop its audio and socket, forget its song. */
export function closeProject() {
  if (get().pid === null) return;
  stopRecord();
  closeMix();
  disconnect();
  audioOff();
  resetMeters();
  live.transport = { tick: 0, at: 0 };
  live.peaks = {};
  live.clips.clear();
  Object.assign(live.roll, { notes: null, drag: null, sel: new Set(), selClip: null, hover: null, centered: null });
  set({ pid: null, info: null, members: [], project: null, comments: [], sel: { track: null, clip: null }, playing: false, loop: null, canUndo: false, canRedo: false, clipboard: null, composing: null, libraryOpen: false, sharing: null });
  document.title = 'Web DAW';
}

/** "3 h ago" for a unix time in seconds. */
export function ago(t: number, now = Date.now() / 1000) {
  const s = Math.max(0, now - t);
  if (s < 45) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  if (s < 86400 * 30) return `${Math.round(s / 86400)} d ago`;
  return new Date(t * 1000).toLocaleDateString([], { day: 'numeric', month: 'short', year: 'numeric' });
}
