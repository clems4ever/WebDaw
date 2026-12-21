// The arrangement: a ruler and one lane per track, drawn on a canvas.
// Mouse: ruler click places the playhead, drag loops, double-click clears; drag a clip to move it
// (to another track of the same kind too), its right edge to resize, its left edge to trim; double-
// click a lane to add a clip. Shift+click selects several clips, which then move together; Cmd or
// Ctrl while dragging leaves the grid; Cmd+wheel slides the audio inside a selected audio clip. Touch: tap selects, drag a selected clip to edit it, drag anywhere
// else to scroll, pinch to zoom, double-tap as double-click, long press for the menu.
import { useEffect, useRef } from 'react';
import type { Clip, Track } from '../../lib/types';
import { C, MONO, PPQ, meter, posText, sizeCanvas } from '../../lib/util';
import { tone, withAlpha } from '../../lib/palette';
import { rel, useRedraw } from '../../lib/canvas';
import { longPressed, useCtx, type MenuSpec } from '../../lib/menu';
import { get, live, onFrame, set, useDaw } from '../../state/store';
import {
  addClipAt, clearLoop, cmd, copyClip, duplicateClip, findClip, nowTick, pasteClip, pasteKind, peaksFor, registerArrangeWidth,
  rulerRelease, scrollTimeline, seek, selClips, selectClip, selectOnlyClip, selectTrack, setTab, snapTick, splitClip, T, toggleClipMute, toggleClipSelected, tx, wheelTime, xt, zoomTimeline,
} from '../../state/actions';

export const RULER = 24;
/** Height of a track's row: smaller on a phone, where the screen is short. */
export const rowHeight = (mobile: boolean) => (mobile ? 44 : 56);
const rowH = () => rowHeight(get().mobile);

type ClipDrag = { kind: 'clip'; clip: string; mode: 'move' | 'resize' | 'trim'; x0: number; y0: number; orig: Clip; start: number; length: number; row: number; row0: number; moved: boolean; audio: boolean; pointer: number; group: Clip[] };
type RulerDrag = { kind: 'ruler'; t0: number; t1: number; x0: number; moved: boolean; pointer: number };
type PanDrag = { kind: 'pan'; x0: number; y0: number; scroll0: number; top0: number; moved: boolean; pointer: number; hit: Hit };
type Drag = ClipDrag | RulerDrag | PanDrag | null;
/** Audio being slid inside its clip by the wheel: drawn at `offset` until the command is sent. */
type Slip = { clip: string; offset: number; timer: number; sent: boolean };
// While dragging a clip: Cmd or Ctrl leaves the grid for 5-tick steps (as in the piano roll), Alt snaps to 1/16.
const dragSnap = (e: PointerEvent) => (e.metaKey || e.ctrlKey || live.fine ? 'free' as const : e.altKey);
type Hit = { row: number; t: Track | null; clip: Clip | null; edge: boolean; head: boolean };

