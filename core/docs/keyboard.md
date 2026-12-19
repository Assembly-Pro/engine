# Keyboard parity with the reference editor

The engine's **Standard Editing** shortcut preset (saved under an older vendor-named label before 2026-11-03, and as "Classic Editing Keys" on the panel-removal line; both still load as it) (Edit ▸ Keyboard Shortcuts…) follows
the reference editor's default keyboard (macOS). **It is the starting set** (product decision, 2026-11-03: reference editor keys
while editing; motion graphics keys while a graphic layer is selected, see "Graphics keys" below).
Assembly Pro Engine Default stays selectable. A set someone customised is kept; an untouched Assembly Pro Engine
Default saved by an older build (`active.json` version 1) moves to Standard Editing. The table lives in `crates/engine/src/shortcut_presets.rs`:
an application-wide table (with a few panel keys) and a panel-scoped table (keys that Assembly Pro
Engine Default uses as well); together they are the whole preset.

Every entry names an Assembly Pro Engine command id. Engine commands run through `Session::execute`; UI
commands (frames, panels, monitor zoom, Project and Text panel navigation) run through
`menus::invoke`. Both are reachable by id from the CLI (`assembly exec <id>`), the control
channel (`engine.execute` / `ui.menu.invoke`) and MCP (`command_run`).

Tests: `crates/engine/src/keyboard_tests.rs` (no key used twice in one scope; behaviour of the
keyboard commands, with undo) and `crates/ui-egui/tests/keyboard_ui.rs` (no dangling ids in the
tables, no conflicts in Assembly Pro Engine Default or Standard Editing, keys pressed in the headless app,
the default-preset and timecode-typing tests).

## Typing a timecode, and the camera keys

With the Timeline focused, typing a digit opens the timeline's timecode for typing (the reference editor does
this with the keypad digits); Enter jumps there, Esc cancels. `100` = 1 second (digits are
right-aligned), `+15` / `-1.00` are relative. egui cannot tell the keypad from the number row, so
while the Program monitor shows the **Multi-Camera view** the digits are the reference editor's camera keys
again: 1–9 Select Camera, Ctrl+1–9 Cut to Camera, 0 Record. A selected graphic layer keeps its own
keys.

## Graphics keys

