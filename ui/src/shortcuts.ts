// Keyboard shortcuts for the whole window. The Clip and Automation tabs add their own while open.
import { useEffect } from 'react';
import { get, live, set } from './state/store';
import { overlayOpen } from './lib/ui';
import { openHelp } from './components/Help';
import { copyClip, duplicateClip, pasteClip, redo, removeSelectedClip, seek, splitClip, toggleClipMute, togglePlay, toggleRecord, undo } from './state/actions';

const typing = () => {
  const el = document.activeElement as HTMLElement | null;
  if (!el) return false;
  if (el.isContentEditable) return true;
  return ['INPUT', 'SELECT', 'TEXTAREA'].includes(el.tagName) && (el as HTMLInputElement).type !== 'range';
};
/** A dialog, menu or the palette has the keyboard. */


export function useShortcuts() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      live.shift = e.key === 'Shift' ? e.type === 'keydown' : e.shiftKey;
      live.fine = e.metaKey || e.ctrlKey;
      if (e.type !== 'keydown' || e.defaultPrevented || typing() || overlayOpen()) return;
      const mod = e.ctrlKey || e.metaKey, k = e.key.toLowerCase(), s = get();
      if (e.code === 'Space') { e.preventDefault(); togglePlay(); }
      else if (mod && k === 'z') { e.preventDefault(); if (e.shiftKey) redo(); else undo(false); }
      else if (mod && k === 'y') { e.preventDefault(); redo(); }
      else if (s.mix) { if (!mod && !e.altKey) s.mix.key(e); }
      else if (mod && k === 'd') { e.preventDefault(); duplicateClip(); }
      // clips: copy, cut, paste. Text selected on the page keeps the browser's own copy.
      else if (mod && !e.shiftKey && (k === 'c' || k === 'x') && s.sel.clip && !String(getSelection())) { e.preventDefault(); copyClip(k === 'x'); }
      else if (mod && !e.shiftKey && k === 'v' && s.clipboard) { e.preventDefault(); pasteClip(); }
      else if (mod && k === 's' && s.sel.clip) { e.preventDefault(); splitClip(true); } // a fine cut, off the 1/16 grid
      else if (mod) return;
      // the piano roll handles Delete itself when notes are selected or hovered
      else if ((e.key === 'Delete' || e.key === 'Backspace') && s.sel.clip && !(s.tab === 'roll' && (live.roll.sel.size || live.roll.hover))) { e.preventDefault(); removeSelectedClip(); }
      else if (e.key === 'Home') { seek(0); set((st) => ({ view: { ...st.view, scrollX: 0, free: false } })); }
      else if (k === 's' && s.sel.clip) splitClip(false);
      else if (e.key === '0' && s.sel.clip) toggleClipMute();
      else if (k === 'r') toggleRecord();
      else if (e.key === '?') openHelp();
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('keyup', onKey, true);
    const blur = () => { live.shift = false; live.fine = false; };
    window.addEventListener('blur', blur);
    return () => { window.removeEventListener('keydown', onKey); window.removeEventListener('keyup', onKey, true); window.removeEventListener('blur', blur); };
  }, []);
}
