// One interface per built-in device: a display you can grab (EQ curve over a live spectrum,
// compressor transfer curve, envelopes, echo taps…) plus knobs for the rest. Unknown devices
// (CLAP plugins) get a knob for every parameter.
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { Button, NativeSelect, Text } from '@mantine/core';
import { askText } from '../../lib/ui';
import { clamp, pitchName, trim } from '../../lib/util';
import { C } from '../../lib/palette';
import { get } from '../../state/store';
import { songPeaks, audition, cmd } from '../../state/actions';
import { DC, MONO10, fmtHz, fmtVal, tidy, useCard, type CardModel } from './model';
import { biquad, biquadDb, compGr, dot, freqGrid, fx, grText, history, spectrum, svfDb, xf, type Coef, type G } from './draw';
import { Display, Knob, Seg, Toggle, paramMenu, type Handle } from './controls';
import { useCtx } from '../../lib/menu';

type P = { card: CardModel };
const sr = () => get().project?.sample_rate || 48000;
const tempo = () => get().project?.tempo || 120;
const Sec = ({ title, children, className = '' }: { title?: string; children: ReactNode; className?: string }) => (
  <div className={'sec ' + className}>{title && <div className="sec-t">{title}</div>}{children}</div>
);
const Row = ({ children, className = '' }: { children: ReactNode; className?: string }) => <div className={'krow ' + className}>{children}</div>;

// ------------------------------------------------------------------------ eq
interface Band { key: string; name: string; short: string; col: string; f: string; g?: string; q?: string; s?: string; type: string }
const EQ_BANDS: Band[] = [
  { key: 'hp', name: 'High-pass', short: 'HP', get col() { return C.err; }, f: 'hp_freq', s: 'hp_slope', type: 'hp' },
  { key: 'low', name: 'Low shelf', short: 'Low', get col() { return C.warn; }, f: 'low_freq', g: 'low_gain', type: 'ls' },
  { key: 'mid1', name: 'Peak 1', short: 'Peak 1', get col() { return C.yellow; }, f: 'mid1_freq', g: 'mid1_gain', q: 'mid1_q', type: 'pk' },
  { key: 'mid2', name: 'Peak 2', short: 'Peak 2', get col() { return C.ok; }, f: 'mid2_freq', g: 'mid2_gain', q: 'mid2_q', type: 'pk' },
  { key: 'high', name: 'High shelf', short: 'High', get col() { return C.cyan; }, f: 'high_freq', g: 'high_gain', type: 'hs' },
  { key: 'lp', name: 'Low-pass', short: 'LP', get col() { return C.lilac; }, f: 'lp_freq', s: 'lp_slope', type: 'lp' },
];
// Q of each section of the high-pass and low-pass for 12, 24, 36 and 48 dB/octave (as in effects.rs)
const EQ_SLOPE_Q = [[0.7071], [0.5412, 1.3066], [0.5176, 0.7071, 1.9319], [0.5098, 0.6013, 0.9, 2.5629]];
const slopeQ = (b: Band, p: Record<string, number>) => EQ_SLOPE_Q[clamp(Math.round(p[b.s!] ?? 0), 0, 3)];
/** The biquad sections one band adds (none when it is off or flat). */
function eqCoef(b: Band, p: Record<string, number>, S: number): Coef[] {
  const f = p[b.f];
  if (b.type === 'hp') return f > 10 ? slopeQ(b, p).map((q) => biquad('hp', f, q, 0, S)) : [];
  if (b.type === 'lp') return f < 21000 && f < S * 0.45 ? slopeQ(b, p).map((q) => biquad('lp', f, q, 0, S)) : [];
  if (Math.abs(p[b.g!]) < 1e-6) return [];
  return [biquad(b.type, f, b.q ? p[b.q] : 1, p[b.g!], S)];
}
export function EqPanel({ card }: P) {
  const W = 548, Hh = 214, PH = Hh - 14, RANGE = 30;
  const dy = (db: number) => PH / 2 - db / RANGE * (PH / 2), yd = (y: number) => (PH / 2 - y) / (PH / 2) * RANGE;
  const off = (b: Band) => (b.type === 'hp' ? card.p[b.f] <= 10 : b.type === 'lp' ? card.p[b.f] >= 21000 : false);
  const nodeX = (b: Band) => (b.type === 'hp' && off(b) ? 9 : b.type === 'lp' && off(b) ? W - 9 : clamp(fx(card.p[b.f], W), 9, W - 9));
  const nodeY = (b: Band) => (b.g ? dy(card.p[b.g]) : dy(0));
  const describe = (b: Band) => {
    if (off(b)) return `${b.name} · off`;
    return `${b.name} · ${fmtHz(card.p[b.f])}` + (b.g ? ` · ${fmtVal({ unit: 'dB' }, card.p[b.g])}` : ` · ${12 * (Math.round(card.p[b.s!] ?? 0) + 1)} dB/oct`) + (b.q ? ` · Q ${trim(card.p[b.q], 2)}` : '');
  };
  return (
    <>
      <Display card={card} w={W} h={Hh} live title={'Bright curve: what the EQ does. Filled spectrum: the sound after the EQ; thin line: before it.\nHold Shift while dragging to change gain only.'}
        draw={(g, w, _h, st) => {
          freqGrid(g, w, Hh);
          for (const db of [-24, -12, 0, 12, 24]) {
            const y = Math.round(dy(db)) + 0.5; g.strokeStyle = db === 0 ? DC.grid2 : DC.grid; g.beginPath(); g.moveTo(0, y); g.lineTo(w, y); g.stroke();
            g.fillStyle = DC.faint; g.textAlign = 'right'; g.fillText((db > 0 ? '+' : '') + db, w - 4, y - 6); g.textAlign = 'left';
          }
          g.save(); g.beginPath(); g.rect(0, 0, w, PH); g.clip();
          spectrum(g, w, PH, card, 'pre', false); spectrum(g, w, PH, card, 'post', true);
          const S = sr(), cos = EQ_BANDS.map((b) => eqCoef(b, card.p, S));
          const sel = st.active || st.hover || card.focusBand;
          const xs: number[] = []; for (let x = 0; x <= w; x += 2) xs.push(x);
          const curve = (list: Coef[]) => xs.map((x) => { const f = xf(x, w); let d = 0; for (const co of list) d += biquadDb(co, f, S); return dy(d); });
          // the band under the pointer, on its own
          const sb = EQ_BANDS.findIndex((b) => b.key === sel);
          if (sb >= 0 && cos[sb].length) {
            const ys = curve(cos[sb]); g.beginPath(); g.moveTo(0, dy(0)); xs.forEach((x, i) => g.lineTo(x, ys[i])); g.lineTo(w, dy(0)); g.closePath();
            g.fillStyle = EQ_BANDS[sb].col + '30'; g.fill(); g.strokeStyle = EQ_BANDS[sb].col + 'aa'; g.stroke();
          }
          const ys = curve(cos.flat());
          g.beginPath(); g.moveTo(0, dy(0)); xs.forEach((x, i) => g.lineTo(x, ys[i])); g.lineTo(w, dy(0)); g.closePath(); g.fillStyle = C.curveFill; g.fill();
          g.beginPath(); xs.forEach((x, i) => (i ? g.lineTo(x, ys[i]) : g.moveTo(x, ys[i]))); g.strokeStyle = card.d.bypass ? DC.faint : C.curve; g.lineWidth = 1.8; g.stroke(); g.lineWidth = 1;
          g.restore();
          for (const b of EQ_BANDS) {
            const x = nodeX(b), y = nodeY(b), on = sel === b.key;
            if (off(b)) { g.beginPath(); g.arc(x, y, 5, 0, 7); g.strokeStyle = b.col; g.lineWidth = 1.5; g.stroke(); g.lineWidth = 1; if (on) { g.beginPath(); g.arc(x, y, 8, 0, 7); g.strokeStyle = C.ink; g.stroke(); } } else dot(g, x, y, b.col, on);
          }
          const b = EQ_BANDS.find((x) => x.key === sel);
          g.fillStyle = b ? b.col : DC.faint; g.font = '11px system-ui'; g.fillText(b ? describe(b) : 'Drag a point · wheel: width of a peak, steepness of a cut · double-click resets a band', 8, 11);
        }}
        interact={{
          handles: () => EQ_BANDS.map((b) => ({ key: b.key, band: b, x: nodeX(b), y: nodeY(b), names: [b.f, b.g, b.q, b.s].filter((n): n is string => !!n && !!card.param(n)) })),
          move: (hd, x, y, e) => {
            const b = hd.band as Band, pf = card.param(b.f)!, f = xf(x, W), v: Record<string, number> = {};
            if (b.type === 'hp') v[b.f] = f < 23 ? 0 : tidy(pf, Math.min(f, pf.max));
            else if (b.type === 'lp') v[b.f] = f > 20000 ? 22000 : tidy(pf, Math.max(f, pf.min));
            else if (!e.shiftKey) v[b.f] = tidy(pf, f);
            if (b.g) { let gdb = clamp(yd(y), -24, 24); if (Math.abs(gdb) < 0.35) gdb = 0; v[b.g] = +gdb.toFixed(1); }
            return v;
          },
          wheel: (hd, e) => {
            const b = hd.band as Band;
            if (b.q) return { [b.q]: +clamp(card.p[b.q] * Math.exp(-e.deltaY * 0.0025), 0.2, 10).toFixed(2) };
            if (!b.s || !card.param(b.s)) return null;
            // one notch of the wheel is one step of steepness; a trackpad's stream of small deltas is summed first
            card.wheelAcc = (card.wheelAcc || 0) + e.deltaY;
            if (Math.abs(card.wheelAcc) < 40) return {};
            const v = clamp(Math.round(card.p[b.s]) + (card.wheelAcc < 0 ? 1 : -1), 0, 3); card.wheelAcc = 0;
            return { [b.s]: v };
          },
          dbl: (hd) => { const b = hd.band as Band; const sl = b.s && card.param(b.s) ? { [b.s]: 0 } : {}; return b.type === 'hp' ? { [b.f]: 0, ...sl } : b.type === 'lp' ? { [b.f]: 22000, ...sl } : { [b.g!]: 0, ...(b.q ? { [b.q]: 1 } : {}) }; },
        }} />
      <div className="bands">
        {EQ_BANDS.map((b) => (
          <div key={b.key} className="band" style={{ '--kc': b.col } as CSSProperties}
            onPointerEnter={() => { card.focusBand = b.key; card.dirty = true; }} onPointerLeave={() => { card.focusBand = null; card.dirty = true; }}>
            <div className="band-t"><i />{b.short}</div>
            <Knob card={card} name={b.f} mini label="freq" fmt={(v) => ((b.type === 'hp' && v <= 10) || (b.type === 'lp' && v >= 21000) ? 'off' : fmtHz(v))} />
            {b.g && <Knob card={card} name={b.g} mini label="gain" />}
            {b.q && <Knob card={card} name={b.q} mini label="Q" fmt={(v) => 'Q ' + trim(v, 2)} />}
            {b.s && card.param(b.s) && <Seg card={card} name={b.s} title="Steepness in dB per octave" fullWidth />}
          </div>
        ))}
      </div>
    </>
  );
}

