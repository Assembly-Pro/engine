---
name: format-shorts
description: Format guide for shorts. The usual recipe and what a good vertical short looks like. Loaded for plan requests that ask for shorts or a vertical edit.
---

A short is a serious miniature documentary, vertical 9:16, of 45 to 75 seconds. It makes one self-contained argument
from one part of the episode. Several shorts come from different parts of the episode: one Pick moments step per short.

## The usual recipe

1. Context: the footage log, and the transcript.
2. Moments: Pick moments with format `short` and a target of 45 to 75 seconds; the brief names the parts other shorts
   already use. Prefer a passage rich in things a viewer can be shown (named places, people, institutions, events,
   numbers); skip abstract talk with nothing to show.
3. Assemble: a vertical sequence in spoken order, with straight cuts.
4. Picture: frame each shot on the speaker's face for the vertical frame.
5. Plan: Plan the edit on the assembled short, with the list of assets already found. It writes a timecoded plan
   (the words, what shows, the exact picture needed, motion, caption phrase, transition) and the list of pictures
   still to find.
6. Assets: the missing pictures are gathered and imported, each under its row name (Import media).
7. Images: Place media from the plan (`from_plan`), each image at its words with its motion, changing when a new idea
   comes up. A person's picture uses motion `portrait` with `when` on the words that name them: framed on the dark
   backdrop, a slow push toward the face (`face` box when known), and the name as `label` from the data.
8. Data: Create graphic, timed, for the plan's figure row: `figure` beats on a `center_modal` or `full_screen` layout,
   each figure in large red with its white label, revealed when it is said.
9. Cutout: Cut out subject for the plan's cutout rows.
10. Text: captions in bold white uppercase, 2 to 6 words at a time. Leave `y` empty and connect the footage log: the
    captions take one height for the whole short, below the speaker's face, in the lower third and above the platform
    buttons.
11. Sound: level the voice; subtle music underneath, lowered under speech.

Use only the steps the request needs; this is the order they run in when several are needed.

## What good means

- Plan: write the edit plan first (the argument, then each image, portrait, figure and caption choice), then build.
- Topic: one argument with a payoff, from a passage full of showable specifics, not abstract talk.
- Argument: start right on the claim, then build through supporting details to a consequence, contradiction or
  revealing conclusion. It makes sense without the episode.
- Voice: continuous. Cut repetitions and empty pauses only, never in a way that changes the meaning.
- Images: a new image every 2 to 4 seconds, each time a new idea comes up. The image matches the words being said at
  that moment.
- Portraits: when a person is named, their portrait enters on the name, framed, pushing slowly toward the face.
- Data: big figures in large red with white labels, each revealed in the order it is said and held long enough to
  read, with the speaker dimmed and blurred behind. Only numbers that are spoken.
- Captions: one fixed height for the whole short, never over a face, clear of the platform buttons at the bottom.
- Cuts: mostly straight cuts; an occasional zoom-blur transition at most.
- Music: subtle, never louder than the voice.