While a native graphic layer, property or keyframe is visibly selected (Timeline / Program focus),
the motion graphics keys (`motion.*`) are read first; reference editor keys that could edit the sequence are
off with a hint (`timeline_motion::blocks_motion_context_key`). The reference editor's destructive keys
(⌘K , . ') are never given the reference motion graphics app meanings. The reference motion graphics app's C (camera tools) has no key here, because C stays the
blocked Razor (or the Razor on Standard Editing); pick the camera tools in the Tools panel or Clip ▸ Motion.

## Keyboard-only commands (M3.12)

The reference editor has these as keys only (most are not in a menu). Modules: `assembly_engine::keyboard`
(engine) and `assembly_ui_egui::panels::keyboard` (UI); their module docs list each id.

| Group | Commands | Keys |
|---|---|---|
| Navigation | Go to Next/Previous Edit Point (targeted tracks), …on Any Track, Go to Selected Clip Start/End, Reveal Nested Sequence | Down/Up, Shift+Down/Up, Shift+Home/End, Ctrl+Shift+F (Assembly Pro Engine Default: Cmd+Alt+F) |
| Selection | Select Clip at Playhead, Select Next/Previous Clip, Select Find Box, Open Search | D, Cmd+Down/Up, Shift+F, Cmd+Shift+F |
| Trimming | Extend Previous/Next Edit To Playhead; Nudge Clip Selection Left/Right One/Five Frames, Up/Down; Slip and Slide Clip Selection Left/Right One/Five Frames | Shift+Q/W; Cmd+(Shift+)Left/Right, Alt+Up/Down; Cmd+Alt+(Shift+)Left/Right; Alt+(Shift+), / . (Timeline) |
| Targeting | Toggle All Video/Audio Targets, Toggle All Source Video/Audio; Toggle Target Video/Audio 1–8, Move All Video/Audio Targets Up/Down, Toggle Mute/Solo for targeted audio, Toggle Track Output for targeted video (unbound, as in the reference editor) | Cmd+0/9, Cmd+Alt+0/9 |
| Tracks | Expand/Minimize All Tracks (again restores), Increase/Decrease Video/Audio Tracks Height, Show Next/Previous Screen | Shift+= / Shift+-, Cmd+= / Cmd+- / Alt+= / Alt+-, PageDown/PageUp (Timeline) |
| Monitors | Zoom Program/Source Monitor to 100%/Fit, Toggle Full Screen, Play In to Out with Preroll/Postroll, Play from Playhead to Out Point, Export Frame, Set/Clear Poster Frame | Cmd+Shift+1/0, Cmd+Alt+Shift+1/0, Ctrl+`, Shift+Space, Ctrl+Space, Shift+E, Cmd+P / Alt+P |
| Panels | Maximize or Restore Active Frame / Frame Under Cursor, Select Next/Previous Panel, Toggle Source/Program Monitor Focus, Workspaces 7–9 | Shift+`, `, Ctrl+Shift+. / ,, Alt+Shift+7/8/9 |
| Audio | Increase/Decrease Clip Volume (1 dB) and …Many (Settings ▸ Audio ▸ Large Volume Adjustment), Nudge Volume ±1/±3 dB, Toggle Audio During Scrubbing | ] / [, Shift+] / Shift+[, Shift+S |
| Graphics | Nudge Selected Object by one/five (the selected video clips' Motion position; motion graphic layers move with the motion graphics keys) | Cmd+(Shift+)arrows (Program, Properties) |
| Project panel | List/Icon/Toggle View, Hover Scrub, Thumbnail Size Next/Previous (and = / -), Move/Extend Selection, Mark In / Out of the hover-scrubbed clip | Cmd+PageUp/PageDown, Shift+\, Shift+H, Shift+] / Shift+[, arrows, Home/End, PageUp/PageDown, I / O |
| Text panel | Navigate/Select to Previous/Next Word and Line, Start/End of Segment, Delete (lift), Ripple Delete (extract), Show Program Transcript, Merge/Split Segments | arrows, Shift+arrows, Home/End, Shift+Home, Cmd+Shift+Down, Alt+Backspace, Backspace, Shift+X, Alt+M / Alt+S |
| Effects panel | New Custom Bin | Cmd+/ (Effects) |
| Work area | Set Work Area Bar In / Out Point (the bar appears on the ruler once set; Export ▸ Range ▸ Work Area uses it) | Alt+[ / Alt+] (Timeline) |
| Other | Quit (Cmd+Q), Media Browser ▸ Open In Source Monitor (imports the file first), Send to Media Encoder (= Send to Export Queue, Alt+Shift+M), Metadata panel Play/Loop | |

Existing commands that only lacked their reference editor key were added to the table too (Close, Close
Project, Import from Media Browser, Get Media File Properties, Paste Attributes, Find, Edit
Original, Make Subclip, Audio Channels, the Graphics New Layer / Arrange / Select Layer commands,
Program monitor Show Rulers / Show Guides / Snap / Lock Guides, New Bin From Selection, Paste and
Paste Insert in the Timeline, the Audio Track Mixer Loop).

Assembly Pro Engine Default keeps its own keys where they differ (Shift+E is Clip ▸ Enable there, so Export
Frame has no key; Standard Editing has Shift+E = Export Frame and Enable on ⇧⌘E). The other
differences: Clear In/Out/In and Out ⌥I/⌥O/⌥X (Assembly Pro Engine ⌘⇧I/O/X), Clear Selected Marker ⌥M and
Clear Markers ⌘⌥M (Assembly Pro Engine ⌘⌥M / ⌘⌥⇧M), New Bin ⌘/ (Assembly Pro Engine ⌘B; ⌘B stays in the Project
panel), Go to Previous Gap ⌥; (Assembly Pro Engine ⌘⇧;), Reveal Nested Sequence ⌃⇧F (Assembly Pro Engine ⌘⌥F),
Ripple Delete also ⌥⌫ in the Timeline, and Clear on forward-delete (⌫ clears in the Timeline and
Project panels).

## Skipped reference editor default shortcuts

| Reference editor command (key, scope) | Reason |
|---|---|
| Reference editor Help (F1) | APPA has no help viewer yet; Help ▸ lists About, Reveal Log Files and System Compatibility Report. |
| Generative Media Tool (⇧V) | Firefly cloud generation; not part of Assembly Pro Engine. |
| Add to object / Subtract from object (⌘= / ⌘-) | Refine an AI object mask (Object Mask tool); Assembly Pro Engine has no AI object masks. |
| Change Draw Mode (⌥⌘L) | The reference editor's shape draw modes for the Pen/shape tools; the engine's shape tools have no draw modes. |
| Production panel: New Project, New Folder, Close Project, Make a Copy, Move Selection Home/End/Page Up/Page Down, Move To Trash, Open Project, Zoom In/Out (12 keys) | Productions (shared multi-project folders) are not implemented; there is no Production panel. |
| Search panel: Open in Source Monitor (⇧O) | No separate Search panel; Open Search (⇧⌘F) focuses the Project panel search. |
| Audio Track Mixer: Show/Hide Tracks… (⌥⌘T), Meter Input(s) Only (⌃⇧I) | The mixer has no track visibility dialog and no input metering (no hardware input recording). |
| Effect Controls: Remove Selected Effect (Delete), Loop During Audio-Only Playback (⌘L) | Effect Controls has no effect selection state and no audio-only playback mode; effects are removed from their context menu or `effects.remove`. |
| Effects panel: Delete Custom Item (Delete) | Custom bins have no item selection; remove an effect from a bin with its right-click menu. |
| History panel: Delete (Delete) | History states cannot be selected and deleted individually. |
| Media Browser: Select Directory List / Select Media List (⇧← / ⇧→) | The directory tree and media list take no separate keyboard focus. |
| Project panel: Delete Selection with Options (⌘Delete) | Needs the "delete instances in sequences" dialog; plain Clear (Backspace) deletes. |
| Project panel: Next/Previous Column Field, Next/Previous Row Field (Tab, ⇧Tab, Return, ⇧Return) | The list view has no inline-editable metadata cells. |
| Text panel: Edit Segment (Return) | No inline transcript text editing (corrections go through `transcript.set`). |
| Text panel: Follow Active Monitor (⇧C), Show Source Transcript (⇧Z) | Only sequence transcripts exist; source clips have no transcript view. |

## Settings ▸ Keyboard: area styles and profiles (2026-11-04)

Settings ▸ Keyboard (`crates/ui-egui/src/panels/settings_keyboard.rs`, mounted in the Settings
shell as the Keyboard section's `example` + `extra`) and `crates/engine/src/shortcut_areas.rs`.

- Two areas: **Editing** (no graphic layer selected) and **Motion graphics** (a graphic layer
  selected, keys panel focused). Each uses **Standard Editing**, **Motion Graphics** or **Mix**
  (the area's default plus single keys taken from the other style). Defaults: Editing = Standard
  Editing, Motion graphics = Motion Graphics (today's behaviour).
- Motion Graphics while editing applies only the motion keys with an editing meaning
  (`MOTION_IN_EDITING`: Home/End, Page Up/Down and ⌘←/→ step, I/O go to clip start/end, B/N mark
  In/Out, ⇧Home/⇧End go to In/Out, J/K previous/next edit, ⇧⌘D add edit, ⇧⌘A deselect, ⌘↑/↓
  select clip, ⌥Page Up/Down nudge clip). Every replaced editing key is listed (`style_notes`).
- Standard Editing with a layer selected: the graphic-layer keys and property reveals are off and
  editing keys run as editing (bypassing the layer routing); Escape still steps out.
- Area styles are saved in the shortcut set (`active.json`, custom presets; serde default), so a
  named profile carries styles and remaps. Commands: `shortcuts.setAreaStyle`,
  `shortcuts.setMixKey`, `shortcuts.renamePreset`; `shortcuts.presets` returns `areas`.
- Assigning a key and the conflict list treat `motion.*` keys as their own domain.