// -------------------------------------------------------------------- filter
interface FilterNames { type: string; cutoff: string; res: string; slope?: string; env?: string; lfo?: string }
/** Filter curve with one point: across = cutoff, up = resonance. Used by the filter and the synth. */
function FilterView({ card, W, Hh, n }: P & { W: number; Hh: number; n: FilterNames }) {
  const PH = Hh - 14, TOP = 30, BOT = -54;
  const dy = (db: number) => (TOP - db) / (TOP - BOT) * PH, yd = (y: number) => TOP - y / PH * (TOP - BOT);
  const stages = () => (n.slope && card.p[n.slope] >= 0.5 ? 2 : 1);
  const qc = () => (n.slope ? (stages() === 2 ? 4.5 : 14) : 12);
  const q = () => 0.5 + card.p[n.res] ** 2 * qc();
  const type = () => Math.round(card.p[n.type]);
  const nx = () => fx(card.p[n.cutoff], W), ny = () => (type() === 3 ? dy(0) : clamp(dy(stages() * 20 * Math.log10(q())), 6, PH - 6));
  return (
    <Display card={card} w={W} h={Hh} live
      draw={(g, w, _h, st) => {
        freqGrid(g, w, Hh);
        for (const db of [-48, -24, 0, 24]) { const y = Math.round(dy(db)) + 0.5; g.strokeStyle = db === 0 ? DC.grid2 : DC.grid; g.beginPath(); g.moveTo(0, y); g.lineTo(w, y); g.stroke(); }
        g.save(); g.beginPath(); g.rect(0, 0, w, PH); g.clip();
        spectrum(g, w, PH, card, 'pre', false); spectrum(g, w, PH, card, 'post', true);
        const S = sr(), fc = card.p[n.cutoff], ty = type(), Q = q(), sg = stages();
        const path = (c: number) => { g.beginPath(); for (let x = 0; x <= w; x += 2) { const y = dy(svfDb(ty, xf(x, w), c, Q, S, sg)); if (x) g.lineTo(x, y); else g.moveTo(x, y); } };
        // how far the envelope and the LFO push the cutoff
        const sweeps: [number, string, string][] = [];
        if (n.env && Math.abs(card.p[n.env]) > 0.01) sweeps.push([fc * Math.pow(2, card.p[n.env] / 12), DC.warn, 'env']);
        if (n.lfo && card.p[n.lfo] > 0.01) sweeps.push([fc * Math.pow(2, card.p[n.lfo] / 12), DC.ok, 'lfo'], [fc * Math.pow(2, -card.p[n.lfo] / 12), DC.ok, '']);
        for (const [c, col, lab] of sweeps) {
          const cc = clamp(c, 20, 20000); g.setLineDash([3, 4]); path(cc); g.strokeStyle = col + '99'; g.stroke(); g.setLineDash([]);
          if (lab) { g.fillStyle = col; g.fillText(lab, clamp(fx(cc, w) - 9, 2, w - 22), PH - 8); }
        }
        path(fc); g.lineTo(w, PH); g.lineTo(0, PH); g.closePath(); g.fillStyle = C.curveFillSoft; g.fill();
        path(fc); g.strokeStyle = card.d.bypass || ty === 3 ? DC.faint : C.curve; g.lineWidth = 1.8; g.stroke(); g.lineWidth = 1;
        g.restore();
        const on = st.active || st.hover;
        dot(g, nx(), ny(), DC.pink, !!on);
        g.fillStyle = on ? DC.pink : DC.faint; g.font = '11px system-ui';
        g.fillText(ty === 3 ? 'Filter off' : on ? `${fmtHz(fc)} · resonance ${Math.round(card.p[n.res] * 100)}%` : 'Drag the point: across = cutoff, up = resonance', 8, 11);
      }}
      interact={{
        handles: () => [{ key: 'fc', x: nx(), y: ny(), names: [n.cutoff, n.res] }],
        move: (_hd, x, y) => {
          const Q = Math.pow(10, yd(y) / 20 / stages());
          return { [n.cutoff]: tidy(card.param(n.cutoff)!, xf(x, W)), [n.res]: +clamp(Math.sqrt(Math.max(0, Q - 0.5) / qc()), 0, 1).toFixed(3) };
        },
        dbl: () => ({ [n.cutoff]: card.param(n.cutoff)!.default, [n.res]: card.param(n.res)!.default }),
      }} />
  );
}
export function FilterPanel({ card }: P) {
  return (
    <>
      <FilterView card={card} W={400} Hh={176} n={{ type: 'type', cutoff: 'cutoff', res: 'resonance', lfo: 'lfo_depth' }} />
      <Row className="wrap">
        <Seg card={card} name="type" icons />
        <Knob card={card} name="cutoff" /><Knob card={card} name="resonance" /><Knob card={card} name="lfo_rate" label="lfo rate" /><Knob card={card} name="lfo_depth" label="lfo depth" />
      </Row>
    </>
  );
}

