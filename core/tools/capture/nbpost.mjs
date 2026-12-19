// The no-browser route's last step: the renderer (the engine's own, crates/html) wrote capture.json and media.json
// (each frame's media samples) into the capture folder; this turns the samples into audio clips (audio.mjs), saves
// each local sound file once (audio_<n>.<ext>), and writes source.json, as capture.mjs does for the browser route.
// capture.mjs runs it with Node after `appa-nobrowser --capture`; the engine runs the same file in its own JS
// runtime (crates/html tools.rs), so `assembly replay` needs no Node for a page the renderer supports.
import fs from 'fs';
import path from 'path';
import crypto from 'crypto';
import { audioClips } from './audio.mjs';

// src: the page file; returns the capture summary capture.mjs prints
export function finishNoBrowser(outDir, src, id, t0) {
  const cap = JSON.parse(fs.readFileSync(path.join(outDir, 'capture.json'), 'utf8'));
  let media = [];
  try { media = JSON.parse(fs.readFileSync(path.join(outDir, 'media.json'), 'utf8')); } catch (e) { /* none */ }
  // the renderer does not decode media: a sound's length comes from its file here (WAV), so a clip ends where its
  // file does, as in the browser
  const wavDur = new Map();
  const durOf = (src) => {
    if (wavDur.has(src)) return wavDur.get(src);
    let d = null;
    try {
      const u = new URL(src);
      if (u.protocol === 'file:') {
        const b = fs.readFileSync(decodeURIComponent(u.pathname));
        if (b.toString('latin1', 0, 4) === 'RIFF' && b.toString('latin1', 8, 12) === 'WAVE') {
          let o = 12, rate = 0, block = 0;
          while (o + 8 <= b.length) {
            const id = b.toString('latin1', o, o + 4), n = b.readUInt32LE(o + 4);
            if (id === 'fmt ') { rate = b.readUInt32LE(o + 12); block = b.readUInt16LE(o + 20); }
            if (id === 'data' && rate && block) { d = Math.min(n, b.length - o - 8) / block / rate; break; }
            o += 8 + n + (n & 1);
          }
        }
      }
    } catch (e) { /* unreadable: length unknown */ }
    wavDur.set(src, d);
    return d;
  };
  for (const m of media) for (const e of (m && m.els) || []) if (e.dur == null && e.src) e.dur = durOf(e.src);
  const audio = audioClips(media, cap.frames.map((f) => f.t), cap.fps);
  if (media.some((m) => m && m.webAudio)) cap.flags.push('web audio (not captured)');
  const saved = new Map();
  const root = fs.realpathSync(path.dirname(path.resolve(src)));
  for (const c of audio) {
    // local media only (a page file); anything else is noted, as the browser capture does for unreadable sources
    let file = null;
    try { const u = new URL(c.src); if (u.protocol === 'file:') file = decodeURIComponent(u.pathname); } catch (e) { /* */ }
    try { if (file) file = fs.realpathSync(file); } catch (e) { file = null; }
    if (file && !file.startsWith(root + path.sep)) file = null;
    if (!saved.has(c.src)) {
      let out = null;
      if (file && fs.existsSync(file)) { out = path.join(outDir, 'audio_' + saved.size + path.extname(file).toLowerCase()); try { fs.linkSync(file, out); } catch (e) { fs.copyFileSync(file, out); } }
      saved.set(c.src, out);
    }
    c.file = saved.get(c.src);
    if (!c.file) cap.flags.push('audio source unreadable: ' + c.src.slice(0, 200));
  }
  const source = { path: path.resolve(src), sha256: crypto.createHash('sha256').update(fs.readFileSync(src)).digest('hex'), ...(t0 ? { start: t0 } : {}) };
  fs.writeFileSync(path.join(outDir, 'source.json'), JSON.stringify(source));
  Object.assign(cap, { id, source, webFonts: [], ...(audio.some((c) => c.file) ? { audio: audio.filter((c) => c.file) } : {}) });
  fs.writeFileSync(path.join(outDir, 'capture.json'), JSON.stringify(cap));
  fs.rmSync(path.join(outDir, 'media.json'), { force: true });
  const items = cap.frames.map((f) => f.items.length);
  return { id, control: cap.control, renderer: 'no-browser', frames: cap.frames.length, items0: items[0], itemsMax: Math.max(...items), flags: cap.flags, rasters: Object.keys(cap.rasters).length, audio: (cap.audio || []).length, ms: cap.ms };
}
