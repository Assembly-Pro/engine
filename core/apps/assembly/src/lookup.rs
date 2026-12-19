//! `assembly commands <word>`: find commands by the words people use, not only by id or label.
//!
//! Ranked: the commands a common word means (a small synonym map: "silence", "denoise", "subtitle",
//! "crop", "concat", "watermark", "chroma", "music", "speech", ...), then ids and labels that contain the
//! word, then commands whose parameter description mentions it. A synonym also names the guide page for
//! that job, or a tip when the answer is not a command (`replay`, `probe`).

use serde_json::Value;

/// (words, commands in rank order, `exec guide` page, tip).
type Synonym = (&'static [&'static str], &'static [&'static str], Option<&'static str>, Option<&'static str>);

const SYNONYMS: &[Synonym] = &[
    (
        &["silence", "silent", "pause", "dead air", "filler", "um", "tighten", "trim silence"],
        &["transcript.removePauses", "sequence.tighten", "sequence.fromTranscript", "transcript.pauses", "transcript.removeFillers"],
        Some("cut"),
        None,
    ),
    (
        &["denoise", "noise", "noisy", "hiss", "hum", "background noise", "clean audio", "voice cleanup", "enhance voice"],
        &["enhance.smoothVoice", "media.quality", "enhance.isolateVoice", "soundCleanup.autoMatch"],
        None,
        None,
    ),
    (
        &["subtitle", "subtitles", "srt", "vtt", "closed captions", "burn in", "burn-in"],
        &["transcript.createCaptions", "captions.import", "captions.export"],
        Some("looks"),
        None,
    ),
    (&["crop", "vertical", "portrait", "9:16", "square", "reframe", "aspect", "tiktok", "reels"], &["sequence.reframe", "social.finish"], Some("shorts"), None),
    (
        &["through edit", "through edits", "invisible cut", "same-source cut"],
        &["sequence.joinThroughEdits"],
        None,
        Some("a cut inside one continuous source shows nothing; to merge them: `sequence.joinThroughEdits clips=[ID,ID]`"),
    ),
    (&["concat", "concatenate", "join", "append", "stitch", "combine", "merge clips"], &["timeline.place", "footage.roughCut"], Some("clips"), None),
    (
        &["watermark", "logo", "title", "titles", "overlay", "intro", "outro", "lower third", "end card"],
        &["graphics.import"],
        Some("graphics"),
        Some("titles, logos and overlays are designed as code and placed with `assembly replay page.html --seconds S --at T`"),
    ),
    (
        &["chroma", "chromakey", "green screen", "greenscreen", "keying"],
        &["effects.apply", "enhance.greenScreen"],
        None,
        Some(
            "a green/blue screen in one call: `effects.apply master=@clip.mp4 effect=chroma_key` (screen colour measured, clean edge, transparent; room past the screen cropped)",
        ),
    ),
    (
        &["music", "duck", "ducking", "background music"],
        &["audio.levels", "soundCleanup.generateDucking"],
        None,
        Some("every level in one line: `sound dialogue=A1 music=A2 duck=<dB>` (the depth is your call; usually 11-16 dB)"),
    ),
    (&["loud", "loudness", "volume", "lufs", "gain"], &["audio.levels", "clip.loudness", "qc.sequence"], None, None),
    (&["speech", "quote", "transcript", "said", "says"], &["transcript.read", "transcript.search", "transcript.import"], Some("cut"), None),
    (&["speaker", "speakers", "who speaks", "talk time"], &["transcript.speakers", "transcript.renameSpeaker"], Some("interview"), None),
    (&["still", "stills", "screenshot", "thumbnail", "contact sheet"], &["file.exportStills", "qc.review"], None, None),
    // the footage measures (measure.rs): plain-math reads of music beats, motion and source quality
    (&["beat", "tempo", "bpm", "rhythm", "downbeat", "on the beat", "montage"], &["media.beats"], None, None),
    (&["motion", "action", "activity", "movement", "moving", "camera move", "busy"], &["media.motion"], None, None),
    (
        &["blur", "blurry", "focus", "out of focus", "soft", "sharp", "shake", "shaky", "exposure", "dark", "blown", "frozen", "noise floor"],
        &["media.quality"],
        None,
        None,
    ),
    // everyday edits (gym logs 12-02: the words agents searched mid-revision, each needed a describe after)
    (
        &["caption text", "edit caption", "fix caption", "caption wording", "caption word", "delete caption", "remove caption", "caption timing"],
        &["captions.setText", "captions.delete", "text.replace", "captions.list"],
        Some("looks"),
        Some(
            "find it: `captions.list text=\"word\"`; then `captions.setText caption=ID text=\"new words\"` or `captions.delete captions=[ID]`; a word everywhere: `text.replace find=Teh with=The`",
        ),
    ),
    (
        &["trim", "ripple trim", "trim end", "trim start", "shorten clip", "extend", "lengthen", "edge"],
        &["timeline.trim", "sequence.rippleDelete", "sequence.tighten"],
        Some("revise"),
        Some(
            "one clip edge: `timeline.trim clip=ID edge=out mode=ripple deltaSeconds=-0.4` (ids: `sequence.editList`); a stretch: `sequence.rippleDelete from=12.4 to=15.0`; the whole cut to N s: `sequence.tighten target=N`. Builder joins are final: re-run the builder rather than re-trim them",
        ),
    ),
    (
        &["delete", "remove", "cut out", "remove range", "lift", "extract", "ripple delete", "leave gap", "keep gap"],
        &["sequence.rippleDelete", "edit.rippleDelete", "edit.clear", "project.delete"],
        Some("revise"),
        Some(
            "a stretch: `sequence.rippleDelete from=12.4 to=15.0` (or `quote=\"the words\"`); whole clips: `edit.rippleDelete clips=[ID]` (closes the gap; `edit.clear clips=[ID]` leaves it, nothing moves); a sequence or item: `project.delete items=[ID]`",
        ),
    ),
    (
        &["split", "razor", "blade", "cut at", "split clip", "cut clip"],
        &["timeline.razor"],
        Some("revise"),
        Some("`timeline.razor seconds=12.5` (every track; `clip=ID` one clip)"),
    ),
    (
        &["move", "reorder", "rearrange", "swap", "open on", "put first", "put last"],
        &["sequence.move", "timeline.move"],
        Some("revise"),
        Some(
            "a stretch by its words: `sequence.move from=\"quote:first words\" to=\"quote:last words\" at=start`; one clip: `timeline.move moves=[{\"clip\":ID,\"track\":\"V2\",\"seconds\":12}]`",
        ),
    ),
    (
        &["gap", "insert gap", "make room", "room", "shift", "offset", "push later", "delay", "insert time", "title gap", "lead in"],
        &["sequence.insertGap"],
        None,
        Some(
            "room at the start (a title before the talk): `cut gap=3`; elsewhere: `cut gap=2 at=12.5` (or `at=\"quote:the words\"`); everything from there moves later, captions, music and markers too",
        ),
    ),
    (
        &["undo", "revert", "take back", "go back", "redo", "restore"],
        &["edit.undo", "transcript.restore"],
        Some("revise"),
        Some(
            "undo lasts one `run`/`apply` call (a saved project keeps no undo steps): to take back a saved note, copy the project before it and copy it back; words a cut removed: `transcript.restore`",
        ),
    ),
    (&["rename", "retitle"], &["clip.rename"], None, Some("a sequence or media item: `clip.rename item=ID name=\"Short 2\"`; a clip: `clip=ID`")),
    (
        &["crossfade", "cross fade", "fade", "dissolve", "transition", "declick", "click", "clicks", "pop"],
        &["sequence.applyAudioTransition", "sequence.applyVideoTransition"],
        None,
        Some(
            "builders already crossfade every join; one join: `sequence.applyAudioTransition clip=ID edge=out frames=2`, picture: `sequence.applyVideoTransition clip=ID edge=out frames=12`",
        ),
    ),
    (
        &["fit", "fit frame", "fill frame", "scale", "resize", "4k", "zoom", "transform", "position", "effect param", "clip properties"],
        &["clip.fitToFrame", "effects.setParam", "timeline.place"],
        None,
        Some(
            "whole picture in frame: `clip.fitToFrame clips=[ID]`; a set size or place: `effects.setParam clip=ID effect=motion param=scale value=50` (percent; `param=position value=[960,700]` pixels); when placing: `timeline.place ... fit=fill`",
        ),
    ),
    (
        &["sequence length", "timeline length", "pad", "pad end", "black video", "extend timeline", "end black"],
        &["file.newBlackVideo", "timeline.place", "shorts.make"],
        None,
        Some(
            "a shorts review timeline: `layout={\"reviewTimeline\":{\"length\":180}}` on shorts.make (black after the last short up to it); any sequence: `file.newBlackVideo seconds=3 as=b`, then `timeline.place item=$b.item seconds=END track=V1`",
        ),
    ),
    (
        &["b-roll", "broll", "b roll", "cutaway", "insert clip", "place", "add clip", "overlay clip"],
        &["timeline.place", "timeline.placeMany"],
        Some("clips"),
        Some(
            "`timeline.place item=@b.mov seconds=12 track=V2 sourceInSeconds=4 durationSeconds=3 audio=false` (over the talk; `insert=true` pushes later clips)",
        ),
    ),
    (
        &["import", "add media", "add files", "bring in"],
        &["file.import", "transcript.import", "media.transcribe"],
        None,
        Some(
            "`file.import paths=[\"/abs/a.mp4\",\"/abs/b.mov\"] as=imp` (then `$imp.items[1]`); transcripts: `transcript.import files=[{\"item\":\"$imp.items[1]\",\"path\":\"/abs/b.json\"}]` or `folder=/abs/tx/`",
        ),
    ),
    (
        &["deliverable", "deliverables", "cutlist", "deliverable.json", "cutlist.json"],
        &["file.exportStills"],
        None,
        Some(
            "`file.exportStills times=[..] size=1080 dir=/abs/out/stills changed=true pastEnd=last cutlist=/abs/out` writes cutlist.json + deliverable.json, again after each change",
        ),
    ),
    (
        &["duration", "fps", "resolution", "probe", "metadata", "ffprobe", "media info"],
        &[],
        None,
        Some("media info: `assembly probe /abs/folder` (one line per file: size, fps, seconds, codec, audio)"),
    ),
];