// ------------------------------------------------------------------ dynamics
export function CompressorPanel({ card }: P) {
  const N = 196, LO = -60, pad = 6, span = N - 2 * pad;
  const X = (db: number) => pad + (db - LO) / -LO * span, Y = (db: number) => N - pad - (clamp(db, LO, 0) - LO) / -LO * span;
  const xd = (x: number) => clamp(LO + (x - pad) / span * -LO, LO, 0), ydb = (y: number) => LO + (N - pad - y) / span * -LO;
  const out = (db: number) => db - compGr(card.p, db) + card.p.makeup;
  return (
    <>
      <div className="hrow">
        <Display card={card} w={N} h={N} live title={'Transfer curve: level in (across) against level out (up).\nDrag the orange point for the threshold and the pink point for the ratio. The blue dot is the signal right now.'}
          draw={(g, _w, _h, st) => {
            for (let db = LO; db <= 0; db += 12) { g.strokeStyle = DC.grid; g.beginPath(); g.moveTo(X(db) + 0.5, pad); g.lineTo(X(db) + 0.5, N - pad); g.moveTo(pad, Y(db) + 0.5); g.lineTo(N - pad, Y(db) + 0.5); g.stroke(); }
            g.strokeStyle = DC.grid2; g.setLineDash([3, 4]); g.beginPath(); g.moveTo(X(LO), Y(LO)); g.lineTo(X(0), Y(0)); g.stroke(); g.setLineDash([]);
            const tx = X(card.p.threshold); g.strokeStyle = DC.warn + '88'; g.beginPath(); g.moveTo(tx + 0.5, pad); g.lineTo(tx + 0.5, N - pad); g.stroke();
            g.save(); g.beginPath(); g.rect(pad, pad, span, span); g.clip();
            g.beginPath(); for (let db = LO; db <= 0; db += 0.5) { if (db === LO) g.moveTo(X(db), Y(out(db))); else g.lineTo(X(db), Y(out(db))); }
            g.strokeStyle = card.d.bypass ? DC.faint : C.curve; g.lineWidth = 1.8; g.stroke(); g.lineWidth = 1;
            const m = card.meter, keyed = card.d.sidechain && get().project?.tracks.find((x) => x.id === card.d.sidechain);
            if (keyed) { g.fillStyle = DC.cyan; g.font = '11px system-ui'; g.fillText(`keyed by ${keyed.name}`, pad + 3, N - pad - 8); g.font = MONO10; }
            // (with a sidechain the detector listens to the other track, whose level is not shown here)
            if (m && m.in > LO && !keyed) {
              // the level the detector sees right now, and where it comes out
              const o = m.in - m.gr + card.p.makeup;
              g.strokeStyle = DC.cyan + '66'; g.beginPath(); g.moveTo(X(m.in), N - pad); g.lineTo(X(m.in), Y(o)); g.lineTo(pad, Y(o)); g.stroke();
              g.beginPath(); g.arc(X(m.in), Y(o), 4, 0, 7); g.fillStyle = DC.cyan; g.fill();
            }
            g.restore();
            const on = st.active || st.hover;
            dot(g, tx, Y(out(card.p.threshold)), DC.warn, on === 'thr'); dot(g, X(0), clamp(Y(out(0)), pad, N - pad), DC.pink, on === 'ratio');
            g.fillStyle = on === 'ratio' ? DC.pink : on ? DC.warn : DC.faint; g.font = '11px system-ui';
            g.fillText(on === 'ratio' ? `ratio ${trim(card.p.ratio, 1)}:1` : on ? `threshold ${trim(card.p.threshold, 1)} dB` : 'in → out', pad + 3, pad + 8);
          }}
          interact={{
            handles: () => [{ key: 'ratio', x: X(0), y: clamp(Y(out(0)), pad, N - pad), names: ['ratio'], cursor: 'ns-resize' }, { key: 'thr', x: X(card.p.threshold), y: Y(out(card.p.threshold)), names: ['threshold'], cursor: 'ew-resize' }],
            move: (hd, x, y) => {
              if (hd.key === 'thr') return { threshold: +xd(x).toFixed(1) };
              const thr = Math.min(card.p.threshold, -1), slope = clamp((card.p.makeup - ydb(y)) / -thr, 0, 0.95);
              return { ratio: +clamp(1 / (1 - slope), 1, 20).toFixed(2) };
            },
            dbl: (hd) => (hd.key === 'thr' ? { threshold: card.param('threshold')!.default } : { ratio: card.param('ratio')!.default }),
          }} />
        <Display card={card} w={292} h={N} live title="The last few seconds: level going in (grey), level coming out (blue line), gain reduction (pink, from the top). Dashed line: threshold."
          draw={(g, w, h) => {
            const y = history(g, w, h, card, { top: 6, bot: -60 });
            const ty = Math.round(y(card.p.threshold)) + 0.5; g.strokeStyle = DC.warn; g.setLineDash([4, 4]); g.beginPath(); g.moveTo(0, ty); g.lineTo(w, ty); g.stroke(); g.setLineDash([]);
            grText(g, w, card);
            if (!card.hist.length) { g.fillStyle = DC.faint; g.font = '11px system-ui'; g.fillText('Play to see level in (grey), out (blue) and gain reduction (pink)', 30, h / 2); }
          }} />
      </div>
      <Row className="wrap">{['threshold', 'ratio', 'attack', 'release', 'knee', 'makeup', 'mix'].map((n) => <Knob key={n} card={card} name={n} />)}</Row>
    </>
  );
}
export function LimiterPanel({ card }: P) {
  const W = 340, Hh = 170, TOP = 12, BOT = -36;
  const Y = (db: number) => (TOP - clamp(db, BOT, TOP)) / (TOP - BOT) * Hh, yd = (y: number) => TOP - y / Hh * (TOP - BOT);
  return (
    <>
      <Display card={card} w={W} h={Hh} live title={'Grey: the level pushed into the limiter (input plus gain). Blue line: the output. Pink from the top: how much is taken off.\nDrag the red line to set the ceiling.'}
        draw={(g, w, h, st) => {
          history(g, w, h, card, { top: TOP, bot: BOT, offset: card.p.gain });
          const on = st.active || st.hover, cy = Math.round(Y(card.p.ceiling)) + 0.5;
          g.strokeStyle = DC.err; g.lineWidth = on ? 2 : 1.2; g.beginPath(); g.moveTo(0, cy); g.lineTo(w, cy); g.stroke(); g.lineWidth = 1;
          dot(g, w - 12, cy, DC.err, !!on);
          g.fillStyle = DC.err; g.font = '11px system-ui'; g.fillText(`ceiling ${trim(card.p.ceiling, 1)} dB`, 34, cy - 9);
          grText(g, w - 20, card);
          if (!card.hist.length) { g.fillStyle = DC.faint; g.fillText('Play to see the level pushed into the limiter and what it shaves off', 34, h - 14); }
        }}
        interact={{
          handles: () => [{ key: 'ceil', x: W - 12, y: Y(card.p.ceiling), names: ['ceiling'], cursor: 'ns-resize' }],
          grab: (x, y) => (Math.abs(y - Y(card.p.ceiling)) < 7 ? { key: 'ceil', x, y: Y(card.p.ceiling), names: ['ceiling'], cursor: 'ns-resize' } : null),
          move: (_hd, _x, y) => ({ ceiling: +clamp(yd(y), -12, 0).toFixed(1) }),
          dbl: () => ({ ceiling: card.param('ceiling')!.default }),
        }} />
      <Row><Knob card={card} name="gain" /><Knob card={card} name="ceiling" /><Knob card={card} name="release" /></Row>
    </>
  );
}
export function SaturatorPanel({ card }: P) {
  const N = 170;
  const shape = (mode: number, x: number) => (mode === 1 ? ((x = clamp(x, -1.5, 1.5)), x - x * x * x * (4 / 27)) : mode === 2 ? clamp(x, -1, 1) : mode === 3 ? (Math.tanh(x + 0.2) - Math.tanh(0.2)) * 1.05 : Math.tanh(x));
  const f = (x: number) => { const pre = Math.pow(10, card.p.drive / 20), post = Math.pow(10, card.p.output / 20) / Math.pow(Math.max(1, pre), 0.6); const wet = shape(Math.round(card.p.mode), x * pre) * post; return x * (1 - card.p.mix) + wet * card.p.mix; };
  const Px = (v: number) => N / 2 + v * (N / 2 - 8), Q = (v: number) => N / 2 - clamp(v, -1.15, 1.15) * (N / 2 - 8);
  return (
    <>
      <div className="hrow">
        <Display card={card} w={N} h={N} live title={'What goes in (across) against what comes out (up). The pink part is where the signal is right now.\nDrag up or down to change the drive.'}
          draw={(g) => {
            g.strokeStyle = DC.grid; g.beginPath(); g.moveTo(N / 2 + 0.5, 0); g.lineTo(N / 2 + 0.5, N); g.moveTo(0, N / 2 + 0.5); g.lineTo(N, N / 2 + 0.5); g.stroke();
            g.strokeStyle = DC.grid2; g.setLineDash([3, 4]); g.beginPath(); g.moveTo(Px(-1), Q(-1)); g.lineTo(Px(1), Q(1)); g.stroke(); g.setLineDash([]);
            const line = (a: number, b: number) => { g.beginPath(); for (let i = 0; i <= 80; i++) { const x = a + (b - a) * i / 80; if (i) g.lineTo(Px(x), Q(f(x))); else g.moveTo(Px(x), Q(f(x))); } };
            line(-1, 1); g.strokeStyle = card.d.bypass ? DC.faint : C.curve; g.lineWidth = 1.6; g.stroke();
            // the part of the curve the signal is reaching right now
            const lvl = card.meter ? Math.min(1, Math.pow(10, card.meter.in / 20)) : 0;
            if (lvl > 0.003) { line(-lvl, lvl); g.strokeStyle = DC.pink; g.lineWidth = 3; g.stroke(); }
            g.lineWidth = 1; g.fillStyle = DC.faint; g.font = '11px system-ui'; g.fillText('in → out', 6, 11);
          }}
          interact={{ handles: () => [], grab: (x, y) => ({ key: 'drive', x, y, names: ['drive'], cursor: 'ns-resize' }), move: (_hd, _x, y, _e, d) => ({ drive: +clamp(d.start.drive + (d.y0 - y) / 4, 0, 36).toFixed(1) }) }} />
        <Display card={card} w={190} h={N}
          draw={(g, w, h) => {
            g.strokeStyle = DC.grid; g.beginPath(); g.moveTo(0, h / 2 + 0.5); g.lineTo(w, h / 2 + 0.5); g.stroke();
            const amp = h / 2 - 14, wave = (fn: (x: number) => number, col: string, lw: number) => { g.beginPath(); for (let x = 0; x <= w; x++) { const y = h / 2 - clamp(fn(Math.sin(x / w * 4 * Math.PI) * 0.9), -1.15, 1.15) * amp; if (x) g.lineTo(x, y); else g.moveTo(x, y); } g.strokeStyle = col; g.lineWidth = lw; g.stroke(); g.lineWidth = 1; };
            wave((x) => x, DC.grid2, 1); wave(f, card.d.bypass ? DC.faint : DC.cyan, 1.6);
            g.fillStyle = DC.faint; g.font = '11px system-ui'; g.fillText('a loud sine, before and after', 6, 11);
          }} />
      </div>
      <Row className="wrap"><Seg card={card} name="mode" /><Knob card={card} name="drive" /><Knob card={card} name="mix" /><Knob card={card} name="output" /></Row>
    </>
  );
}

