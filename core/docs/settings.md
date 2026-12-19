# Settings window

Edit ▸ Settings ▸ <section> (app menu ▸ Settings on macOS), Cmd+, for General. Code:
`crates/ui-egui/src/panels/settings/` — `mod.rs` is the shell (window, list, search, row drawing,
OK / Cancel / Reset this section), `sections.rs` is the registry of sections and their rows.

## Layout

- Left: a search box, then the sections: General, Timeline, Keyboard, Playback, Sound, Graphics,
  Project & Media, Saving & Storage, AI.
- Right: the section title and one line about it, an optional **live example** box, then the rows.
  A row is a plain name, a one-line "what it does" under it, and its control on the right (switch,
  segmented choice for two or three short options, dropdown, number, text, colour).
- Search matches each row's name, description, hidden keywords and the preference's older name,
  across every section. Sections whose title or keywords match show an "Open <section>" link.
- Edits go to a draft; OK applies them with `prefs.set`, Cancel / Escape drops them. "Reset this
  section" puts the section's keys back to their defaults (applied with OK).

Every row edits an existing preference key, so saved preference files, `prefs.get` / `prefs.set`
and the engine schema (`prefs.schema`, `assembly_engine::settings`) are unchanged. Rows the engine
marks `wired: false` have no row (a unit test keeps every wired key on exactly one row). The old
category commands (`app.settings.trim`, `app.settings.audioHardware`, …) open the section holding
their rows.

## Mounting a section

Add or edit one `Section` in `sections::SECTIONS`:

```rust
Section {
    id: "timeline",                 // settings.section.timeline, app.settings.timeline
    title: "Timeline",
    blurb: "How the timeline is laid out and how clips behave when you edit.",
    keywords: "layout tracks trackpad ripple roll …", // found by search
    example: Some(timeline_settings::example),     // live example box at the top
    extra: Some(timeline_settings::rows),          // your own rows, above `rows`
    rows: &[ /* plain preference rows */ ],
    keys: &["timeline.layout.trackHeight"],        // keys your `extra` rows edit (for Reset)
}
```

`example` and `extra` are `fn(&mut AssemblyApp, &mut egui::Ui, &mut SettingsDraft)`. Inside them:

- read what is being edited with `settings::draft_value(d, "timeline.snapPlayhead")` (the draft, so
  the example follows the switches before OK);
- change it with `settings::set_draft_value(d, key, json!(…))`;
- draw a preference row in the standard look with `settings::pref_row(app, ui, d, key, "Name",
  "What it does")` (the control comes from the key's engine schema);
- new preference keys go in the engine (`assembly_engine::settings`: field in the prefs struct
  with `#[serde(default)]`, plus a `Field` with `wired: true` in a category) so `prefs.set`
  validates them.

Rows declared in `rows` are searchable automatically; for `extra` rows put the words people might
type into the section's `keywords`. Timeline ships as a placeholder (`coming_soon`
example) until its lane mounts.

## Automation ids

`settings.section.<id>`, `settings.search`, `settings.row.<key>` (whole row; custom rows
`settings.row.<name>`), `settings.<key>` (the control), `settings.<key>.<value>` (dropdown items and
segmented options), `settings.<key>.browse`, `settings.<key>.hex`,
`settings.labels.colors.<label>.name|color`, `settings.mediaCache.clean[.unused|.all|.ok|.cancel]`,
`settings.result.<section>`, `settings.keyboard.editor`, `settings.reset`, `settings.cancel`,
`settings.ok`. Only rows visible in the scrolled section are registered; search to bring one into
view. `ui.set {"settings": {"page": …, "search": …, "values": {key: value}}}` edits the draft.

Keyboard is mounted from `panels/settings_keyboard.rs` (`example` = area and style buttons,
modifier toggles, keyboard picture; `extra` = the clicked key, profiles, change notes). Its
choices live in the shortcut set and apply at once (no `keys`; OK / Cancel / Reset don't touch
them; the shortcut set has its own undo). See docs/keyboard.md.