/// Bare `assembly commands`: the verbs, one line each with an example, then the job pages and how to find the rest.
/// A menu, not the ~130K-char catalog.
pub fn menu(jobs: &[&str], count: usize) -> String {
    let mut out = String::from("Verbs (seconds, quoted words, names like @take.mov; `run` many lines in one call, `apply` a note):\n");
    for v in assembly_engine::verbs::VERBS {
        out.push_str(&format!("- {}: {}  e.g. `{}`\n", v.id, v.label, v.example));
    }
    out.push_str(&format!(
        "`describe <verb>` = its params. Jobs: `exec guide <job>` = {}. The {count} editor actions behind the verbs: `commands <word> --all`, run with `exec <id>`.\n",
        jobs.join(" | ")
    ));
    out
}

/// Everyday words for each verb (`commands music` finds `sound`).
const VERB_WORDS: &[(&str, &[&str])] = &[
    ("add", &["import", "media", "footage", "file", "files", "folder", "transcribe", "transcript file", "probe"]),
    (
        "find",
        &["search", "where", "quote", "said", "says", "transcript", "speaker", "speakers", "who", "pause", "pauses", "outline", "shot", "shots", "moment"],
    ),
    (
        "cut",
        &[
            "trim",
            "tighten",
            "shorter",
            "shorten",
            "remove",
            "delete",
            "silence",
            "filler",
            "um",
            "keep",
            "edit",
            "shorts",
            "short",
            "story",
            "rough cut",
            "ripple",
        ],
    ),
    ("why", &["join", "explain", "reason", "rough"]),
    (
        "page",
        &[
            "title",
            "titles",
            "graphic",
            "graphics",
            "lower third",
            "overlay",
            "layout",
            "split",
            "split screen",
            "b-roll",
            "broll",
            "logo",
            "end card",
            "card",
            "chart",
            "html",
            "replay",
            "animation",
        ],
    ),
    ("captions", &["caption", "subtitle", "subtitles", "srt", "vtt", "karaoke", "words on screen"]),
    ("sound", &["music", "duck", "ducking", "audio", "levels", "level", "loudness", "volume", "mix", "lufs", "fade", "gain"]),
    ("cutout", &["cut out", "cut-out", "subject", "mask", "matte", "background removal", "remove background", "segment", "thumbnail"]),
    ("look", &["still", "stills", "storyboard", "screenshot", "frame", "frames", "contact sheet", "review", "see"]),
    ("check", &["qc", "fix", "problems", "peak", "clicks", "safe zone", "verify"]),
    ("version", &["versions", "snapshot", "undo", "compare", "alternative", "option", "options", "milestone", "revert"]),
    ("export", &["render", "mp4", "mov", "deliver", "file out", "final video"]),
    ("notes", &["note", "memo", "next session", "handoff"]),
];