// ------------------------------------------------------------ time effects
export function ReverbPanel({ card }: P) {
  const W = 440, Hh = 160, L = 10, B = Hh - 16, T = 14;
  const scale = useRef(0); // seconds across the display; frozen while dragging so the point follows the pointer
  const total = () => card.p.predelay / 1000 + card.p.decay;
  const span = () => scale.current || Math.max(1, total() * 1.3);
  const X = (t: number) => L + t / span() * (W - L - 10);
  return (
    <>
      <Display card={card} w={W} h={Hh}
        draw={(g, w, _h, st) => {
          if (!st.active) scale.current = 0;
          const sp = span(), pd = card.p.predelay / 1000, dec = card.p.decay;
          const tick = sp > 12 ? 4 : sp > 6 ? 2 : sp > 2.5 ? 1 : 0.5;
          for (let t = 0; t <= sp; t += tick) { const x = Math.round(X(t)) + 0.5; g.strokeStyle = DC.grid; g.beginPath(); g.moveTo(x, T); g.lineTo(x, B); g.stroke(); g.fillStyle = DC.faint; g.fillText(trim(t, 1) + ' s', x + 3, Hh - 6); }
          g.strokeStyle = DC.grid2; g.beginPath(); g.moveTo(L, B + 0.5); g.lineTo(w, B + 0.5); g.stroke();
          // the dry hit, then the tail: low frequencies (outline) outlast highs (fill) as damping rises
          g.fillStyle = DC.text; g.fillRect(X(0) - 1, T, 2, B - T);
          const env = (t: number, d: number) => Math.pow(10, -3 * t / d), hf = dec * (1 - 0.75 * card.p.damping);
          const shape = (d: number) => { g.beginPath(); g.moveTo(X(pd), B); for (let x = X(pd); x <= w; x += 2) { const t = (x - X(pd)) / (W - L - 10) * sp; g.lineTo(x, B - env(t, d) * (B - T) * 0.92); } g.lineTo(w, B); g.closePath(); };
          const col = card.d.bypass ? DC.faint : DC.cyan;
          shape(hf); g.globalAlpha = 0.15 + 0.5 * card.p.mix; g.fillStyle = col; g.fill(); g.globalAlpha = 1;
          // reflections: denser in a small room, sparser and later in a large one
          let seed = 7; const rnd = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
          const n = Math.round(90 - 50 * card.p.size); g.strokeStyle = col; g.globalAlpha = 0.5; g.beginPath();
          for (let i = 0; i < n; i++) { const t = Math.pow(rnd(), 1.2 + card.p.size) * dec * 0.9; const a = env(t, hf) * (0.35 + 0.65 * rnd()); const x = Math.round(X(pd + t)) + 0.5; if (x < w) { g.moveTo(x, B); g.lineTo(x, B - a * (B - T) * 0.92); } }
          g.stroke(); g.globalAlpha = 1;
          shape(dec); g.strokeStyle = col; g.lineWidth = 1.5; g.stroke(); g.lineWidth = 1;
          const on = st.active || st.hover;
          dot(g, X(pd), B, DC.warn, on === 'pre'); dot(g, Math.min(w - 8, X(pd + dec)), B, DC.pink, on === 'dec');
          g.fillStyle = on === 'pre' ? DC.warn : on ? DC.pink : DC.faint; g.font = '11px system-ui';
          g.fillText(on === 'pre' ? `pre-delay ${trim(card.p.predelay, 0)} ms` : on ? `decay ${trim(dec, 2)} s` : 'Drag the orange point for pre-delay, the pink one for decay time', L + 8, 9);
        }}
        interact={{
          handles: () => [{ key: 'dec', x: Math.min(W - 8, X(total())), y: B, names: ['decay'], cursor: 'ew-resize' }, { key: 'pre', x: X(card.p.predelay / 1000), y: B, names: ['predelay'], cursor: 'ew-resize' }],
          move: (hd, x) => {
            if (!scale.current) scale.current = span();
            const t = (x - L) / (W - L - 10) * scale.current;
            return hd.key === 'pre' ? { predelay: +clamp(t * 1000, 0, 200).toFixed(0) } : { decay: +clamp(t - card.p.predelay / 1000, 0.1, 20).toFixed(2) };
          },
          dbl: (hd) => (hd.key === 'pre' ? { predelay: card.param('predelay')!.default } : { decay: card.param('decay')!.default }),
        }} />
      <Row className="wrap">{([['size'], ['decay'], ['predelay', 'pre-delay'], ['damping'], ['low_cut', 'low cut'], ['width'], ['modulation', 'mod'], ['mix']] as [string, string?][]).map(([n, l]) => <Knob key={n} card={card} name={n} label={l} />)}</Row>
    </>
  );
}
const SYNC_BEATS: Record<string, number> = { off: 0, '1/16': 0.25, '1/8t': 1 / 3, '1/8': 0.5, '1/8.': 0.75, '1/4': 1, '1/4.': 1.5, '1/2': 2, '3/16': 0.75 };
export function DelayPanel({ card }: P) {
  useCard(card);
  const W = 430, Hh = 168, L = 8, PW = W - 16, BAND = 18, MID = (Hh - BAND - 12) / 2 + 2, AMP = MID - 12, BEATS = 8;
  const opts = card.param('sync')?.options || ['off'];
  const synced = () => Math.round(card.p.sync) !== 0;
  const beats = () => (synced() ? SYNC_BEATS[opts[Math.round(card.p.sync)]] ?? 1 : card.p.time_ms / 1000 * tempo() / 60);
  const X = (b: number) => L + b / BEATS * PW;
  const by = Hh - BAND + 3, bx = (f: number) => L + Math.log(f / 20) / Math.log(1000) * PW, bf = (x: number) => 20 * Math.pow(1000, clamp((x - L) / PW, 0, 1));
  return (
    <>
      <Display card={card} w={W} h={Hh}
        draw={(g, _w, _h, st) => {
          const Tb = beats(), fb = card.p.feedback, pp = card.p.ping_pong >= 0.5, col = card.d.bypass ? DC.faint : DC.cyan;
          for (let b = 0; b <= BEATS; b++) { const x = Math.round(X(b)) + 0.5; g.strokeStyle = b % 4 === 0 ? DC.grid2 : DC.grid; g.beginPath(); g.moveTo(x, 12); g.lineTo(x, 2 * MID - 12); g.stroke(); }
          g.strokeStyle = DC.grid2; g.beginPath(); g.moveTo(L, MID + 0.5); g.lineTo(W - 8, MID + 0.5); g.stroke();
          g.fillStyle = DC.faint; g.fillText('L', W - 14, MID - AMP + 4); g.fillText('R', W - 14, MID + AMP - 4);
          g.fillStyle = DC.text; g.fillRect(X(0) - 1.5, MID - AMP, 3, 2 * AMP);
          for (let k = 1, a = 1; k <= 64 && a > 0.015 && k * Tb <= BEATS; k++, a *= fb) {
            const x = X(k * Tb), hgt = a * AMP, left = !pp || k % 2 === 1, right = !pp || k % 2 === 0;
            // repeats lose highs and lows in the feedback path, so they are drawn dimmer each time
            g.globalAlpha = (0.35 + 0.65 * Math.pow(0.8, k - 1)) * (0.4 + 0.6 * card.p.mix); g.fillStyle = col;
            if (left) g.fillRect(x - 2, MID - hgt, 4, hgt); if (right) g.fillRect(x - 2, MID, 4, hgt);
          }
          g.globalAlpha = 1;
          const on = st.active || st.hover;
          dot(g, X(Tb), MID - AMP, DC.pink, on === 'time');
          if (2 * Tb <= BEATS) dot(g, X(2 * Tb), pp ? MID + fb * AMP : MID - fb * AMP, DC.warn, on === 'fb');
          // the band that survives in the repeats
          g.fillStyle = DC.grid; g.fillRect(L, by, PW, 8); g.fillStyle = col + '88'; g.fillRect(bx(card.p.low_cut), by, Math.max(2, bx(card.p.high_cut) - bx(card.p.low_cut)), 8);
          dot(g, bx(card.p.low_cut), by + 4, DC.ok, on === 'lc', 4); dot(g, bx(card.p.high_cut), by + 4, DC.ok, on === 'hc', 4);
          g.font = '11px system-ui'; g.fillStyle = on === 'fb' ? DC.warn : on === 'lc' || on === 'hc' ? DC.ok : on ? DC.pink : DC.faint;
          const time = synced() ? `${opts[Math.round(card.p.sync)]} note` : `${trim(card.p.time_ms, 0)} ms`;
          g.fillText(on === 'fb' ? `feedback ${Math.round(fb * 100)}%` : on === 'lc' || on === 'hc' ? `repeats keep ${fmtHz(card.p.low_cut)} – ${fmtHz(card.p.high_cut)}` : on ? `time ${time}` : `${time} · two bars shown · drag the first echo for time, the second for feedback`, L + 8, 7);
        }}
        interact={{
          handles: () => {
            const Tb = beats(), pp = card.p.ping_pong >= 0.5, hs: Handle[] = [{ key: 'time', x: X(Tb), y: MID - AMP, names: ['sync', 'time_ms'], cursor: 'ew-resize' }];
            if (2 * Tb <= BEATS) hs.push({ key: 'fb', x: X(2 * Tb), y: pp ? MID + card.p.feedback * AMP : MID - card.p.feedback * AMP, names: ['feedback'], cursor: 'ns-resize' });
            hs.push({ key: 'lc', x: bx(card.p.low_cut), y: by + 4, names: ['low_cut'], cursor: 'ew-resize', r: 9 }, { key: 'hc', x: bx(card.p.high_cut), y: by + 4, names: ['high_cut'], cursor: 'ew-resize', r: 9 });
            return hs;
          },
          move: (hd, x, y) => {
            if (hd.key === 'fb') return { feedback: +clamp(Math.abs(y - MID) / AMP, 0, 0.95).toFixed(2) };
            if (hd.key === 'lc') return { low_cut: tidy(card.param('low_cut')!, Math.min(bf(x), card.p.high_cut)) };
            if (hd.key === 'hc') return { high_cut: tidy(card.param('high_cut')!, Math.max(bf(x), card.p.low_cut)) };
            const b = clamp((x - L) / PW * BEATS, 0.02, BEATS);
            if (!synced()) return { time_ms: +clamp(b * 60 / tempo() * 1000, 1, 2000).toFixed(0) };
            // snap to the nearest note value
            let best = 1; for (let i = 1; i < opts.length; i++) if (Math.abs((SYNC_BEATS[opts[i]] ?? 9) - b) < Math.abs((SYNC_BEATS[opts[best]] ?? 9) - b) - 1e-9) best = i;
            return { sync: best };
          },
        }} />
      <Row className="wrap">
        <div className="vcol"><Seg card={card} name="sync" /><Toggle card={card} name="ping_pong" label="Ping-pong" /></div>
        <Knob card={card} name="time_ms" label="time (free)" off={synced()} /><Knob card={card} name="feedback" /><Knob card={card} name="low_cut" label="low cut" /><Knob card={card} name="high_cut" label="high cut" /><Knob card={card} name="mix" />
      </Row>
    </>
  );
}
export function ChorusPanel({ card }: P) {
  const t0 = useRef(performance.now());
  return (
    <>
      <Display card={card} w={250} h={130} anim title="Each line is one chorus voice: its delay time drifting up and down. Depth sets how far, rate how fast."
        draw={(g, w, h) => {
          // delay time of the three voices over time; they chase each other a third of a cycle apart
          const ph0 = ((performance.now() - t0.current) / 1000 * card.p.rate) % 1, mid = h / 2 + 4, amp = (h / 2 - 16) * card.p.depth, cols = [DC.cyan, DC.pink, DC.ok];
          g.strokeStyle = DC.grid2; g.beginPath(); g.moveTo(0, mid + 0.5); g.lineTo(w, mid + 0.5); g.stroke();
          for (let k = 0; k < 3; k++) {
            const y = (x: number) => mid - Math.sin(2 * Math.PI * (ph0 + k / 3 - (w - x) / w * 1.5)) * amp;
            g.beginPath(); for (let x = 0; x <= w - 14; x += 2) { if (x) g.lineTo(x, y(x)); else g.moveTo(x, y(x)); }
            g.strokeStyle = card.d.bypass ? DC.faint : cols[k]; g.globalAlpha = 0.35 + 0.65 * card.p.mix; g.lineWidth = 1.5; g.stroke(); g.globalAlpha = 1; g.lineWidth = 1;
            dot(g, w - 12, y(w - 12), card.d.bypass ? DC.faint : cols[k], false, 3.5);
          }
          g.fillStyle = DC.faint; g.font = '11px system-ui'; g.fillText(`3 voices · 12 ± ${trim(card.p.depth * 6, 1)} ms`, 6, 10);
        }} />
      <Row><Knob card={card} name="rate" /><Knob card={card} name="depth" /><Knob card={card} name="mix" /></Row>
    </>
  );
}