export function Timeline({ scroller }: { scroller: React.RefObject<HTMLDivElement | null> }) {
  const wrap = useRef<HTMLDivElement>(null);
  const cv = useRef<HTMLCanvasElement>(null);
  const drag = useRef<Drag>(null);
  const slip = useRef<Slip | null>(null);
  const tracksLen = useDaw((s) => s.project!.tracks.length);
  useDaw((s) => s.mobile); // the row height follows the layout

  useEffect(() => { registerArrangeWidth(() => wrap.current?.clientWidth || 800); }, []);

  // ------------------------------------------------------------------- draw
  const draw = () => {
    const s = get(), p = s.project, c = cv.current, w0 = wrap.current; if (!p || !c || !w0) return;
    const w = w0.clientWidth, h = RULER + p.tracks.length * rowH(); if (!w) return;
    const g = sizeCanvas(c, w, h); const m = meter(p); const ppb = s.view.ppb; const d = drag.current;
    g.fillStyle = C.bg; g.fillRect(0, 0, w, h);
    // lanes
    p.tracks.forEach((t, i) => {
      const y = RULER + i * rowH();
      if (t.id === s.sel.track) { g.fillStyle = C.laneSel; g.fillRect(0, y, w, rowH()); }
      g.fillStyle = C.laneLine; g.fillRect(0, y + rowH() - 1, w, 1);
    });
    // grid: bars, and beats when there is room
    const firstBar = Math.max(0, Math.floor(xt(0) / m.bar)), lastBar = Math.ceil(xt(w) / m.bar);
    const barPx = m.bar / PPQ * ppb, every = barPx < 14 ? 8 : barPx < 28 ? 4 : barPx < 56 ? 2 : 1;
    for (let b = firstBar; b <= lastBar; b++) {
      if (barPx / p.time_sig[0] > 10) {
        g.fillStyle = C.beat;
        for (let k = 1; k < p.time_sig[0]; k++) g.fillRect(Math.round(tx(b * m.bar + k * m.beat)), RULER, 1, h);
      }
      g.fillStyle = b % every === 0 ? C.barMajor : C.bar;
      g.fillRect(Math.round(tx(b * m.bar)), RULER, 1, h);
    }
    // past the end of the song
    const endX = tx(p.length);
    if (endX < w) { g.fillStyle = C.pastEnd; g.fillRect(Math.max(0, endX), RULER, w, h); g.fillStyle = C.line; g.fillRect(Math.round(endX), RULER, 1, h); }
    // loop, and a loop being dragged
    const span = (a: number, b: number, top: string, body: string, edge: string) => {
      const xa = tx(a), xb = tx(b);
      g.fillStyle = body; g.fillRect(xa, RULER, xb - xa, h);
      g.fillStyle = top; g.fillRect(xa, 0, xb - xa, RULER);
      g.fillStyle = edge; g.fillRect(xa, 0, xb - xa, 2);
    };
    if (s.loop) span(s.loop[0], s.loop[1], C.loopTop, C.loopBody, C.pink);
    if (d?.kind === 'ruler' && d.moved) span(Math.min(d.t0, d.t1), Math.max(d.t0, d.t1), C.dragTop, C.dragBody, C.accentHi);
    // ruler
    g.fillStyle = C.bg2; g.fillRect(0, 0, w, RULER);
    if (s.loop) { const xa = tx(s.loop[0]), xb = tx(s.loop[1]); g.fillStyle = C.loopTop; g.fillRect(xa, 0, xb - xa, RULER); g.fillStyle = C.pink; g.fillRect(xa, 0, xb - xa, 2); }
    if (d?.kind === 'ruler' && d.moved) { const xa = tx(Math.min(d.t0, d.t1)), xb = tx(Math.max(d.t0, d.t1)); g.fillStyle = C.dragTop; g.fillRect(xa, 0, xb - xa, RULER); }
    g.fillStyle = C.line; g.fillRect(0, RULER - 1, w, 1);
    g.font = `500 10px ${MONO}`; g.textBaseline = 'middle';
    for (let b = firstBar; b <= lastBar; b++) {
      const x = Math.round(tx(b * m.bar));
      const major = b % every === 0;
      g.fillStyle = major ? C.tickMajor : C.tickMinor; g.fillRect(x, major ? RULER - 9 : RULER - 5, 1, major ? 9 : 5);
      if (major) { g.fillStyle = C.dim; g.fillText(String(b + 1), x + 5, RULER / 2 - 1); }
    }
    // clips
    const ch = rowH() - 9, band = 15, picked = selClips();
    p.tracks.forEach((t, i) => {
      for (const clip of t.clips) {
        let start = clip.start, length = clip.length, row = i;
        const cd = d?.kind === 'clip' && d.clip === clip.id && d.moved ? d : null;
        if (cd) { start = cd.start; length = cd.length; row = cd.row; }
        else if (d?.kind === 'clip' && d.moved && d.group.includes(clip)) start += d.start - d.orig.start; // the rest of a selection follows the dragged clip
        // while the left edge is dragged the content stays put: it sits `shift` ticks before the new start
        const shift = cd && cd.mode === 'trim' ? start - clip.start : 0;
        const x0 = Math.round(tx(start)) + 0.5, x1 = Math.round(tx(start + length)) - 0.5;
        if (x1 < 0 || x0 > w) continue;
        const cw = Math.max(2, x1 - x0), cy = RULER + row * rowH() + 4, col = t.color || C.clipFallback;
        const selected = picked.has(clip.id);
        g.globalAlpha = t.mute || clip.muted ? 0.38 : 1;
        g.save(); g.beginPath(); g.roundRect(x0, cy, cw, ch, 4); g.clip();
        g.fillStyle = withAlpha(col, selected ? C.clipBodySel : C.clipBody); g.fillRect(x0, cy, cw, ch);
        g.fillStyle = withAlpha(col, selected ? C.clipBandSel : C.clipBand); g.fillRect(x0, cy, cw, band);
        g.fillStyle = selected ? C.clipTextSel : C.clipText; g.font = '600 10.5px Inter, system-ui, sans-serif'; g.textBaseline = 'middle';
        if (cw > 18) g.fillText(clip.name + (clip.muted ? ' · muted' : ''), x0 + 6, cy + band / 2 + 0.5);
        if (clip.loop_length && cw > 40) { g.globalAlpha *= 0.7; g.fillText('⟲', x1 - 14, cy + band / 2 + 0.5); g.globalAlpha = t.mute || clip.muted ? 0.38 : 1; }
        const top = cy + band + 4, inner = ch - band - 8;
        if (clip.notes.length) {
          let lo = 127, hi = 0; for (const n of clip.notes) { lo = Math.min(lo, n.pitch); hi = Math.max(hi, n.pitch); }
          const full = length + shift, sp = Math.max(6, hi - lo), loopLen = clip.loop_length || full;
          for (let base = 0; base < full; base += loopLen) {
            if (clip.loop_length && base > 0) { g.fillStyle = withAlpha(col, C.loopMark); g.fillRect(Math.round(tx(start - shift + base)), cy + band, 1, ch - band); }
            g.fillStyle = tone(col);
            for (const n of clip.notes) {
              if (n.start >= loopLen || base + n.start >= full) break;
              if (base + n.start < shift) continue;
              const nx = tx(start - shift + base + n.start), nw = Math.max(1.5, Math.min(n.length, full - base - n.start) / PPQ * ppb - 1);
              g.fillRect(nx, top + (1 - (n.pitch - lo) / sp) * (inner - 2), nw, 2);
            }
          }
        } else if (clip.audio) {
          const a = clip.audio, pk = peaksFor(a.path);
          g.fillStyle = tone(col);
          if (pk && pk.seconds > 0) {
            // seconds of source audio per pixel, following transpose (speed) and stretch
            const secPerPx = 60 / p.tempo / ppb * Math.pow(2, (a.transpose || 0) / 12) / (a.stretch || 1);
            const half = inner / 2, mid = top + half, gain = Math.pow(10, (a.gain_db || 0) / 20);
            const per = pk.peaks.length / pk.seconds;
            for (let px = Math.max(0, Math.floor(x0)); px < Math.min(w, x1); px++) {
              const s0 = (slip.current?.clip === clip.id ? slip.current.offset : a.offset || 0) + (px - x0 + shift / PPQ * ppb) * secPerPx;
              if (s0 >= pk.seconds) break;
              const b0 = Math.max(0, Math.floor(s0 * per)), b1 = Math.max(b0 + 1, Math.ceil((s0 + secPerPx) * per));
              let v = 0; for (let b = b0; b < b1 && b < pk.peaks.length; b++) v = Math.max(v, pk.peaks[b]);
              const hg = Math.max(0.5, Math.min(1, v * gain) * half);
              g.fillRect(px, mid - hg, 1, hg * 2);
            }
          } else { g.fillStyle = C.dim; g.font = '10px Inter, system-ui, sans-serif'; g.fillText(a.path, x0 + 6, top + inner / 2); }
        }
        g.restore();
        g.strokeStyle = selected ? C.selStroke : withAlpha(col, C.clipEdge); g.lineWidth = selected ? 1.5 : 1;
        g.beginPath(); g.roundRect(x0, cy, cw, ch, 4); g.stroke(); g.lineWidth = 1;
        g.globalAlpha = 1;
      }
    });
    // playhead
    const x = Math.round(tx(nowTick())) + 0.5;
    if (x > -6 && x < w + 6) {
      g.fillStyle = C.playhead; g.fillRect(x - 0.5, RULER, 1, h);
      g.beginPath(); g.moveTo(x - 5, RULER - 9); g.lineTo(x + 5, RULER - 9); g.lineTo(x + 5, RULER - 4); g.lineTo(x, RULER); g.lineTo(x - 5, RULER - 4); g.closePath(); g.fill();
    }
  };
  useRedraw(draw, wrap, { everyFrameWhilePlaying: true });

  // follow the playhead; after a manual scroll the view stays put until the playhead is in view again
  useEffect(() => onFrame(() => {
    const s = get(); if (!s.playing || !s.project || !wrap.current) return;
    const w = wrap.current.clientWidth, now = nowTick(), x = tx(now), off = x > w - 40 || x < 0;
    if (!off) { if (s.view.free) set({ view: { ...s.view, free: false } }); }
    else if (!s.view.free) set({ view: { ...s.view, scrollX: Math.max(0, now / PPQ * s.view.ppb - 60) } });
  }), []);

  // -------------------------------------------------------------- hit test
  const hitAt = (x: number, y: number, touch: boolean): Hit => {
    const p = get().project!; const row = Math.floor((y - RULER) / rowH()); const t = p.tracks[row];
    if (!t || y < RULER) return { row, t: null, clip: null, edge: false, head: false };
    const tick = xt(x), zone = touch ? 16 : 7;
    const clip = [...t.clips].reverse().find((c) => tick >= c.start && tick < c.start + c.length) || null;
    const edge = !!clip && tx(clip.start + clip.length) - x < zone;
    // the left edge trims the start; on a clip too narrow for both, the right edge and moving win
    const head = !!clip && !edge && x - tx(clip.start) < zone && tx(clip.start + clip.length) - tx(clip.start) > zone * 3;
    return { row, t, clip, edge, head };
  };

  // ---------------------------------------------------------------- events
  useEffect(() => {
    const c = cv.current!; const pointers = new Map<number, { x: number; y: number }>();
    let pinch: { dist: number; mid: number; ppb: number; scroll: number } | null = null;
    let lastTap = { at: 0, x: 0, y: 0 };
    let lastPointer = 'mouse';

    const startClipDrag = (hit: Hit, x: number, y: number, pointer: number) => {
      const clip = hit.clip!;
      const mode = hit.edge ? 'resize' : hit.head ? 'trim' : 'move';
      // moving one of several selected clips moves them all; the edges still work on one clip
      const group = mode === 'move' ? [...selClips()].filter((id) => id !== clip.id).map((id) => findClip(id)[1]).filter((q): q is Clip => !!q) : [];
      drag.current = { kind: 'clip', clip: clip.id, mode, x0: x, y0: y, orig: clip, start: clip.start, length: clip.length, row: hit.row, row0: hit.row, moved: false, audio: !!clip.audio, pointer, group };
    };
    const select = (hit: Hit) => {
      if (hit.t) selectTrack(hit.t.id);
      selectClip(hit.clip ? hit.clip.id : null);
    };

    const down = (e: PointerEvent) => {
      lastPointer = e.pointerType;
      const { x, y } = rel(e, c);
      pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
      const touch = e.pointerType === 'touch';
      if (touch && pointers.size === 2) {
        // second finger: drop whatever the first started and pinch instead
        drag.current = null;
        const [a, b] = [...pointers.values()];
        const r = c.getBoundingClientRect();
        pinch = { dist: Math.max(20, Math.abs(a.x - b.x)), mid: (a.x + b.x) / 2 - r.left, ppb: get().view.ppb, scroll: get().view.scrollX };
        draw(); return;
      }
      if (e.button !== 0 || pointers.size > 1) return;
      try { c.setPointerCapture(e.pointerId); } catch { /* gone */ }
      if (y < RULER) { e.preventDefault(); drag.current = { kind: 'ruler', t0: Math.max(0, xt(x)), t1: Math.max(0, xt(x)), x0: x, moved: false, pointer: e.pointerId }; return; }
      const hit = hitAt(x, y, touch);
      if (touch) {
        // a finger edits only the clip that is already selected; anywhere else it scrolls
        if (hit.clip && hit.clip.id === get().sel.clip) startClipDrag(hit, x, y, e.pointerId);
        else drag.current = { kind: 'pan', x0: e.clientX, y0: e.clientY, scroll0: get().view.scrollX, top0: scroller.current?.scrollTop || 0, moved: false, pointer: e.pointerId, hit };
        return;
      }
      if (e.shiftKey || live.shift) {
        // Shift+click adds a clip to the selection, or takes it out again; beside the clips it changes nothing
        if (hit.t) selectTrack(hit.t.id);
        if (hit.clip) toggleClipSelected(hit.clip.id);
        return;
      }
      select(hit);
      if (hit.clip) startClipDrag(hit, x, y, e.pointerId);
    };

    const move = (e: PointerEvent) => {
      if (pointers.has(e.pointerId)) pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (pinch && pointers.size >= 2) {
        const [a, b] = [...pointers.values()]; const r = c.getBoundingClientRect();
        const dist = Math.max(20, Math.abs(a.x - b.x)), mid = (a.x + b.x) / 2 - r.left;
        const ppb = Math.max(3, Math.min(240, pinch.ppb * dist / pinch.dist));
        const tickAtMid = (pinch.mid + pinch.scroll) / pinch.ppb * PPQ;
        set((s) => ({ view: { ...s.view, ppb, scrollX: Math.max(0, tickAtMid / PPQ * ppb - mid), free: s.playing } }));
        return;
      }
      const d = drag.current; const { x, y } = rel(e, c);
      if (!d) {
        if (e.pointerType === 'mouse') { const hit = hitAt(x, y, false); c.style.cursor = y < RULER ? 'col-resize' : hit.clip ? (hit.edge || hit.head ? 'ew-resize' : 'grab') : 'default'; }
        return;
      }
      if (d.pointer !== e.pointerId) return;
      if (longPressed(e.pointerId)) { drag.current = null; draw(); return; }
      if (d.kind === 'ruler') { d.t1 = Math.max(0, xt(x)); if (Math.abs(x - d.x0) > 4) d.moved = true; draw(); return; }
      if (d.kind === 'pan') {
        const dx = e.clientX - d.x0, dy = e.clientY - d.y0;
        if (!d.moved && Math.hypot(dx, dy) < 8) return;
        d.moved = true;
        scrollTimeline(d.scroll0 - dx);
        if (scroller.current) scroller.current.scrollTop = d.top0 - dy;
        return;
      }
      const p = get().project!; const dt = (x - d.x0) / get().view.ppb * PPQ;
      if (Math.abs(x - d.x0) > 3 || Math.abs(y - d.y0) > 12) d.moved = true;
      if (!d.moved) return;
      if (d.mode === 'move') {
        // the grabbed clip snaps; the rest of the selection keeps its distance from it and stays on its tracks
        d.start = Math.max(snapTick(d.orig.start + dt, dragSnap(e)), d.orig.start - Math.min(d.orig.start, ...d.group.map((q) => q.start)));
        const row = Math.max(0, Math.min(p.tracks.length - 1, Math.floor((y - RULER) / rowH())));
        d.row = !d.group.length && p.tracks[row].kind === (d.audio ? 'audio' : 'instrument') ? row : d.row0;
      } else if (d.mode === 'trim') {
        // the left edge moves, the content and the end stay; an audio clip cannot start before its file
        const a = d.orig.audio, end = d.orig.start + d.orig.length;
        const room = a ? Math.floor((a.offset || 0) * p.tempo / 60 * PPQ * (a.stretch || 1) / Math.pow(2, (a.transpose || 0) / 12)) : Infinity;
        d.start = Math.max(d.orig.start - room, Math.min(end - PPQ / 4, snapTick(d.orig.start + dt, dragSnap(e))));
        d.length = end - d.start;
      } else {
        d.length = Math.max(PPQ / 4, snapTick(d.orig.start + d.orig.length + dt, dragSnap(e)) - d.orig.start);
      }
      draw();
    };

    const dblAt = (x: number, y: number) => {
      if (y < RULER) { clearLoop(); return; }
      const hit = hitAt(x, y, false);
      if (hit.clip) { selectClip(hit.clip.id); setTab('roll'); return; }
      if (hit.t) addClipAt(hit.t, xt(x));
    };

    const up = (e: PointerEvent) => {
      pointers.delete(e.pointerId);
      if (pinch) { if (pointers.size < 2) pinch = null; return; }
      const d = drag.current; if (!d || d.pointer !== e.pointerId) return;
      drag.current = null;
      if (longPressed(e.pointerId) || e.type === 'pointercancel') { draw(); return; }
      if (d.kind === 'ruler') { rulerRelease(d, e.metaKey || e.altKey); return; }
      if (d.kind === 'pan') {
        if (d.moved) return;
        // a tap: select, and a second tap in the same place acts as a double-click
        const { x, y } = rel(e, c), now = performance.now();
        if (now - lastTap.at < 350 && Math.hypot(x - lastTap.x, y - lastTap.y) < 24) { lastTap.at = 0; dblAt(x, y); return; }
        lastTap = { at: now, x, y };
        select(d.hit); return;
      }
      if (!d.moved) {
        if (e.pointerType === 'touch') {
          const { x, y } = rel(e, c), now = performance.now();
          if (now - lastTap.at < 350 && Math.hypot(x - lastTap.x, y - lastTap.y) < 24) { lastTap.at = 0; dblAt(x, y); return; }
          lastTap = { at: now, x, y };
        }
        // a plain click on one of several selected clips leaves that one selected
        if (d.group.length) selectOnlyClip(d.clip);
        draw(); return;
      }
      const p = get().project!;
      if (d.mode === 'move' && d.group.length) {
        const dt = d.start - d.orig.start;
        if (dt) cmd(...[d.orig, ...d.group].map((q) => ({ cmd: 'set_clip', clip: q.id, start: (q.start + dt) / PPQ }))); else draw();
        return;
      }
      if (d.mode === 'trim') { if (d.start !== d.orig.start) cmd({ cmd: 'trim_clip', clip: d.clip, start: d.start / PPQ }); else draw(); return; }
      const c2: Record<string, unknown> = { cmd: 'set_clip', clip: d.clip };
      if (d.mode === 'move') { if (d.start !== d.orig.start) c2.start = d.start / PPQ; if (d.row !== d.row0) c2.track = p.tracks[d.row].id; }
      else if (d.length !== d.orig.length) c2.length = d.length / PPQ;
      if (Object.keys(c2).length > 2) cmd(c2).then(() => { if (c2.track) selectTrack(c2.track as string); });
      else draw();
    };

    // a finger's double tap is handled in `up`; the browser's own dblclick after it would add a second clip
    const dbl = (e: MouseEvent) => { if (lastPointer === 'touch') return; const { x, y } = rel(e, c); dblAt(x, y); };
    // Cmd+wheel over a selected audio clip slides the audio inside the clip (its file offset), about
    // 5 ms a wheel notch and less on a trackpad. The clip stays put. Sent once the wheel rests.
    const slipWheel = (e: WheelEvent, x: number, y: number) => {
      const clip = y >= RULER ? hitAt(x, y, false).clip : null;
      if (!clip?.audio || !selClips().has(clip.id)) return false;
      e.preventDefault();
      let s = slip.current;
      if (!s || s.clip !== clip.id || s.sent) s = slip.current = { clip: clip.id, offset: s?.clip === clip.id ? s.offset : clip.audio.offset || 0, timer: 0, sent: false };
      const cur = s, px = e.deltaY * (e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? 400 : 1);
      const pk = live.peaks[clip.audio.path], secs = pk && pk !== 'loading' ? pk.seconds : 0;
      cur.offset = Math.round(Math.max(0, Math.min(secs > 0.01 ? secs - 0.01 : 36000, cur.offset + px / 100 * 0.005)) * 1e4) / 1e4;
      clearTimeout(cur.timer);
      cur.timer = window.setTimeout(async () => {
        cur.sent = true;
        if (cur.offset !== (clip.audio!.offset || 0)) await cmd({ cmd: 'set_clip', clip: cur.clip, offset: cur.offset });
        if (slip.current === cur) { slip.current = null; draw(); }
      }, 300);
      draw();
      return true;
    };
    const wheel = (e: WheelEvent) => { const { x, y } = rel(e, c); if (e.metaKey && !e.ctrlKey && slipWheel(e, x, y)) return; wheelTime(e, x, y < RULER); };
    c.addEventListener('pointerdown', down);
    c.addEventListener('pointermove', move);
    c.addEventListener('pointerup', up);
    c.addEventListener('pointercancel', up);
    c.addEventListener('dblclick', dbl);
    c.addEventListener('wheel', wheel, { passive: false });
    return () => {
      c.removeEventListener('pointerdown', down); c.removeEventListener('pointermove', move); c.removeEventListener('pointerup', up);
      c.removeEventListener('pointercancel', up); c.removeEventListener('dblclick', dbl); c.removeEventListener('wheel', wheel);
    };
  }, [scroller]);

  // ------------------------------------------------------------ context menu
  useCtx(cv, (e): MenuSpec | null => {
    const c = cv.current!; const { x, y } = rel(e, c); const p = get().project!;
    if (y < RULER) {
      // on the ruler: the loop when the press is inside it, else that point in time
      const tick = Math.max(0, xt(x)), lp = get().loop, here = snapTick(tick, true);
      if (lp && tick >= lp[0] && tick < lp[1]) return { title: 'Loop', value: `${posText(p, lp[0])}–${posText(p, lp[1])}`, target: T.range(lp[0], lp[1]), items: [{ label: 'Clear loop', hint: 'double-click', run: clearLoop }] };
      return { title: 'Position', value: posText(p, here), target: T.at(here), items: [{ label: 'Move the playhead here', run: () => seek(here) }] };
    }
    const hit = hitAt(x, y, e.pointerType === 'touch'); if (!hit.t) return null;
    const t = hit.t, at = snapTick(xt(x)), cl = hit.clip, cb = get().clipboard, kind = pasteKind();
    const paste = {
      label: 'Paste here', hint: cb ? cb.clip.name : 'Ctrl+V', disabled: !cb || t.kind !== kind,
      title: !cb ? 'Copy or cut a clip first' : t.kind !== kind ? `The copied clip needs ${kind === 'audio' ? 'an audio' : 'an instrument'} track` : 'Paste the copied clip on this track, at this position',
      run: () => pasteClip(at, t.id),
    };
    if (!cl) return { title: t.name, value: 'lane', target: T.at(at, t), items: [paste, ...(t.kind === 'instrument' ? [{ label: 'New clip here', hint: 'double-click', run: () => addClipAt(t, xt(x)) }] : [])] };
    selectTrack(t.id); selectClip(cl.id);
    const [, cur] = findClip(cl.id);
    return {
      title: cl.name, value: cl.audio ? 'audio clip' : 'clip', target: T.clip(t, cl), items: [
        { label: cl.audio ? 'Edit clip' : 'Edit notes', hint: 'double-click', run: () => setTab('roll') },
        null,
        { label: 'Cut', hint: 'Ctrl+X', run: () => copyClip(true) },
        { label: 'Copy', hint: 'Ctrl+C', run: () => copyClip() },
        paste,
        { label: 'Duplicate', hint: 'Ctrl+D', run: duplicateClip }, null,
        { label: 'Split at playhead', hint: 'S', run: () => splitClip() },
        { label: cur?.muted ? 'Unmute' : 'Mute', hint: '0', run: toggleClipMute },
        { label: 'Delete', hint: 'Del', danger: true, run: () => cmd({ cmd: 'remove_clip', clip: cl.id }) },
      ],
    };
  });

  return (
    <div ref={wrap} style={{ flex: 1, position: 'relative', minWidth: 0, minHeight: RULER + tracksLen * rowH() }}>
      <canvas ref={cv} className="gesture" />
    </div>
  );
}

/** Zoom buttons and the like call this with the visible width. */
export const zoomBy = (f: number, width: number) => zoomTimeline(f, width / 2);