/// The verbs `word` means: by id, label or everyday word, else by their params text (`gap` finds `cut`'s make room).
pub fn verbs_for(word: &str) -> Vec<&'static assembly_engine::verbs::Verb> {
    let w = word.trim().to_ascii_lowercase();
    let mut out: Vec<&'static assembly_engine::verbs::Verb> = Vec::new();
    for v in assembly_engine::verbs::VERBS {
        let words = VERB_WORDS.iter().find(|(id, _)| *id == v.id).map_or(&[][..], |(_, ws)| *ws);
        if v.id == w
            || v.label.to_ascii_lowercase().contains(&w)
            || words.iter().any(|x| same(x, &w))
            || (w.contains(' ') && words.iter().any(|x| w.split_whitespace().any(|p| same(x, p))))
        {
            out.push(v);
        }
    }
    if out.is_empty() && w.len() >= 3 && !w.contains(' ') {
        out.extend(assembly_engine::verbs::VERBS.iter().filter(|v| v.params().to_ascii_lowercase().contains(&w)));
    }
    out
}

/// `text` cut to about `max` bytes, and when `word` is said only further on, the part around it too.
pub fn excerpt(text: &str, word: &str, max: usize) -> String {
    let w = word.trim().to_ascii_lowercase();
    let at = text.to_ascii_lowercase().find(&w).filter(|_| !w.is_empty());
    match at {
        Some(i) if i + w.len() > max => {
            let from = (0..=i.saturating_sub(60)).rev().find(|j| text.is_char_boundary(*j)).unwrap_or(0);
            let to = (i..=(i + 160).min(text.len())).rev().find(|j| text.is_char_boundary(*j)).unwrap_or(text.len());
            let head = short(text, max / 2).replace("… (`describe` for the rest)", "");
            format!("{head} … {} … (`describe` for the rest)", text.get(from..to).unwrap_or(""))
        }
        _ => short(text, max),
    }
}

