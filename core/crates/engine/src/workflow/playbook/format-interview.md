---
name: format-interview
description: Format guide for interviews and podcasts. The usual recipe and what a good interview edit looks like. Loaded for plan requests unless the request is a montage.
---

## The usual recipe

1. Context: project and episode context, the footage log when there is one.
2. Cameras: build the multicam from the synced cameras and microphones, then switch cameras.
3. Cleanup: remove false starts, long pauses, filler and crosstalk that carries nothing.
4. Story: pick the moments that tell the guest's story, in order; assemble them.
5. Sound: level the voices to one consistent loudness; set track gain where one microphone runs hot or quiet.
6. Text and graphics: lower third when each person first speaks, chapter cards on topic changes, then captions.
7. Deliverables: titles, description, show notes and the chapter list, written from what was said.

Use only the steps the request needs; this is the order they run in when several are needed.

## What good means

- Hooks: the first 30 seconds carry the strongest complete thought of the episode, not small talk or a greeting.
- Pacing: keep the guest's natural rhythm. Remove pauses longer than about a second, never the breath before a key
  point. Never cut inside a sentence unless the sentence restarts.
- Answers are complete thoughts cut on sentence boundaries. Leave out the host's questions unless the answer needs them.
- Camera rules: show whoever is speaking. Hold a shot at least 2 seconds. Use the wide shot for crosstalk and laughter,
  and a reaction shot only when the reaction says something. No camera change in the middle of a short phrase.
- Camera tracks: with two people, Switch cameras lays the edit out the way editors do: V1 host, V2 guest, V3 and V4
  host and guest again for the side-by-side, each track cut only where it turns on or off (the sound is never cut at
  a camera switch), and each shot turns its tracks on and the others off. Nothing is deleted, so a camera can be changed later by turning clips on or off.
- Lower thirds: once per person, when they first speak, for about 5 seconds.
- Chapters: one per real topic change, named by what is discussed, not by a time.
- Graphic layouts (`layout` on Create graphic and Place graphic): definition cards for jargon only if the show asks
  for them (a `corner_card`, small, bottom left); data charts and maps are `full_screen` (they use the whole frame, the topic
  sidebar included); a single big number or a quote is a `center_modal` (a centred popup over the dimmed frame). Maps
  need a real basemap image (the step's `basemap`).
- Graphics win, captions step aside: while a corner card or lower third is up, captions sit to its right in shorter
  lines; while a full-screen chart or map is up, captions hide (the voice continues); a center modal hides only the
  captions it would overlap. Add captions (`avoid: "auto"`) after every graphics step, so it reads them all; rerun it
  when graphics change.
- Maps and charts are `timed` (Create graphic `timed: true`, one `when` where the discussion starts, no fixed
  `duration`). Each is a scene in three parts: the base (background, map or axes, title) arrives together in one
  transition, the beats draw as the point is explained (places, flows, the number when it is said), and a few
  seconds after the last beat (longer for a stat to read) the whole scene leaves together. The end is computed from
  the beats, not from the end of the discussion; after more than 10 s with nothing new to draw the graphic leaves and
  comes back for the next beat. Give pipelines, shipping lanes and areas as a `shapes` file.
