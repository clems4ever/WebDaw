// An in-memory stand-in for `daw serve`: answers the UI's fetches and plays the server's side of
// the WebSocket. Sign-in is a cookie session here: `server.signedIn` (false answers 401 like a
// browser without the cookie). Tests read what the UI sent (`server.commands`, `server.calls`,
// `server.ws.sent`) and push events to it (`server.emit`).
//
// Song endpoints live under /api/projects/{pid}/…; each recorded call carries `song`, the part
// after that prefix ('/transport', '/state'…), so tests need not repeat the project id.
import type { Comment, HistoryEntry, Project } from '../src/lib/types';
import type { Member, ProjectInfo, Sample, User } from '../src/api/client';
import { project, registry } from './fixtures';

export interface Call { method: string; path: string; body: any; song: string | null }

/** The project the fixture song belongs to, and its song endpoints' prefix. */
export const PID = 'p1';
export const SONG = `/api/projects/${PID}`;
export const ME: User = { id: 'u1', email: 'ada@example.com', name: 'Ada Lovelace', picture: null };
export const BOB: User = { id: 'u2', email: 'bob@example.com', name: 'Bob Moog', picture: null };

class FakeSocket {
  static instances: FakeSocket[] = [];
  readyState = 0;
  binaryType = 'blob';
  sent: any[] = [];
  onopen: ((e: Event) => void) | null = null;
  onclose: ((e: Event) => void) | null = null;
  onmessage: ((e: MessageEvent) => void) | null = null;
  onerror: ((e: Event) => void) | null = null;
  constructor(public url: string) {
    FakeSocket.instances.push(this);
    setTimeout(() => { if (this.readyState === 0) { this.readyState = 1; this.onopen?.(new Event('open')); } }, 0);
  }
  send(data: string) { this.sent.push(JSON.parse(data)); }
  close() { this.readyState = 3; this.onclose?.(new Event('close')); }
  /** The server sends something. */
  receive(data: unknown) { this.onmessage?.(new MessageEvent('message', { data: data instanceof ArrayBuffer ? data : JSON.stringify(data) })); }
}

const now = () => Math.floor(Date.now() / 1000);

export class FakeServer {
  // ---------------------------------------------------------------- song
  project: Project = project();
  canUndo = true; canRedo = false;
  transport = { playing: false, tick: 0, loop_range: null as [number, number] | null };
  commands: Record<string, any>[] = [];
  /** Whether /engine/daw.wasm is served (the app cannot play without it). */
  engineServed = true;
  /** Project files the browser's engine fetched, and what to answer. */
  files: Record<string, Uint8Array> = {};
  calls: Call[] = [];
  comments: Comment[] = [];
  branches: import('../src/api/client').Schemas['SliceBranch'][] = [];
  history: HistoryEntry[] = [{ revision: 6, actor: 'human', label: 'Add track', time: 1_800_000_000 }, { revision: 7, actor: 'claude', label: 'Set tempo', time: 1_800_000_100 }];
  webhook: string | null = 'https://hooks.example.com/secret/abc';
  /** Next responses to fail, by path prefix (full path, e.g. `${SONG}/transport`): status and message. */
  failures: Record<string, [number, string]> = {};
  /** Results returned for the next commands calls (default: a clip id for clip commands). */
  results: any[][] = [];