// ------------------------------------------------------------ width and gain
export function WidthPanel({ card }: P) {
  const W = 250, Hh = 164, cx = W / 2, cy = 116, R = 96;
  return (
    <>
      <Display card={card} w={W} h={Hh} live title={'Blue fan: the width setting (drag left or right). Pink: how wide the output really is.\nCorrelation below zero means parts of the sound cancel on a mono speaker.'}
        draw={(g) => {
          const col = card.d.bypass ? DC.faint : DC.cyan;
          g.strokeStyle = DC.grid2; g.beginPath(); g.arc(cx, cy, R, Math.PI, 0); g.closePath(); g.stroke();
          g.strokeStyle = DC.grid; g.beginPath(); for (const a of [45, 90, 135]) { g.moveTo(cx, cy); g.lineTo(cx - R * Math.cos(a * Math.PI / 180), cy - R * Math.sin(a * Math.PI / 180)); } g.stroke();
          g.fillStyle = DC.faint; g.fillText('L', cx - R - 1, cy + 9); g.fillText('R', cx + R - 6, cy + 9); g.fillText('mono', cx - 12, cy - R - 7);
          // the fan opens with the width setting: shut = mono, quarter circle = unchanged, flat = extra wide
          const half = card.p.width / 2 * Math.PI / 2;
          g.beginPath(); g.moveTo(cx, cy); g.arc(cx, cy, R - 4, -Math.PI / 2 - half, -Math.PI / 2 + half); g.closePath(); g.fillStyle = col + '30'; g.fill(); g.strokeStyle = col; g.stroke();
          if (half < 0.01) { g.strokeStyle = col; g.lineWidth = 2; g.beginPath(); g.moveTo(cx, cy); g.lineTo(cx, cy - R + 4); g.stroke(); g.lineWidth = 1; }
          const m = card.meter;
          if (m && m.out > -70) {
            // how wide the sound coming out actually is
            const side = m.side ?? 0;
            card.wsm = (card.wsm ?? 0) + (Math.atan2(Math.sqrt(side), Math.sqrt(Math.max(0, 1 - side))) - (card.wsm ?? 0)) * 0.2;
            g.beginPath(); g.moveTo(cx, cy); g.arc(cx, cy, R * 0.72, -Math.PI / 2 - card.wsm, -Math.PI / 2 + card.wsm); g.closePath(); g.fillStyle = C.widthFill; g.fill();
          }
          if (card.p.bass_mono > 10) { g.fillStyle = DC.warn; g.fillRect(cx - 2, cy - 30, 4, 30); g.fillText(`mono below ${fmtHz(card.p.bass_mono)}`, cx + 8, cy - 10); }
          // phase correlation: +1 mono, 0 wide, below 0 parts cancel when summed to mono
          const y = Hh - 22, x0 = 26, x1 = W - 26; g.fillStyle = DC.grid; g.fillRect(x0, y, x1 - x0, 6); g.fillStyle = DC.err + '55'; g.fillRect(x0, y, (x1 - x0) / 2, 6);
          g.fillStyle = DC.faint; g.fillText('−1', 6, y + 3); g.fillText('+1', x1 + 5, y + 3); g.fillText('correlation', x0, y + 15);
          if (m && m.out > -70) { card.csm = (card.csm ?? 1) + ((m.corr ?? 1) - (card.csm ?? 1)) * 0.2; g.fillStyle = card.csm < 0 ? DC.err : DC.ok; g.fillRect(x0 + (card.csm + 1) / 2 * (x1 - x0) - 2, y - 3, 4, 12); }
          g.fillStyle = DC.faint; g.font = '11px system-ui'; g.fillText(`width ${Math.round(card.p.width * 100)}%`, 6, 10);
        }}
        interact={{ handles: () => [], grab: (x, y) => (y < cy + 6 ? { key: 'w', x, y, names: ['width'], cursor: 'ew-resize' } : null), move: (_hd, x, _y, _e, d) => ({ width: +clamp(d.start.width + (x - d.x0) / 70, 0, 2).toFixed(2) }), dbl: () => ({ width: 1 }) }} />
      <Row><Knob card={card} name="width" /><Knob card={card} name="bass_mono" label="bass mono" fmt={(v) => (v <= 10 ? 'off' : fmtHz(v))} /></Row>
    </>
  );
}
function MeterPair({ card, hgt }: P & { hgt: number }) {
  return (
    <Display card={card} w={46} h={hgt} live title="Peak level before and after this device"
      draw={(g, w, h) => {
        const m = card.meter, y = (db: number) => 6 + (6 - clamp(db, -60, 6)) / 66 * (h - 20);
        const msm = card.msm || (card.msm = [-120, -120]);
        [m ? m.in : -120, m ? m.out : -120].forEach((db, i) => {
          msm[i] = db > msm[i] ? db : msm[i] - 1.2;
          const x = 6 + i * 20, v = msm[i];
          g.fillStyle = DC.grid; g.fillRect(x, 6, 12, h - 20);
          if (v > -60) { g.fillStyle = v > 0 ? DC.err : v > -6 ? DC.warn : i ? DC.cyan : DC.dim; g.fillRect(x, y(v), 12, h - 14 - y(v)); }
          g.fillStyle = DC.faint; g.fillText(i ? 'out' : 'in', x - 1, h - 6);
        });
        g.strokeStyle = DC.bg; g.beginPath(); g.moveTo(4, y(0) + 0.5); g.lineTo(w - 4, y(0) + 0.5); g.stroke();
      }} />
  );
}
export function GainPanel({ card }: P) {
  return <div className="hrow"><Knob card={card} name="gain" big /><MeterPair card={card} hgt={120} /></div>;
}