/// Most rows printed in brief mode.
pub const TOP: usize = 10;

/// `text` cut to about `max` bytes on a character boundary, with a pointer to the rest.
pub fn short(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let cut = (0..=max).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}… (`describe` for the rest)", text.get(..cut).unwrap_or(""))
}

fn same(a: &str, b: &str) -> bool {
    a == b || a.trim_end_matches('s') == b.trim_end_matches('s')
}

/// The synonym entry `word` names: the whole phrase, a several-word synonym inside it ("caption text edit"),
/// or any of its words.
fn synonym(word: &str) -> Option<&'static Synonym> {
    let padded = format!(" {word} ");
    SYNONYMS
        .iter()
        .find(|(ws, ..)| ws.iter().any(|w| same(w, word)))
        .or_else(|| SYNONYMS.iter().find(|(ws, ..)| ws.iter().any(|w| w.contains(' ') && padded.contains(&format!(" {w} ")))))
        .or_else(|| SYNONYMS.iter().find(|(ws, ..)| word.split_whitespace().any(|part| ws.iter().any(|w| same(w, part)))))
}

/// The commands `word` finds, best first, and the guide page / tip for it.
pub fn rank(word: &str, list: &[Value]) -> (Vec<Value>, Option<&'static str>, Option<&'static str>) {
    let word = word.trim().to_ascii_lowercase();
    let text = |c: &Value, k: &str| c[k].as_str().unwrap_or("").to_ascii_lowercase();
    let mut out: Vec<Value> = Vec::new();
    let push = |c: &Value, out: &mut Vec<Value>| {
        if !out.iter().any(|o| o["id"] == c["id"]) {
            out.push(c.clone());
        }
    };
    let syn = synonym(&word);
    for id in syn.map_or(&[][..], |s| s.1) {
        if let Some(c) = list.iter().find(|c| c["id"] == *id) {
            push(c, &mut out);
        }
    }
    for c in list.iter().filter(|c| text(c, "id").contains(&word) || text(c, "label").contains(&word)) {
        push(c, &mut out);
    }
    if word.len() >= 3 {
        for c in list.iter().filter(|c| text(c, "params").contains(&word)) {
            push(c, &mut out);
        }
    }
    // several words that match nothing together ("import media files"): ids and labels holding the most of them
    let words: Vec<&str> = word.split_whitespace().filter(|w| w.len() >= 3).collect();
    if out.is_empty() && words.len() > 1 {
        let hits = |c: &Value| words.iter().filter(|w| text(c, "id").contains(*w) || text(c, "label").contains(*w)).count();
        let best = list.iter().map(hits).max().unwrap_or(0);
        for c in list.iter().filter(|c| best > 0 && hits(c) == best) {
            push(c, &mut out);
        }
    }
    (out, syn.and_then(|s| s.2), syn.and_then(|s| s.3))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    fn catalog() -> Vec<serde_json::Value> {
        assembly_engine::command_specs().iter().map(|c| json!({"id": c.id, "label": c.label, "params": c.params})).collect()
    }

    /// Everyday words find the command they mean first (they used to find nothing).
    #[test]
    fn everyday_words_find_the_command_first() {
        let list = catalog();
        for (word, first, guide) in [
            ("silence", "transcript.removePauses", Some("cut")),
            ("denoise", "enhance.smoothVoice", None),
            ("noise", "enhance.smoothVoice", None),
            ("subtitle", "transcript.createCaptions", Some("looks")),
            ("srt", "transcript.createCaptions", Some("looks")),
            ("crop", "sequence.reframe", Some("shorts")),
            ("vertical", "sequence.reframe", Some("shorts")),
            ("concat", "timeline.place", Some("clips")),
            ("watermark", "graphics.import", Some("graphics")),
            ("logo", "graphics.import", Some("graphics")),
            ("title", "graphics.import", Some("graphics")),
            ("overlay", "graphics.import", Some("graphics")),
            ("chroma", "effects.apply", None),
            ("green screen", "effects.apply", None),
            ("music", "audio.levels", None),
            ("speech", "transcript.read", Some("cut")),
            ("pauses", "transcript.removePauses", Some("cut")),
            ("speakers", "transcript.speakers", Some("interview")),
            // everyday edits (12-02 gym: each of these found the wrong command first, or nothing)
            ("trim", "timeline.trim", Some("revise")),
            ("ripple trim", "timeline.trim", Some("revise")),
            ("trim silence", "transcript.removePauses", Some("cut")),
            ("delete", "sequence.rippleDelete", Some("revise")),
            ("remove range", "sequence.rippleDelete", Some("revise")),
            ("remove fillers", "transcript.removePauses", Some("cut")),
            ("split", "timeline.razor", Some("revise")),
            ("razor cut at time", "timeline.razor", Some("revise")),
            ("move", "sequence.move", Some("revise")),
            ("undo", "edit.undo", Some("revise")),
            ("rename", "clip.rename", None),
            ("crossfade", "sequence.applyAudioTransition", None),
            ("fade", "sequence.applyAudioTransition", None),
            ("fit frame", "clip.fitToFrame", None),
            ("scale", "clip.fitToFrame", None),
            ("caption text edit", "captions.setText", Some("looks")),
            ("delete caption", "captions.setText", Some("looks")),
            ("join through edit", "sequence.joinThroughEdits", None),
            ("join", "timeline.place", Some("clips")),
            ("b-roll", "timeline.place", Some("clips")),
            ("import media files", "file.import", None),
            ("deliverable", "file.exportStills", None),
            ("position", "clip.fitToFrame", None),
            ("pad end with black", "file.newBlackVideo", None),
            ("sequence length", "file.newBlackVideo", None),
        ] {
            let (hits, g, _) = super::rank(word, &list);
            assert_eq!(hits.first().and_then(|c| c["id"].as_str()), Some(first), "`commands {word}`");
            assert_eq!(g, guide, "`commands {word}` guide page");
        }
    }

    /// Bare `commands` is the verbs: each with an example, the jobs, and how to reach the editor actions.
    #[test]
    fn bare_commands_is_the_verbs() {
        let m = super::menu(&["cut", "revise"], 886);
        for v in assembly_engine::verbs::VERBS {
            assert!(m.contains(&format!("- {}: ", v.id)) && m.contains(v.example), "menu lacks {}:\n{m}", v.id);
        }
        for want in ["exec guide <job>", "cut | revise", "describe <verb>", "--all", "exec <id>"] {
            assert!(m.contains(want), "menu lacks {want}:\n{m}");
        }
        assert!(m.len() < 2_500, "menu is {} bytes", m.len());
    }

    /// Everyday words find the verb that does it.
    #[test]
    fn everyday_words_find_the_verb() {
        for (word, verb) in [
            ("music", "sound"),
            ("trim", "cut"),
            ("shorter", "cut"),
            ("search", "find"),
            ("who", "find"),
            ("title", "page"),
            ("split screen", "page"),
            ("subtitle", "captions"),
            ("thumbnail", "cutout"),
            ("storyboard", "look"),
            ("qc", "check"),
            ("undo", "version"),
            ("render", "export"),
            ("import", "add"),
            ("cut", "cut"),
        ] {
            let hits: Vec<&str> = super::verbs_for(word).iter().map(|v| v.id).collect();
            assert_eq!(hits.first().copied(), Some(verb), "`commands {word}`: {hits:?}");
        }
        assert!(super::verbs_for("zzzqqq").is_empty());
    }

    #[test]
    fn a_word_only_in_a_verbs_params_finds_it_and_shows_that_part() {
        let hits: Vec<&str> = super::verbs_for("gap").iter().map(|v| v.id).collect();
        assert_eq!(hits, vec!["cut"], "`commands gap` = cut's make room");
        let cut = super::verbs_for("gap")[0].params();
        let line = super::excerpt(cut, "gap", 400);
        assert!(line.contains("\"gap\":s") && line.len() < 700, "{line}");
        assert_eq!(super::excerpt("short text", "gap", 400), "short text");
    }

    /// Every synonym target is a real command (a rename must update the map).
    #[test]
    fn synonym_targets_exist() {
        let list = catalog();
        for (_, ids, ..) in super::SYNONYMS {
            for id in *ids {
                assert!(list.iter().any(|c| c["id"] == *id), "{id} is not a command");
            }
        }
    }

    /// Plain id / label matches still come back, and descriptions are searched too.
    #[test]
    fn ids_labels_and_descriptions_still_match() {
        let list = catalog();
        let (hits, ..) = super::rank("editlist", &list);
        assert_eq!(hits.first().and_then(|c| c["id"].as_str()), Some("sequence.editList"));
        let (hits, ..) = super::rank("letterbox", &list);
        assert!(!hits.is_empty(), "a word only in a description finds its command");
        let (hits, g, t) = super::rank("zzzqqq", &list);
        assert!(hits.is_empty() && g.is_none() && t.is_none());
        assert_eq!(super::short("abc", 10), "abc");
        assert!(super::short(&"é".repeat(300), 401).starts_with("éé") && super::short(&"é".repeat(300), 401).len() < 450);
        let (_, _, tip) = super::rank("fps", &list);
        assert!(tip.is_some_and(|t| t.contains("assembly probe")));
    }
}