  // ------------------------------------------------------------ accounts
  signedIn = true;
  me: User = ME;
  authConfig = { google: true };
  projects: ProjectInfo[] = [
    { id: PID, name: 'Test Song', role: 'owner', owner: ME, members: 2, created: now() - 86400 * 9, updated: now() - 3 * 3600, tempo: 120, bars: 8, tracks: 8 },
    { id: 'p2', name: 'Night Drive', role: 'editor', owner: BOB, members: 3, created: now() - 86400 * 30, updated: now() - 86400 * 2, tempo: 96, bars: 64, tracks: 12 },
  ];
  members: Record<string, Member[]> = {
    [PID]: [
      { id: ME.id, email: ME.email, name: ME.name, picture: null, role: 'owner', pending: false },
      { id: BOB.id, email: BOB.email, name: BOB.name, picture: null, role: 'editor', pending: false },
      { id: 'inv1', email: 'carol@example.com', name: null, picture: null, role: 'editor', pending: true },
    ],
    p2: [
      { id: BOB.id, email: BOB.email, name: BOB.name, picture: null, role: 'owner', pending: false },
      { id: ME.id, email: ME.email, name: ME.name, picture: null, role: 'editor', pending: false },
    ],
  };
  tokens: Record<string, string> = { [PID]: 'agent-token-1', p2: 'agent-token-2' };
  samples: Sample[] = [
    { id: 's1', name: 'Kick 808', seconds: 0.62, channels: 1, sample_rate: 44100, bytes: 54000, created: now() - 600 },
    { id: 's2', name: 'Vinyl crackle', seconds: 74.5, channels: 2, sample_rate: 48000, bytes: 14_000_000, created: now() - 7200 },
  ];
  private seq = 10;

  get ws() { return FakeSocket.instances[FakeSocket.instances.length - 1]; }
  emit(ev: unknown) { this.ws?.receive(ev); }
  sentOfType(type: string) { return this.ws ? this.ws.sent.filter((m) => m.type === type) : []; }
  lastCommand() { return this.commands[this.commands.length - 1]; }
  /** The calls made to a song endpoint ('/transport'…), in order. */
  songCalls(sub: string) { return this.calls.filter((c) => c.song === sub); }

  private info(pid: string) { return this.projects.find((p) => p.id === pid); }