// -------------------------------------------------------------- instruments
/** Envelope you shape by dragging its corners. `n` = [attack, decay, sustain, release] names. */
function AdsrView({ card, n, W, Hh, col }: P & { n: string[]; W: number; Hh: number; col: string }) {
  const [A, D, Su, R] = n.map((x) => card.param(x));
  if (!A || !D || !Su || !R) return null;
  const x0 = 8, top = 16, bot = Hh - 8, segW = (W - 16) * 0.27, hold = (W - 16) * 0.19;
  const tw = (p: typeof A) => segW * Math.cbrt(clamp(card.p[p.name] / p.max, 0, 1)), tv = (p: typeof A, px: number) => +(p.max * clamp(px / segW, 0, 1) ** 3).toPrecision(3);
  const pts = () => { const a = x0 + tw(A), d = a + tw(D), sy = bot - card.p[Su.name] * (bot - top), s = d + hold, r = s + tw(R); return { a, d, sy, s, r }; };
  return (
    <div className="env">
      <Display card={card} w={W} h={Hh} title="Drag the corners: attack time, decay time and sustain level, release time."
        draw={(g, _w, _h, st) => {
          const p = pts(), c = card.d.bypass ? DC.faint : col;
          g.strokeStyle = DC.grid; g.beginPath(); for (const x of [p.a, p.d, p.s]) { g.moveTo(Math.round(x) + 0.5, top); g.lineTo(Math.round(x) + 0.5, bot); } g.stroke();
          const path = () => {
            g.beginPath(); g.moveTo(x0, bot); g.lineTo(p.a, top);
            for (let i = 1; i <= 16; i++) { const t = i / 16; g.lineTo(p.a + (p.d - p.a) * t, p.sy + (top - p.sy) * Math.exp(-4.6 * t)); }
            g.lineTo(p.d, p.sy); g.lineTo(p.s, p.sy);
            for (let i = 1; i <= 16; i++) { const t = i / 16; g.lineTo(p.s + (p.r - p.s) * t, bot - (bot - p.sy) * Math.exp(-4.6 * t)); }
            g.lineTo(p.r, bot);
          };
          path(); g.closePath(); g.fillStyle = c + '2a'; g.fill(); path(); g.strokeStyle = c; g.lineWidth = 1.6; g.stroke(); g.lineWidth = 1;
          const on = st.active || st.hover;
          dot(g, p.a, top, c, on === 'a', 4); dot(g, p.d, p.sy, c, on === 'd', 4); dot(g, p.r, bot, c, on === 'r', 4);
          g.fillStyle = on ? c : DC.faint; g.font = '11px system-ui';
          g.fillText(on === 'a' ? `attack ${fmtVal(A, card.p[A.name])}` : on === 'd' ? `decay ${fmtVal(D, card.p[D.name])} · sustain ${fmtVal(Su, card.p[Su.name])}` : on === 'r' ? `release ${fmtVal(R, card.p[R.name])}` : 'note on', x0, 7);
          if (!on) g.fillText('off', p.s - 8, 7);
        }}
        interact={{
          handles: () => { const p = pts(); return [{ key: 'd', x: p.d, y: p.sy, names: [D.name, Su.name] }, { key: 'a', x: p.a, y: top, names: [A.name], cursor: 'ew-resize' }, { key: 'r', x: p.r, y: bot, names: [R.name], cursor: 'ew-resize' }]; },
          move: (hd, x, y) => {
            const p = pts();
            if (hd.key === 'a') return { [A.name]: tv(A, x - x0) };
            if (hd.key === 'r') return { [R.name]: tv(R, x - p.s) };
            return { [D.name]: tv(D, x - p.a), [Su.name]: +clamp((bot - y) / (bot - top), 0, 1).toFixed(2) };
          },
        }} />
      <Row className="minis">{n.map((x, i) => <Knob key={x} card={card} name={x} mini label={'ADSR'[i]} color={col} />)}</Row>
    </div>
  );
}
function OscView({ card, i }: P & { i: number }) {
  const wave = (t: number, ph: number, pw: number) => (t === 1 ? (ph < pw ? 1 : -1) : t === 2 ? 1 - 4 * Math.abs(ph - 0.5) : t === 3 ? Math.sin(2 * Math.PI * ph) : 2 * ph - 1);
  return (
    <Display card={card} w={96} h={52}
      draw={(g, w, h) => {
        const t = Math.round(card.p[`osc${i}_wave`]), lvl = card.p[`osc${i}_level`], pw = card.p.pulse_width;
        g.strokeStyle = DC.grid; g.beginPath(); g.moveTo(0, h / 2 + 0.5); g.lineTo(w, h / 2 + 0.5); g.stroke();
        g.beginPath(); for (let x = 0; x <= w; x++) { const ph = (x / w * 2) % 1; const y = h / 2 - wave(t, ph, pw) * (h / 2 - 7) * (0.25 + 0.75 * lvl); if (x) g.lineTo(x, y); else g.moveTo(x, y); }
        g.strokeStyle = lvl > 0 ? (i === 1 ? DC.cyan : DC.pink) : DC.faint; g.lineWidth = 1.5; g.stroke(); g.lineWidth = 1;
        if (lvl <= 0) { g.fillStyle = DC.faint; g.fillText('off', 4, 8); }
      }} />
  );
}
export function SynthPanel({ card }: P) {
  return (
    <>
      <div className="hrow">
        {[1, 2].map((i) => (
          <Sec key={i} title={`Oscillator ${i}`}>
            <Row>
              <div className="vcol"><OscView card={card} i={i} /><Seg card={card} name={`osc${i}_wave`} icons /></div>
              <Knob card={card} name={`osc${i}_octave`} label="octave" /><Knob card={card} name={`osc${i}_semi`} label="semi" /><Knob card={card} name={`osc${i}_fine`} label="fine" /><Knob card={card} name={`osc${i}_level`} label="level" color={i === 1 ? DC.cyan : DC.pink} />
            </Row>
          </Sec>
        ))}
        <Sec title="Mix"><Row><Knob card={card} name="pulse_width" label="pulse width" /><Knob card={card} name="sub_level" label="sub" /><Knob card={card} name="noise_level" label="noise" /></Row></Sec>
        <Sec title="Unison"><Row><Knob card={card} name="unison" label="voices" /><Knob card={card} name="detune" /><Knob card={card} name="spread" /></Row></Sec>
        <Sec title="Output"><Row><Knob card={card} name="glide" /><Knob card={card} name="vel_sens" label="velocity" /><Knob card={card} name="level" /><Toggle card={card} name="mono" label="Mono" /></Row></Sec>
      </div>
      <div className="hrow">
        <Sec title="Filter">
          <div className="hrow">
            <FilterView card={card} W={300} Hh={150} n={{ type: 'filter_type', cutoff: 'cutoff', res: 'resonance', slope: 'filter_slope', env: 'env_amount', lfo: 'lfo_cutoff' }} />
            <div className="vcol">
              <div className="hrow tight"><Seg card={card} name="filter_type" icons /><Seg card={card} name="filter_slope" labels={['12 dB', '24 dB']} /></div>
              <Row className="wrap"><Knob card={card} name="cutoff" /><Knob card={card} name="resonance" /><Knob card={card} name="env_amount" label="envelope" color={DC.warn} /><Knob card={card} name="key_track" label="key track" /><Knob card={card} name="vel_cutoff" label="velocity" /></Row>
            </div>
          </div>
        </Sec>
        <Sec title="Amp envelope"><div className="vcol"><AdsrView card={card} n={['attack', 'decay', 'sustain', 'release']} W={210} Hh={106} col={DC.cyan} /><Row><Knob card={card} name="key_decay" label="key → decay" /></Row></div></Sec>
        <Sec title="Filter envelope"><AdsrView card={card} n={['f_attack', 'f_decay', 'f_sustain', 'f_release']} W={210} Hh={106} col={DC.warn} /></Sec>
        <Sec title="LFO"><Row className="wrap2"><Knob card={card} name="lfo_rate" label="rate" /><Knob card={card} name="lfo_pitch" label="→ pitch" /><Knob card={card} name="lfo_cutoff" label="→ cutoff" color={DC.ok} /><Knob card={card} name="lfo_pw" label="→ pulse w." /></Row></Sec>
      </div>
    </>
  );
}

