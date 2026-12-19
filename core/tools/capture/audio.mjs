// Page sound -> audio clips (capture.json `audio`). Every frame the capture samples each <audio> / <video> that
// played or was seeked (capture-page.js __capMedia: media time, playing, volume, rate). A clip is a run of frames
// where the element sounds: it plays, or its media time moves one frame per frame (a player that seeks its media
// frame by frame). A jump in media time (a seek, a loop wrapping) starts a new clip.
// Clip fields: key (element id), tag, src, file (filled by the capture), t (capture time of its first frame, s),
// in (media time there, s), dur (timeline length, s), volume (0..1, first frame), volumeKeys ([[s from clip start,
// 0..1], ...] when it changes; linear between keys), rate (playback rate, when not 1).
import { fitTrack } from './densekeys.mjs';

export function audioClips(samples, times, fps) {
  const dt = 1 / fps;
  const byId = new Map();
  samples.forEach((s, i) => (s?.els || []).forEach((e) => {
    if (!byId.has(e.id)) byId.set(e.id, new Array(samples.length).fill(null));
    byId.get(e.id)[i] = e;
  }));
  const clips = [];
  for (const fr of byId.values()) {
    const cont = (i) => { // frame i runs on into frame i + 1
      const a = fr[i], b = fr[i + 1];
      return !!(a && b) && Math.abs(b.mt - (a.mt + dt * a.rate)) < 0.5 * dt * Math.max(1, a.rate);
    };
    // paused but seeked one frame on (sounds up to the next frame), a playing element sounds while it plays
    const seeked = (i) => cont(i) && !fr[i].playing && !fr[i + 1].playing;
    const on = (i) => !!fr[i] && (fr[i].playing || seeked(i) || (i > 0 && seeked(i - 1)));
    for (let a = 0; a < fr.length; a++) {
      if (!on(a)) continue;
      let b = a;
      while (b + 1 < fr.length && on(b + 1) && cont(b)) b++;
      const s = fr[a];
      const vols = fr.slice(a, b + 1).map((x) => x.vol);
      let dur = (b - a + 1) * dt;
      if (!s.loop && s.dur) dur = Math.min(dur, (s.dur - s.mt) / s.rate);
      if (dur > 1e-6 && Math.max(...vols) > 1e-4) {
        const clip = { key: s.key, tag: s.tag, src: s.src, t: times[a], in: s.mt, dur: +dur.toFixed(6), volume: vols[0] };
        const v = fitTrack(vols.map((_, k) => +(k * dt).toFixed(6)), vols, 2e-3);
        if (v.keys) clip.volumeKeys = v.keys;
        if (s.rate !== 1) clip.rate = s.rate;
        clips.push(clip);
      }
      a = b;
    }
  }
  return clips.sort((x, y) => x.t - y.t || x.key.localeCompare(y.key));
}