  async handle(input: RequestInfo | URL, init: RequestInit = {}): Promise<Response> {
    let url: string, method: string, body: any, ctype = '';
    if (input instanceof Request) {
      url = input.url; method = input.method; ctype = input.headers.get('content-type') || '';
      body = ctype.includes('octet-stream') ? await input.arrayBuffer() : await input.text();
    } else {
      url = typeof input === 'string' ? input : input.href; method = (init.method || 'GET').toUpperCase(); body = init.body;
      ctype = new Headers(init.headers).get('content-type') || '';
    }
    if (typeof body === 'string') { if (body === '') body = undefined; else { try { body = JSON.parse(body); } catch { /* raw */ } } }
    const u = new URL(url, location.origin);
    const path = u.pathname;
    const m = /^\/api\/projects\/([^/]+)(\/.*)?$/.exec(path);
    const pid = m ? decodeURIComponent(m[1]) : null, sub = m ? m[2] || '' : null;
    const song = sub && !/^\/(members|agent-token|library)/.test(sub) ? sub : null;
    this.calls.push({ method, path: path + u.search, body, song });
    const json = (d: unknown, status = 200) => (status === 204 ? new Response(null, { status }) : new Response(JSON.stringify(d), { status, headers: { 'content-type': 'application/json' } }));
    const err = (status: number, error: string) => json({ error }, status);
    for (const [prefix, [status, error]] of Object.entries(this.failures)) {
      if (path.startsWith(prefix)) { delete this.failures[prefix]; return err(status, error); }
    }

    // the audio engine (the smallest valid WebAssembly module: compiled, then handed to the fake worklet)
    if (path === '/engine/daw.wasm') return this.engineServed ? new Response(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])) : err(404, 'not here');
    if (path === '/engine/worklet.js' || path === '/engine/render-worker.js') return new Response('', { headers: { 'content-type': 'text/javascript' } });

    // public
    if (path === '/auth/config') return json(this.authConfig);
    if (path === '/auth/logout') { this.signedIn = false; return json(null, 204); }
    if (path === '/api/devices') return json(registry());
    if (!this.signedIn && path.startsWith('/api/')) return err(401, 'not signed in');
    if (path === '/api/me') return json(this.me);

    // projects
    if (path === '/api/projects') {
      if (method === 'POST') {
        const p: ProjectInfo = { id: 'p' + ++this.seq, name: body.name, role: 'owner', owner: this.me, members: 1, created: now(), updated: now(), tempo: 120, bars: 16, tracks: 0 };
        this.projects.unshift(p); this.members[p.id] = [{ id: this.me.id, email: this.me.email, name: this.me.name, picture: null, role: 'owner', pending: false }];
        this.tokens[p.id] = 'agent-token-' + p.id;
        return json(p, 201);
      }
      return json(this.projects);
    }
    if (pid !== null) {
      const info = this.info(pid);
      if (!info) return err(404, `no project ${pid}`);
      if (sub === '') {
        if (method === 'PATCH') { if (info.role !== 'owner') return err(403, 'only the owner can rename'); info.name = body.name; return json(info); }
        if (method === 'DELETE') { if (info.role !== 'owner') return err(403, 'only the owner can delete'); this.projects = this.projects.filter((p) => p !== info); return json(null, 204); }
        return json(info);
      }
      if (sub === '/members') {
        if (method === 'POST') {
          if (info.role !== 'owner') return err(403, 'only the owner can add contributors');
          const known = [ME, BOB].find((x) => x.email === body.email);
          const mem: Member = known ? { id: known.id, email: known.email, name: known.name, picture: null, role: body.role || 'editor', pending: false } : { id: 'inv' + ++this.seq, email: body.email, name: null, picture: null, role: body.role || 'editor', pending: true };
          if (this.members[pid].some((x) => x.email === body.email)) return err(409, `${body.email} is already a contributor`);
          this.members[pid].push(mem); if (!mem.pending) info.members++;
          return json(mem, 201);
        }
        return json(this.members[pid]);
      }
      const mm = /^\/members\/(.+)$/.exec(sub!);
      if (mm) {
        const mem = this.members[pid].find((x) => x.id === mm[1]);
        if (!mem) return err(404, 'no such contributor');
        if (method === 'PATCH') {
          if (info.role !== 'owner') return err(403, 'only the owner can change roles');
          if (body.role === 'owner') { const self = this.members[pid].find((x) => x.id === this.me.id)!; self.role = 'editor'; info.role = 'editor'; }
          mem.role = body.role; return json(mem);
        }
        if (mem.id !== this.me.id && info.role !== 'owner') return err(403, 'only the owner can remove contributors');
        this.members[pid] = this.members[pid].filter((x) => x !== mem);
        if (mem.id === this.me.id) this.projects = this.projects.filter((p) => p !== info);
        return json(null, 204);
      }
      if (sub === '/agent-token') {
        if (method === 'POST') { if (info.role !== 'owner') return err(403, 'only the owner can replace the token'); this.tokens[pid] = 'agent-token-' + ++this.seq; }
        return json({ token: this.tokens[pid] });
      }
      if (sub === '/library') {
        const s = this.samples.find((x) => x.id === body.sample_id);
        return s ? json({ path: `samples/${s.name.replace(/\s+/g, '-').toLowerCase()}.wav` }) : err(404, 'no such sample');
      }
      return this.song(sub!, method, body, u, json, err);
    }

    // library
    if (path === '/api/samples') {
      if (method === 'POST') {
        const bytes = body instanceof ArrayBuffer ? body.byteLength : 0;
        if (bytes < 4) return err(400, 'that is not a WAV file');
        const s: Sample = { id: 's' + ++this.seq, name: u.searchParams.get('name') || 'sample', seconds: 1.5, channels: 2, sample_rate: 48000, bytes, created: now() };
        this.samples.unshift(s); return json(s, 201);
      }
      return json(this.samples);
    }
    const sm = /^\/api\/samples\/([^/]+)(\/peaks)?$/.exec(path);
    if (sm) {
      const s = this.samples.find((x) => x.id === sm[1]);
      if (!s) return err(404, 'no such sample');
      if (sm[2]) return json({ seconds: s.seconds, peaks: Array.from({ length: 200 }, (_, i) => Math.abs(Math.sin(i / 5)) * 0.9) });
      if (method === 'PATCH') { s.name = body.name; return json(s); }
      if (method === 'DELETE') { this.samples = this.samples.filter((x) => x !== s); return json(null, 204); }
    }
    return err(404, `no such route ${path}`);
  }

  private song(sub: string, method: string, body: any, u: URL, json: (d: unknown, s?: number) => Response, err: (s: number, e: string) => Response): Response {
    if (sub.startsWith('/render-jobs/')) return json(null, 204); // a render this browser was asked for
    const branch = /^\/branches\/([^/]+)\/(apply|discard)$/.exec(sub);
    if (branch) {
      this.branches = this.branches.filter(g => g.id !== branch[1]);
      if (branch[2] === 'discard') return json(null, 204);
      this.project = { ...this.project, revision: this.project.revision + 1 };
      return json({ revision: this.project.revision });
    }
    const revert = /^\/comments\/([^/]+)\/revert$/.exec(sub);
    if (revert && method === 'POST') {
      const c = this.comments.find((x) => x.id === revert[1]);
      if (!c?.checkpoint) return err(404, 'this comment has no checkpoint');
      c.reverted = { by: 'human', time: 1_800_000_300, revision: this.project.revision + 1 };
      this.project = { ...this.project, revision: this.project.revision + 1 };
      return json(c);
    }
    switch (sub) {
      case '/branches': {
        if (method === 'GET') return json({ agent: !!this.webhook, groups: this.branches });
        const g = { id: 'group' + ++this.seq, spec: body, status: body.agent ? 'pending' as const : 'ready' as const,
          takes: body.agent ? [] : Array.from({ length: body.count }, (_, i) => ({ command: { cmd: 'vary_slice', variant: i + 1 } })) };
        this.branches.push(g); return json(g);
      }
      case '/state': return json({ project: this.project, can_undo: this.canUndo, can_redo: this.canRedo, transport: this.transport });
      case '/history': return json({ history: this.history, can_undo: this.canUndo, can_redo: this.canRedo });
      case '/comments': {
        if (method === 'POST') {
          const c: Comment = { id: 'c' + (this.comments.length + 1), text: body.text, author: 'human', time: 1_800_000_200, target: body.target, context: body.context, reaction: null };
          this.comments.push(c); return json({ ok: true, id: c.id });
        }
        return json({ comments: this.comments });
      }
      case '/webhook':
        if (method === 'POST') this.webhook = body.url || null;
        return json({ url: this.webhook });
      case '/file': { const f = this.files[u.searchParams.get('path') || '']; return f ? new Response(f.slice(), { headers: { 'content-type': 'audio/wav' } }) : err(404, 'no such file'); }
      case '/peaks': return json({ seconds: 4, peaks: Array.from({ length: 400 }, (_, i) => Math.abs(Math.sin(i / 7)) * 0.8) });
      case '/upload': return json({ path: 'audio/' + (u.searchParams.get('name') || 'upload.wav') });
      case '/render': return json({ text: 'rendered' });
      case '/undo': case '/redo': this.project = { ...this.project, revision: this.project.revision + 1 }; return json({ text: 'ok' });
      case '/transport': {
        if (body.action === 'play') this.transport.playing = true;
        if (body.action === 'stop') this.transport.playing = false;
        if (body.action === 'loop') this.transport.loop_range = body.from != null ? [body.from * 960, body.to * 960] : null;
        return json({ text: 'ok' });
      }
      case '/commands': {
        this.commands.push(...body.commands);
        this.project = { ...this.project, revision: this.project.revision + 1 };
        const results = this.results.shift() || body.commands.map((c: any) => ({ clip: c.clip || 'bass/new', track: c.track || 'new-track' }));
        return json({ results });
      }
    }
    return err(404, `no such route ${sub}`);
  }
}

export let server: FakeServer;
export function installServer() {
  server = new FakeServer();
  FakeSocket.instances = [];
  const s = server;
  (globalThis as any).fetch = (input: RequestInfo | URL, init?: RequestInit) => s.handle(input, init);
  (globalThis as any).WebSocket = FakeSocket;
  return server;
}