const PADS: [number, string, string[]][] = [
  [49, 'Crash', ['cymbal_level']], [51, 'Ride', ['cymbal_level']], [46, 'Open hat', ['ohat_decay', 'hat_level']], [42, 'Hat', ['hat_decay', 'hat_level']],
  [48, 'Tom hi', ['tom_tune', 'tom_decay', 'tom_level']], [45, 'Tom mid', ['tom_tune', 'tom_decay', 'tom_level']], [41, 'Tom lo', ['tom_tune', 'tom_decay', 'tom_level']], [56, 'Cowbell', ['perc_level']],
  [36, 'Kick', ['kick_tune', 'kick_decay', 'kick_punch', 'kick_level']], [38, 'Snare', ['snare_tune', 'snare_decay', 'snare_noise', 'snare_level']], [39, 'Clap', ['clap_decay', 'clap_level']], [37, 'Rim', ['perc_level']],
];
const SHARED: Record<string, string> = { cymbal_level: 'crash and ride', hat_level: 'both hats', tom_tune: 'all toms', tom_decay: 'all toms', tom_level: 'all toms', perc_level: 'rim and cowbell' };
const padSel: Record<string, number> = {}; // last pad chosen per device, kept across redraws
export function DrumsPanel({ card }: P) {
  const [sel, setSel] = useState(padSel[card.id] ?? 36);
  const [hit, setHit] = useState<number | null>(null);
  const pad = PADS.find((p) => p[0] === sel) || PADS[8];
  return (
    <div className="hrow">
      <div className="pads">
        {PADS.map(([pitch, name]) => (
          <button key={pitch} type="button" className={'pad' + (pitch === pad[0] ? ' on' : '') + (hit === pitch ? ' hit' : '')} title={`Play ${name} and show its controls`}
            onPointerDown={() => { audition(card.t.id, pitch, 110, 200); padSel[card.id] = pitch; setSel(pitch); setHit(pitch); setTimeout(() => setHit((h) => (h === pitch ? null : h)), 140); }}>
            <b>{name}</b><small>{pitchName(pitch)}</small>
          </button>
        ))}
      </div>
      <div className="vcol padside">
        <div className="sec-t">{pad[1]}</div>
        <Row>{pad[2].map((n) => <Knob key={n} card={card} name={n} label={n.replace(/^[a-z]+_/, '') + (SHARED[n] ? ' ·' : '')} note={SHARED[n] ? `Shared by ${SHARED[n]}.` : undefined} />)}</Row>
        <Row className="padout"><Knob card={card} name="level" label="kit level" /></Row>
        <Text size="xs" c="dimmed">A dot after a name means the control is shared with the neighbouring drums.</Text>
      </div>
    </div>
  );
}

interface Zone { lo: number; hi: number; root: number; vel_lo: number; vel_hi: number }
const peakCache: Record<string, { seconds: number; peaks: number[] } | 'loading'> = {};
function drawZones(g: G, w: number, h: number, zones: Zone[]) {
  const kx = (k: number) => (clamp(k, 12, 109) - 12) / 97 * w, vy = (v: number) => h - 12 - (v / 127) * (h - 14);
  for (const z of zones) {
    const x0 = kx(z.lo), x1 = kx(z.hi + 1), y0 = vy(z.vel_hi), y1 = vy(z.vel_lo - 1);
    g.fillStyle = `hsla(${(z.root * 29 + (z.vel_lo > 1 ? 40 : 0)) % 360}, 70%, 60%, .45)`; g.fillRect(x0 + 0.5, y0 + 0.5, Math.max(1, x1 - x0 - 1), Math.max(1, y1 - y0 - 1));
    const rx = (kx(z.root) + kx(z.root + 1)) / 2; g.fillStyle = C.ink; g.fillRect(rx - 0.5, y0 + 1, 1, y1 - y0 - 2);
  }
  g.fillStyle = DC.faint; g.font = '9px ui-monospace, monospace'; g.textBaseline = 'alphabetic';
  for (let c = 12; c <= 108; c += 12) { g.fillRect(kx(c), h - 11, 1, 3); g.fillText('C' + (c / 12 - 1), kx(c) + 2, h - 2); }
}
export function SamplerPanel({ card }: P) {
  useCard(card);
  const d = card.d, zones = (d.zones as Zone[] | undefined) || [], sample = typeof d.sample === 'string' ? d.sample : null;
  useEffect(() => {
    if (!sample || zones.length || peakCache[sample]) return;
    peakCache[sample] = 'loading';
    songPeaks(sample).then((pk) => { peakCache[sample] = pk; card.dirty = true; }).catch(() => {});
  }, [sample, zones.length, card]);
  const mapFolder = async () => {
    const folder = await askText('Map folder', 'Folder inside the project that holds the WAV files. Note names and velocity layers are read from the file names (C3, F#2, vl2, pp…ff).', 'samples/fm-piano');
    if (!folder) return;
    const match = await askText('Map folder', 'Only use files whose name contains (leave empty for all):', '');
    if (match === null) return;
    cmd({ cmd: 'set_device', device: d.id, zones: match ? { folder, match } : { folder } });
  };
  return (
    <div className="hrow">
      <div className="vcol">
        <Display card={card} w={330} h={106} title={zones.length ? 'Sample map: keys left to right (C0 to C8), velocity bottom to top. The white mark is each sample’s original note.' : 'The sample this instrument plays'}
          draw={(g, w, h) => {
            if (zones.length) { drawZones(g, w, h, zones); return; }
            const pk = sample ? peakCache[sample] : null;
            g.strokeStyle = DC.grid2; g.beginPath(); g.moveTo(0, h / 2 + 0.5); g.lineTo(w, h / 2 + 0.5); g.stroke();
            g.font = '11px system-ui'; g.fillStyle = DC.faint;
            if (!sample) { g.fillText('No sample yet. Set one with a command, or map a folder of WAV files.', 10, h / 2 - 12); return; }
            if (pk && pk !== 'loading' && pk.peaks?.length) {
              g.fillStyle = card.d.bypass ? DC.faint : DC.cyan;
              for (let x = 0; x < w; x++) { const a = Math.floor(x / w * pk.peaks.length), b = Math.max(a + 1, Math.floor((x + 1) / w * pk.peaks.length)); let v = 0; for (let i = a; i < b; i++) v = Math.max(v, pk.peaks[i]); g.fillRect(x, h / 2 - v * (h / 2 - 6), 1, Math.max(1, v * (h - 12))); }
              g.fillStyle = DC.faint; g.fillText(`${trim(pk.seconds, 2)} s`, w - 44, 10);
            }
            g.fillStyle = DC.dim; g.fillText(sample.split('/').pop() || sample, 6, 10);
          }} />
        <Row className="wrap">
          {!zones.length ? <Knob card={card} name="root" /> : <div className="dim small padnote">{zones.length} zones<br />each plays at its own note</div>}
          <Knob card={card} name="tune" /><Knob card={card} name="level" /><Toggle card={card} name="one_shot" label="One-shot" />
          <div className="vcol tight">
            <Button size="compact-xs" variant="default" title="Build a key and velocity map from the WAV files in a project folder" onClick={mapFolder}>Map folder…</Button>
            {zones.length > 0 && <Button size="compact-xs" variant="default" onClick={() => cmd({ cmd: 'set_device', device: d.id, zones: null })}>Clear map</Button>}
          </div>
        </Row>
      </div>
      <Sec title="Envelope"><AdsrView card={card} n={['attack', 'decay', 'sustain', 'release']} W={210} Hh={106} col={DC.cyan} /></Sec>
    </div>
  );
}

function OptionSelect({ card, name }: P & { name: string }) {
  useCard(card);
  const ref = useRef<HTMLDivElement>(null);
  useCtx(ref, () => paramMenu(card, [name]));
  const p = card.param(name)!;
  return (
    <div ref={ref} data-param={name} className="vcol tight">
      <div className="sec-t">{p.name.replace(/_/g, ' ')}</div>
      <NativeSelect size="xs" title={`${p.desc || name} (${name})`} value={String(Math.round(card.p[name]))}
        onChange={(e) => card.commit({ [name]: +e.currentTarget.value })}
        data={(p.options || []).map((o, i) => ({ value: String(i), label: o }))} />
    </div>
  );
}
export function GenericPanel({ card }: P) {
  return (
    <Row className="wrap">
      {card.spec.params.map((p) => {
        if (p.options && p.options.length === 2 && p.options[0] === 'off') return <Toggle key={p.name} card={card} name={p.name} label={p.name.replace(/_/g, ' ')} />;
        if (p.options && p.options.length <= 6) return <div key={p.name} className="vcol"><div className="sec-t">{p.name.replace(/_/g, ' ')}</div><Seg card={card} name={p.name} /></div>;
        if (p.options) return <OptionSelect key={p.name} card={card} name={p.name} />;
        return <Knob key={p.name} card={card} name={p.name} />;
      })}
    </Row>
  );
}

export const PANELS: Record<string, (p: P) => ReactNode> = {
  eq: EqPanel, compressor: CompressorPanel, limiter: LimiterPanel, reverb: ReverbPanel, delay: DelayPanel, chorus: ChorusPanel,
  saturator: SaturatorPanel, filter: FilterPanel, width: WidthPanel, gain: GainPanel, synth: SynthPanel, drums: DrumsPanel, sampler: SamplerPanel,
};
