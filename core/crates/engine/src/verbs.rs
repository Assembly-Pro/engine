//! The agent's verbs (framework 2026-12-03, DESIGN §2): about a dozen commands in the units Claude already thinks in
//! (seconds, quoted words, names, pixels, CSS colours), each a thin macro over the engine actions the editor runs.
//!
//! - `add`, `find`, `cut`, `why`, `page`, `captions`, `sound`, `cutout`, `look`, `check`, `version`, `export`, `notes`.
//! - Every verb runs its actions as calls from outside (param checks, clip selection, cut snapping: exactly what the
//!   same call would do on its own) and the whole verb is one undo step (`Session::execute`).
//! - Names instead of ids: `item=@take3.mov` (or `take3.mov`), `clip=@cam`, `track=camera` or `V2`. Numbers still work.
//!   Any verb takes `on=@Short 2`: that sequence is opened first.
//! - Errors teach once: an unknown or misspelt key answers with the corrected call, filled in from what was typed.
//! - Nothing here changes cut, check, caption, sound or renderer behaviour: those stay in their own modules. A verb
//!   whose action another framework lane adds (`why`, `cutout`, layout slots in `page`) uses that action when this
//!   build has it and otherwise says plainly that this build lacks it.
//! - The old action ids (`shorts.make`, `sequence.fromTranscript`, ...) keep working unchanged; `commands --all` lists
//!   them. Editor-only families (playhead, shortcuts, media browser, marker navigation, Source monitor, review UI) are
//!   never listed to agents ([`editor_only`]).

use assembly_time::TICKS_PER_SECOND;
use serde_json::{Map, Value, json};

use crate::commands::{CommandSpec, always, bad};
use crate::{EngineError, Result, Session};

/// One verb: id, label, the key a bare word goes to (`find "few words"`), the keys it takes, aliases that are close
/// misspellings or other tools' names (answered with the corrected call), params doc (`describe`), one example.
pub struct Verb {
    pub id: &'static str,
    pub label: &'static str,
    /// The key bare words fill (`add a.mp4 b.mp4` = `add files=[...]`); empty = none.
    pub main: &'static str,
    keys: &'static [&'static str],
    aliases: &'static [(&'static str, &'static str)],
    pub example: &'static str,
    run: fn(&mut Session, &Value) -> Result<Value>,
}

impl Verb {
    /// The params doc (`describe <verb>`): the command's own.
    pub fn params(&self) -> &'static str {
        crate::commands::find(self.id).map_or("", |c| c.params)
    }
}

/// Every verb, in the order agents see them.
pub const VERBS: &[Verb] = &[
    Verb {
        id: "add",
        label: "Add Media",
        main: "files",
        keys: &["files", "transcript", "bin"],
        aliases: &[("file", "files"), ("path", "files"), ("paths", "files"), ("folder", "files"), ("transcribe", "transcript"), ("transcripts", "transcript")],
        example: r#"add /abs/footage transcript=/abs/transcripts as=imp"#,
        run: add,
    },
    Verb {
        id: "find",
        label: "Find",
        main: "words",
        keys: &["words", "at", "from", "to", "who", "pauses", "outline", "shots", "item", "limit"],
        aliases: &[
            ("quote", "words"),
            ("query", "words"),
            ("text", "words"),
            ("time", "at"),
            ("seconds", "at"),
            ("start", "from"),
            ("end", "to"),
            ("speakers", "who"),
            ("silence", "pauses"),
            ("media", "item"),
            ("source", "item"),
        ],
        example: r#"find "the part about prices" "oil is mispriced""#,
        run: find,
    },
    Verb {
        id: "cut",
        label: "Cut",
        main: "keep",
        keys: &[
            "keep",
            "from",
            "items",
            "remove",
            "shorter",
            "target",
            "apply",
            "pick",
            "clip",
            "edge",
            "by",
            "shorts",
            "join",
            "in",
            "out",
            "pause",
            "name",
            "size",
            "fps",
            "pauses",
            "fillers",
            "aspect",
            "layout",
            "review",
            "captions",
            "focus",
            "endCard",
            "pad",
            "cameras",
            "takes",
            "transcripts",
            "sentenceStart",
            "finish",
            "new",
            "replace",
            "gap",
            "at",
        ],
        aliases: &[
            ("insertGap", "gap"),
            ("room", "gap"),
            ("item", "from"),
            ("source", "from"),
            ("quote", "keep"),
            ("lines", "keep"),
            ("picks", "shorts"),
            ("delete", "remove"),
            ("drop", "remove"),
            ("by_seconds", "by"),
            ("delta", "by"),
            ("seconds", "shorter"),
            ("length", "target"),
            ("removePauses", "pauses"),
            ("removeFillers", "fillers"),
            ("program", "from"),
            ("paths", "takes"),
            ("folder", "takes"),
        ],
        example: r#"cut from=@talk.mp4 keep=[{"from":"So here's the thing","to":"that's why."},"The second point is simple."] pauses=true as=cut"#,
        run: cut,
    },
    Verb {
        id: "why",
        label: "Why",
        main: "join",
        keys: &["join", "caption", "finding"],
        aliases: &[("id", "join"), ("n", "join")],
        example: "why 7",
        run: why,
    },
    Verb {
        id: "page",
        label: "Place Page",
        main: "file",
        keys: &["file", "at", "for", "to", "slots", "times", "name", "size", "new"],
        aliases: &[
            ("path", "file"),
            ("page", "file"),
            ("html", "file"),
            ("seconds", "for"),
            ("duration", "for"),
            ("start", "at"),
            ("time", "at"),
            ("until", "to"),
            ("end", "to"),
        ],
        example: r#"page /abs/titles/open.html at=4 for=3"#,
        run: page,
    },
    Verb {
        id: "captions",
        label: "Captions",
        main: "",
        keys: &["css", "style", "preset", "highlight", "maxWords", "lines", "position", "safe", "track", "name", "replace", "fix"],
        aliases: &[("look", "style"), ("color", "style"), ("font", "style"), ("place", "position")],
        example: r##"captions style={"font":"Inter","size":64,"color":"#ffffff","highlightColor":"#3FCF8E"} maxWords=4"##,
        run: captions,
    },
    Verb {
        id: "sound",
        label: "Sound",
        main: "",
        keys: &["dialogue", "music", "sfx", "ambience", "duck", "fade", "fadeIn", "fadeOut", "loudness", "level", "from", "to"],
        aliases: &[
            ("voice", "dialogue"),
            ("speech", "dialogue"),
            ("effects", "sfx"),
            ("ducking", "duck"),
            ("depth", "duck"),
            ("bed", "music"),
            ("gain", "level"),
            ("volume", "level"),
            ("db", "level"),
            ("start", "from"),
            ("at", "from"),
            ("end", "to"),
            ("until", "to"),
        ],
        example: "sound dialogue=A1 music=A2 duck=<dB>",
        run: sound,
    },
    Verb {
        id: "cutout",
        label: "Cut Out Subject",
        main: "item",
        keys: &["item", "clip", "at", "for", "out", "subject", "keep", "crop", "pad", "import"],
        aliases: &[("media", "item"), ("source", "item"), ("path", "item"), ("file", "item"), ("time", "at"), ("seconds", "at")],
        example: "cutout item=@cam.mp4 at=12.5 out=/abs/thumb/subject.png",
        run: cutout,
    },
    Verb {
        id: "look",
        label: "Look",
        main: "what",
        keys: &["what", "at", "size", "dir", "pattern", "out", "sequence", "frames", "item", "from", "to"],
        aliases: &[
            ("times", "at"),
            ("stills", "at"),
            ("width", "size"),
            ("folder", "dir"),
            ("seq", "sequence"),
            ("items", "item"),
            ("clip", "item"),
            ("clips", "item"),
        ],
        example: "look storyboard at=1.5,22,58 size=540",
        run: look,
    },
    Verb {
        id: "check",
        label: "Check",
        main: "",
        keys: &["fix", "target", "from", "to", "loudness", "all", "times"],
        aliases: &[("repair", "fix"), ("length", "target"), ("duration", "target")],
        example: "check fix=true",
        run: check,
    },
    Verb {
        id: "version",
        label: "Version",
        main: "action",
        keys: &["action", "name", "note", "stage", "open", "a", "b"],
        aliases: &[("label", "name"), ("version", "open"), ("compare", "a")],
        example: r#"version save name="Rough cut" note="first full pass""#,
        run: version,
    },
    Verb {
        id: "export",
        label: "Export",
        main: "file",
        keys: &["file", "from", "to", "size", "captions", "audio"],
        aliases: &[("path", "file"), ("out", "file"), ("start", "from"), ("end", "to"), ("burn", "captions")],
        example: "export /abs/out/final.mp4",
        run: export,
    },
    Verb {
        id: "notes",
        label: "Notes",
        main: "text",
        keys: &["text", "replace"],
        aliases: &[("note", "text"), ("append", "replace")],
        example: r#"notes "Main cut = seq 12 (v2). Captions C1, Inter 64 white/green. Left: end card.""#,
        run: notes,
    },
];

/// The verb named `id`.
pub fn verb(id: &str) -> Option<&'static Verb> {
    VERBS.iter().find(|v| v.id == id)
}

/// True for a verb id (`cut`, `find`...).
pub fn is_verb(id: &str) -> bool {
    verb(id).is_some()
}

/// Command families that are the editor's own interface (playhead, shortcuts, media browser, marker navigation,
/// Source monitor, review UI): they still run, but are never listed to agents.
pub fn editor_only(id: &str) -> bool {
    const PREFIXES: &[&str] = &["playhead.", "shortcuts.", "keyboard.", "mediaBrowser.", "source.", "review."];
    PREFIXES.iter().any(|p| id.starts_with(p))
        || (id.starts_with("markers.") && (id.contains(".goTo") || id.contains(".goNext") || id.contains(".goPrev") || id.contains("Colors")))
}

/// One entry point per verb (a command's `run` is a plain fn): checks the keys, then runs the verb.
macro_rules! entries {
    ($($f:ident => $id:literal),* $(,)?) => {
        $(fn $f(s: &mut Session, p: &Value) -> Result<Value> {
            match verb($id) {
                Some(v) => run_verb(s, v, p),
                None => Err(EngineError::UnknownCommand($id.into())),
            }
        })*
    };
}
entries!(
    e_add => "add", e_find => "find", e_cut => "cut", e_why => "why", e_page => "page", e_captions => "captions",
    e_sound => "sound", e_cutout => "cutout", e_look => "look", e_check => "check", e_version => "version",
    e_export => "export", e_notes => "notes",
);

/// The verbs as commands (literal specs: the product docs and the assistant's kind table read them from the source).
pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "add",
            label: "Add Media",
            menu: &[],
            shortcut: None,
            params: r#"{"files":[path]|path (files or folders),"transcript":path|folder|{"<file name>":path}|"auto"? (a transcript for the one file, a folder of <file name>.json, one per named file, or "auto" = transcribe here, local),"bin":str?} -> items (ids), added: one line per item (seconds, size, fps, audio, words)"#,
            enabled: always,
            run: e_add,
            journal: true,
        },
        CommandSpec {
            id: "find",
            label: "Find",
            menu: &[],
            shortcut: None,
            params: r#"{"words":str|[phrasings]|true (true with from/to: each word as [text, start, end]) (where is it said: cut seconds and source seconds) | "at":seconds (what is on screen and said there) | "from","to":seconds|"quote:words" (what is said between) | "who":true (speakers, talk time) | "pauses":seconds|true | "outline":true | "shots":true (picture changes; from/to bound it),"item":@source? (a source instead of the open cut),"limit":n?} read-only"#,
            enabled: always,
            run: e_find,
            journal: false,
        },
        CommandSpec {
            id: "cut",
            label: "Cut",
            menu: &[],
            shortcut: None,
            params: r#"THE cut, in words or seconds; every join snapped to a quiet point and crossfaded. New cut: {"keep":["a quoted line" | {"from":"first words","to":"last words"} | [s,e] source seconds],"from":@source|"items":[@a,@b],"pauses":true|s?,"fillers":true?,"name"?,"size":"1080x1920"?,"fps"?} (run again with the same name = that cut rebuilt in place, one undo step; "new":true makes another) | shorts: {"shorts":[{"from":"words","to":"words","title"?} | {"keep":[{"from","to"},...]} (one short of several pieces)],"from":@source,"aspect"?,"layout"?,"review"?:{"at"?:[s],"length"?:s} (one timeline of all the shorts; it follows them; a later call adds its new shorts to it),"replace"?:false (a short of the same moment is added, not rebuilt),"captions"?} | on the open cut: {"remove":"quote:words" | [{"from":"first words"|s,"to":"last words"|s}],"sentenceStart":false? (an opening removed as asked)} | {"shorter":s | "target":s} (a menu of clean cuts; "pick":["A","C"] takes those) | {"clip":@name|"quote:words said in it" (or "at":s),"edge":"in"|"out","by":seconds} | {"join":n|"words at it","in":"words"|"pause":s} (override one join; its words find it after a re-cut) | {"pauses":s} (pauses over s shortened, never inside a word) | make room: {"gap":s,"at":s|"quote:words"?} (everything from there moves later; default the start) | a camera per person: {"from":@mix,"cameras":[@a,@b]} | many takes: {"takes":["/abs/footage/"],"transcripts":folder?,"target":s?,"aspect"?} -> one line per change"#,
            enabled: always,
            run: e_cut,
            journal: true,
        },
        CommandSpec {
            id: "why",
            label: "Why",
            menu: &[],
            shortcut: None,
            params: r#"{"join":n | "caption":n | "finding":"id"} the measurements behind one join, caption or check finding, with the alternatives; read-only"#,
            enabled: always,
            run: e_why,
            journal: false,
        },
        CommandSpec {
            id: "page",
            label: "Place Page",
            menu: &[],
            shortcut: None,
            params: r#"{"file":/abs/page.html (HTML/CSS/SVG/JS at the sequence size, transparent),"at":seconds|"quote:words"|"end","for":seconds|"end+3","to":"quote:words"|"quote:words:end"|"end+3"? (instead of for: until those words / past the footage end; a page placed in seconds keeps the words it covered through a re-cut),"times":{"NAME":"end"|"end+3"|"quote:words"|"quote:words:end"}? (the page's script reads them in its own seconds: window.assembly.times.NAME, re-resolved after a re-cut; window.assembly.seconds = its length),"slots":{"camera":"cut" (the open cut's own clips)|@clip|[{"media":@clip,"at":s|"quote:words","for":s,"from":s?,"focus":"face"?}]}? (footage placed in data-slot boxes as ordinary clips; a data-captions region becomes a caption track styled by its CSS: docs/page-layout.md),"name"?,"new":true? (add another instead of replacing the last place of this page)} -> the page as editable layers (re-run replaces it in place)"#,
            enabled: always,
            run: e_page,
            journal: true,
        },
        CommandSpec {
            id: "captions",
            label: "Captions",
            menu: &[],
            shortcut: None,
            params: r##"{"style":{font, size, color, highlightColor, background, outline, y...}|"css"? (the look: yours, from the request),"highlight":bool|"#rrggbb"?,"maxWords":n?,"lines":1|2?,"position":"auto"|"bottom"|"lower"|...|0..1? (default: clear of faces, inside the platform safe zone; a spot = captions.position at=<it>),"name"?,"fix":{"heard words":"corrected words"}? (corrects the captions now and saved: captions made again later get it)} words and timing from the open cut; one caption track, editable in the app"##,
            enabled: always,
            run: e_captions,
            journal: true,
        },
        CommandSpec {
            id: "sound",
            label: "Sound",
            menu: &[],
            shortcut: None,
            params: r#"{"dialogue":"A1"|[tracks],"music":"A2"?,"level":dB?,"from":s?,"to":s? (level with only tracks: those tracks that many dB up/down over from-to, 0.5 s ramps, the rest kept),"fade":s|[in,out]?,"fadeIn":s?,"fadeOut":s?,"sfx"?,"ambience"?,"duck":dB (how far music drops under speech: your call, usually 11-16; left out = only as far as speech needs),"loudness":LUFS|"off"? (the whole mix, as exported; -16 online)} levels every clip, ducks music under speech, brings the mix to the loudness, reports the measured mix (LUFS, true peak as exported); no tracks = report only"#,
            enabled: always,
            run: e_sound,
            journal: true,
        },
        CommandSpec {
            id: "cutout",
            label: "Cut Out Subject",
            menu: &[],
            shortcut: None,
            params: r#"{"item":@media|/abs/file|"clip":@name,"at":seconds? (the frame; media seconds, timeline seconds for a clip),"for":seconds? (a short clip, at most 20),"subject":"person"|"foreground"?,"pad":px?=0,"crop":bool?=true,"out":/abs/file.png|folder?} the subject cut out as a PNG with alpha, cropped to it (reply: size, at = its top-left px in the frame); Apple Vision on Mac, no download"#,
            enabled: always,
            run: e_cutout,
            journal: true,
        },
        CommandSpec {
            id: "look",
            label: "Look",
            menu: &[],
            shortcut: None,
            params: r#"{"what":"storyboard"? (the whole edit as text: each shot's time, words heard, what is on screen, captions, levels),"at":[seconds]|seconds? (stills of those moments),"size":px|"WxH"? (still width, 480),"dir":/abs/folder?,"pattern":"t{s:05.1f}.png"? (file names: {s} seconds, {i} number),"out":/abs/file.png? (one still at that path),"frames":false? (storyboard without the per-shot screen line),"item":@clip|[@clips]? (source footage: ONE timestamped contact sheet, a row per clip; `look sources` = all footage),"from":seconds?,"to":seconds? (one clip's window, media seconds)}"#,
            enabled: always,
            run: e_look,
            journal: true,
        },
        CommandSpec {
            id: "check",
            label: "Check",
            menu: &[],
            shortcut: None,
            params: r#"{"fix":true? (repair what it can: peak, clicks, off-screen text),"target":seconds?,"loudness":"online"|"podcast"|LUFS?,"all":true? (the optional lines too)} the physics report: each line says measured, estimated or not checked"#,
            enabled: always,
            run: e_check,
            journal: true,
        },
        CommandSpec {
            id: "version",
            label: "Version",
            menu: &[],
            shortcut: None,
            params: r#"{"action":"save"|"option"|"list"|"open"|"compare"?,"name"?,"note"?} save = a milestone of the open edit (the first save tags the open cut v1; later saves make the next version and open it); option = an alternative beside the open version (name = its name); open = "v2" (with options: "v2 B"; "v2" alone = the picked one, else A); compare a="v1" b="v2"; list (default)"#,
            enabled: always,
            run: e_version,
            journal: true,
        },
        CommandSpec {
            id: "export",
            label: "Export",
            menu: &[],
            shortcut: None,
            params: r#"{"file":/abs/out.mp4|.mov|.wav|.png,"from":s?,"to":s?,"captions":"burn"|"srt"|"vtt"?,"audio":false?} the open cut to a file; only when the user asks for one"#,
            enabled: always,
            run: e_export,
            journal: true,
        },
        CommandSpec {
            id: "notes",
            label: "Notes",
            menu: &[],
            shortcut: None,
            params: r#"{"text":str? (added to the project's notes for the next session; none = read them),"replace":true?}"#,
            enabled: always,
            run: e_notes,
            journal: true,
        },
    ]
}

/// Check the keys (unknown or misspelt ones answer with the corrected call), then run the verb.
fn run_verb(s: &mut Session, v: &Verb, p: &Value) -> Result<Value> {
    let p = match p {
        Value::Null => json!({}),
        Value::Object(_) => p.clone(),
        other => {
            let mut m = Map::new();
            if !v.main.is_empty() {
                m.insert(v.main.into(), other.clone());
            }
            Value::Object(m)
        }
    };
    // `on=@Short 2`: every verb works on a named sequence, opened first (one call instead of sequence.open + verb)
    let mut p = p;
    let on = p.as_object_mut().and_then(|o| o.remove("on"));
    if let Some(fix) = corrected(v, &p) {
        match read_only_fixed(v, &p) {
            Some(fixed) => p = fixed,
            None => return Err(bad(v.id, fix)),
        }
    }
    if let Some(on) = on {
        let id = item_ref(s, &on, "on")?;
        if s.project.sequence(assembly_project::ItemId(id)).is_none() {
            // `on=@talk.mp4`: a source, for a verb that takes one (`find` item, `cut` from)
            let key = if v.keys.contains(&"item") { Some("item") } else { v.aliases.iter().find(|(a, _)| *a == "item").map(|(_, k)| *k) };
            match (key, p.as_object_mut()) {
                (Some(k), Some(o)) if s.project.item(assembly_project::ItemId(id)).is_some_and(|i| i.as_media().is_some()) && !o.contains_key(k) => {
                    o.insert(k.into(), json!(id));
                }
                _ => return Err(EngineError::Other(format!("on: `{on}` is not a sequence"))),
            }
        } else {
            aside(s, "sequence.open", json!({"item": id}))?;
        }
    }
    MAIN.with(|m| *m.borrow_mut() = None);
    (v.run)(s, &p)
}

/// `None` when every key is the verb's; else what to say, with the call written the right way.
pub(crate) fn corrected(v: &Verb, p: &Value) -> Option<String> {
    let o = p.as_object()?;
    let wrong: Vec<&String> = o.keys().filter(|k| !v.keys.contains(&k.as_str()) && *k != "on").collect();
    if wrong.is_empty() {
        return None;
    }
    let mut fixed = Map::new();
    let mut unknown = Vec::new();
    for (k, val) in o {
        match right_key(v, k).or((k == "on").then_some("on")) {
            Some(r) => {
                fixed.insert(r.to_string(), val.clone());
            }
            None => unknown.push(k.as_str()),
        }
    }
    let names: Vec<String> = wrong.iter().map(|k| format!("`{k}`")).collect();
    let mut msg = format!("`{}` has no {}", v.id, names.join(", "));
    if unknown.len() < wrong.len() {
        msg.push_str(&format!("; the call: {}", line(v.id, &Value::Object(fixed))));
    }
    // a key that is a command of its own names that command (`cut speed=4` → `sequence.speed`); else the verb's keys
    let own: Vec<String> = unknown.iter().filter_map(|k| crate::param_check::own_command(k)).collect();
    if !own.is_empty() {
        msg.push_str(&format!("; {}", own.join("; ")));
    }
    if own.len() < unknown.len() {
        msg.push_str(&format!("; it takes {} (e.g. {})", v.keys.join(", "), v.example));
    }
    Some(msg)
}

/// A read-only verb runs the corrected call (`why n=3` = `why join=3`): nothing to undo, no second call. The
/// corrected params when every key maps to one of the verb's; None for a verb that changes the project.
pub(crate) fn read_only_fixed(v: &Verb, p: &Value) -> Option<Value> {
    if crate::commands::find(v.id).is_none_or(|c| c.journal) {
        return None;
    }
    let o = p.as_object()?;
    o.iter()
        .map(|(k, x)| right_key(v, k).or((k == "on").then_some("on")).map(|r| (r.to_string(), x.clone())))
        .collect::<Option<Map<String, Value>>>()
        .map(Value::Object)
}

/// The verb's key for `k`: itself, an alias, a different case, or one letter off.
fn right_key(v: &Verb, k: &str) -> Option<&'static str> {
    if let Some(r) = v.keys.iter().find(|r| **r == k) {
        return Some(r);
    }
    if let Some((_, r)) = v.aliases.iter().find(|(a, _)| a.eq_ignore_ascii_case(k)) {
        return Some(r);
    }
    v.keys.iter().find(|r| r.eq_ignore_ascii_case(k) || (k.len() > 3 && edit_distance(r, k) <= 1)).copied()
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev.get(j).copied().unwrap_or(0) + usize::from(ca != *cb);
            let del = prev.get(j + 1).copied().unwrap_or(0) + 1;
            let ins = cur.get(j).copied().unwrap_or(0) + 1;
            cur.push(sub.min(del).min(ins));
        }
        prev = cur;
    }
    prev.last().copied().unwrap_or(0)
}

/// A call as a script line: `cut keep=["a ... b"] from=@talk.mp4`.
pub fn line(id: &str, p: &Value) -> String {
    let mut out = id.to_string();
    for (k, v) in p.as_object().into_iter().flatten() {
        let val = match v {
            Value::String(t) if !t.is_empty() && !t.contains([' ', '"', '\'', '=']) => t.clone(),
            other => other.to_string(),
        };
        out.push_str(&format!(" {k}={val}"));
    }
    out
}

// ---------- running actions ----------

/// Run `id` as a call from outside (param checks, clip selection, cut snapping: what the same call would do on its
/// own), inside this verb's one undo step; its journal entry is the verb's.
fn call(s: &mut Session, id: &str, p: Value) -> Result<Value> {
    MAIN.with(|m| *m.borrow_mut() = Some(id.to_string()));
    aside(s, id, p)
}

thread_local! {
    /// The action the last verb ran for its answer (not the helpers around it), for the CLI's brief replies.
    static MAIN: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The action the last verb on this thread answered with (`cut remove=` -> `sequence.rippleDelete`), taken once.
/// The CLI shapes the verb's brief reply as that action's.
pub fn take_main_action() -> Option<String> {
    MAIN.with(|m| m.borrow_mut().take())
}

/// [`call`] for a helper around the verb's own action (opening a sequence, finding a quote's time, the storyboard's
/// reads): it is not the action the verb answers with.
fn aside(s: &mut Session, id: &str, p: Value) -> Result<Value> {
    let journal = s.journal.len();
    let depth = std::mem::replace(&mut s.exec_depth, 0);
    let r = s.execute(id, p);
    s.exec_depth = depth;
    s.journal.truncate(journal);
    r
}

/// A query run as a helper (the readout's mix measure): no journal entry.
pub(crate) fn query(s: &mut Session, id: &str, p: Value) -> Result<Value> {
    aside(s, id, p)
}

fn has(id: &str) -> bool {
    crate::commands::find(id).is_some()
}

/// The first of `ids` this build has (another framework lane's action, else today's).
fn first_of(ids: &[&'static str]) -> Option<&'static str> {
    ids.iter().copied().find(|id| has(id))
}

fn secs(t: assembly_time::Tick) -> f64 {
    (t.0 as f64 / TICKS_PER_SECOND as f64 * 100.0).round() / 100.0
}

/// A project item by id or name (`@take3.mov`, `take3.mov`, `take3`): exact name, then any case, then without the
/// extension, then the `m3` label replies print. Several matches is an error naming them.
pub(crate) fn item_ref(s: &Session, v: &Value, what: &str) -> Result<u64> {
    if let Some(n) = v.as_u64() {
        return Ok(n);
    }
    let Some(name) = v.as_str().map(|t| t.trim().trim_start_matches('@')) else {
        return Err(EngineError::Other(format!("{what}: an item name (`@take3.mov`) or id")));
    };
    if let Ok(n) = name.parse::<u64>() {
        return Ok(n);
    }
    let file = |n: &str| n.rsplit(['/', '\\']).next().unwrap_or(n).to_string();
    let stem = |n: &str| {
        let f = file(n);
        f.rsplit_once('.').map_or(f.clone(), |(a, _)| a.to_string())
    };
    let tiers: [&dyn Fn(&str) -> bool; 3] =
        [&|n| n == name, &|n| n.eq_ignore_ascii_case(name), &|n| stem(n).eq_ignore_ascii_case(&stem(name)) || file(n).eq_ignore_ascii_case(&file(name))];
    for t in tiers {
        let hits: Vec<u64> = s.project.items.values().filter(|i| t(&i.name)).map(|i| i.id.0).collect();
        match hits.as_slice() {
            [] => {}
            [one] => return Ok(*one),
            many => {
                return Err(EngineError::Other(format!(
                    "{what}: `{name}` names several items ({}); use one id",
                    many.iter().map(u64::to_string).collect::<Vec<_>>().join(", ")
                )));
            }
        }
    }
    // `Shorts review [6104]` / `"Shorts review" (6104)`: a name as a listing prints it, with its id
    if let Some(n) = name.strip_suffix([']', ')']).and_then(|t| t.rsplit_once(['[', '('])).and_then(|(_, d)| d.trim().parse::<u64>().ok())
        && s.project.item(assembly_project::ItemId(n)).is_some()
    {
        return Ok(n);
    }
    // `m3`: the label `add` and `project.summary` print for item 3
    if let Some(n) = name.strip_prefix('m').and_then(|d| d.parse::<u64>().ok())
        && s.project.item(assembly_project::ItemId(n)).is_some()
    {
        return Ok(n);
    }
    // `on=@Short 1` unquoted reads as `@Short`: the names it starts, and the quoting that reaches them
    let longer: Vec<&str> = s
        .project
        .items
        .values()
        .map(|i| i.name.as_str())
        .filter(|n| n.get(..name.len()).is_some_and(|h| h.eq_ignore_ascii_case(name)) && n[name.len()..].starts_with(' '))
        .take(4)
        .collect();
    if let Some(first) = longer.first() {
        return Err(EngineError::Other(format!("{what}: no item named `{name}`; a name with spaces is quoted: {what}=\"@{first}\" ({})", longer.join(", "))));
    }
    Err(EngineError::Other(format!("{what}: no item named `{name}` ({})", empty_hint(s))))
}

/// What to say when a name finds nothing: an empty project is usually a new one started by mistake.
pub(crate) fn empty_hint(s: &Session) -> &'static str {
    if s.project.items.values().any(|i| i.as_media().is_some()) {
        "`find` lists nothing until `add` brings it in"
    } else {
        "this project has no media: `--save-as` alone starts a new project; `--project <file>` opens a saved one"
    }
}

/// The one source with words, for a read with no cut with words; else which sources there are.
fn only_source(s: &Session) -> Result<u64> {
    match talk_sources(s).as_slice() {
        [one] => Ok(*one),
        [] => Err(bad("find", format!("no cut with words and no source has a transcript yet (`add <file> transcript=auto`; {})", empty_hint(s)))),
        many => Err(bad("find", format!("no cut with words yet: say which source, {}", sources(s, many)))),
    }
}

/// `item=m1 (talk.mp4) | item=m2 (b.mp4)`: the first few, for an error that asks which.
pub(crate) fn sources(s: &Session, ids: &[u64]) -> String {
    let mut out: Vec<String> =
        ids.iter().take(6).map(|i| format!("item=m{i} ({})", s.project.item(assembly_project::ItemId(*i)).map_or("", |x| x.name.as_str()))).collect();
    if ids.len() > 6 {
        out.push(format!("… {} in all", ids.len()));
    }
    out.join(" | ")
}

/// A clip of the open sequence by id or name (its own name, else its item's name).
fn clip_ref(s: &Session, v: &Value) -> Result<u64> {
    if let Some(n) = v.as_u64() {
        return Ok(n);
    }
    let name = v.as_str().map(|t| t.trim().trim_start_matches('@')).unwrap_or("");
    if let Ok(n) = name.parse::<u64>() {
        return Ok(n);
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let hits: Vec<u64> = q
        .all_tracks()
        .flat_map(|t| t.items.iter())
        .filter(|c| c.name.eq_ignore_ascii_case(name) || s.project.item(c.item).is_some_and(|i| i.name.eq_ignore_ascii_case(name)))
        .map(|c| c.id.0)
        .collect();
    match hits.as_slice() {
        [one] => Ok(*one),
        [] => Err(EngineError::Other(format!("no clip named `{name}` on the open cut"))),
        // a clip with its linked sound: the picture
        [first, ..] if hits.len() == 2 => Ok(*first),
        many => Err(EngineError::Other(format!(
            "`{name}` names {} clips on the open cut; use one id ({})",
            many.len(),
            many.iter().take(8).map(u64::to_string).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// The spoken clip `cut edge=` trims, by words said in it (`"quote:words"`: where they start for an in, end for an
/// out) or a timeline second (the word playing there or next).
fn clip_heard(s: &Session, v: &Value, edge_in: bool) -> Result<u64> {
    let words = crate::transcript::sequence_words(s);
    let w = match v.as_str() {
        Some(t) => {
            let q = t.strip_prefix("quote:").unwrap_or(t).trim_end_matches(":end");
            let r = assembly_edit::transcript::search(&words, q)
                .into_iter()
                .next()
                .ok_or_else(|| bad("cut", format!("\"{q}\" is not said in the open cut; quote a few exact words (or clip=<id>)")))?;
            words.get(if edge_in { r.start } else { r.end - 1 })
        }
        None => {
            let t = assembly_time::Tick::from_seconds_f64(v.as_f64().ok_or_else(|| bad("cut", "at= seconds or \"quote:words\""))?);
            if edge_in { words.iter().find(|w| w.end > t) } else { words.iter().rev().find(|w| w.start < t) }
        }
    };
    w.map(|w| w.clip.0).ok_or_else(|| bad("cut", "no spoken clip there on the open cut; name the clip: cut clip=<id> edge=in by=-0.4"))
}

/// A track of the open sequence by name ("camera", "Audio 2") or label ("A2", "V1"), as the label actions take.
fn track_ref(s: &Session, v: &Value) -> Result<String> {
    let name = v.as_str().map(str::trim).unwrap_or("");
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let label = |prefix: &str, i: usize| format!("{prefix}{}", i + 1);
    let found = q
        .video_tracks
        .iter()
        .enumerate()
        .map(|(i, t)| (label("V", i), &t.name))
        .chain(q.audio_tracks.iter().enumerate().map(|(i, t)| (label("A", i), &t.name)))
        .find(|(l, n)| l.eq_ignore_ascii_case(name) || n.eq_ignore_ascii_case(name));
    match found {
        Some((l, _)) => Ok(l),
        None => Err(EngineError::Other(format!("no track named `{name}` (tracks are V1.., A1.., or their names)"))),
    }
}

// ---------- the verbs ----------

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    let files: Vec<Value> = match p.get("files") {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(f)) => vec![json!(f)],
        _ => return Err(bad("add", "name the files or folders: add /abs/a.mp4 /abs/b.mov (or a folder)")),
    };
    let mut ip = json!({"paths": files});
    if let Some(b) = p.get("bin") {
        ip["bin"] = b.clone();
    }
    let r = call(s, "file.import", ip)?;
    let items: Vec<u64> = r["items"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
    let mut said = Vec::new();
    // several files, one transcript each: {"<file name>": "/abs/its.json"}
    if let Some(m) = p.get("transcript").and_then(Value::as_object) {
        for (name, path) in m {
            let item = item_ref(s, &json!(name), "add transcript")?;
            call(s, "transcript.import", json!({"item": item, "path": path}))?;
        }
    }
    // no transcript named (or `auto`): a transcript file given next to the media is used (`<name>.json`, a
    // `*transcript*` folder beside it), said in one line; `auto` transcribes only the rest
    let mut rest = items.clone();
    if matches!(p.get("transcript").and_then(Value::as_str), None | Some("auto")) && p.get("transcript").is_none_or(Value::is_string) {
        let mut files = Vec::new();
        for id in &items {
            if s.project.transcripts.contains_key(&assembly_project::ItemId(*id)) {
                continue;
            }
            let path = s.project.item(assembly_project::ItemId(*id)).and_then(|i| match &i.as_media()?.media {
                assembly_project::MediaRef::File { path } => Some(path.clone()),
                _ => None,
            });
            if let Some(f) = path.as_deref().and_then(crate::edit_list::sidecar_transcript) {
                files.push(json!({"item": id, "path": f.to_string_lossy()}));
            }
        }
        if !files.is_empty() {
            call(s, "transcript.import", json!({"files": files}))?;
            let dirs: std::collections::BTreeSet<String> =
                files.iter().filter_map(|f| std::path::Path::new(f["path"].as_str()?).parent().map(|d| d.to_string_lossy().into_owned())).collect();
            said.push(format!("transcripts given with the media used ({} file(s) from {})", files.len(), dirs.into_iter().collect::<Vec<_>>().join(", ")));
            rest.retain(|id| !s.project.transcripts.contains_key(&assembly_project::ItemId(*id)));
        }
        // photos and silent clips have nothing to transcribe
        rest.retain(|id| s.project.item(assembly_project::ItemId(*id)).and_then(|i| i.as_media()).is_some_and(|m| m.info.has_audio()));
    }
    match p.get("transcript").and_then(Value::as_str) {
        None => {}
        Some("auto") if rest.is_empty() => {}
        Some("auto") => {
            let t = call(s, "media.transcribe", json!({"items": rest}))?;
            said.push(format!("transcribed {} item(s)", t["transcribed"].as_array().map_or(0, Vec::len)));
        }
        Some(path) if std::path::Path::new(path).is_dir() => {
            let t = call(s, "transcript.import", json!({"folder": path}))?;
            if let Some(u) = t.get("unmatched") {
                said.push(format!("transcripts not matched to a file: {u}"));
            }
        }
        Some(path) => match items.as_slice() {
            [one] => {
                call(s, "transcript.import", json!({"item": one, "path": path}))?;
            }
            _ => return Err(bad("add", "one transcript file goes with one media file; for several, give a folder of <file name>.json")),
        },
    }
    let mut added: Vec<String> = items.iter().filter_map(|id| describe_item(s, *id)).collect();
    added.extend(said);
    let mut out = json!({"items": items, "added": added});
    // facts about each footage file's picture (face, green screen, its own black bars, object in front, clear bands),
    // one line each
    let source: Vec<String> = items.iter().filter_map(|id| crate::source_facts::source_line(s, assembly_project::ItemId(*id))).collect();
    if !source.is_empty() {
        out["source"] = json!(source);
    }
    // outline-first footage: what is said, section by section, instead of a whole transcript read
    if guidance_in_engine() {
        let talk = talk_items(s, &items);
        let lines = outline_sources(s, &talk)?;
        if !lines.is_empty() {
            out["outline"] = json!(lines);
        }
    }
    if let Some(n) = r.get("note").or_else(|| r.get("skipped")) {
        out["note"] = n.clone();
    }
    Ok(out)
}

/// `m3 take1.mov 12.4 s 1920x1080 29.97 fps, audio, 812 words`.
fn describe_item(s: &Session, id: u64) -> Option<String> {
    let it = s.project.item(assembly_project::ItemId(id))?;
    let mut line = format!("m{id} {}", it.name);
    if let Some(m) = it.as_media() {
        line.push_str(&format!(" {} s", secs(m.info.duration)));
        if let Some(v) = &m.info.video {
            line.push_str(&format!(" {}x{} {:.2} fps", v.width, v.height, m.info.frame_rate().as_f64()));
        }
        if m.info.has_audio() {
            line.push_str(", audio");
        }
    }
    if let Some(t) = s.project.transcripts.get(&assembly_project::ItemId(id)) {
        line.push_str(&format!(", {} words", t.words.len()));
    }
    Some(line)
}

fn find(s: &mut Session, p: &Value) -> Result<Value> {
    let mut p = p.clone();
    // `find who` / `find pauses` / `find outline` / `find shots`: the bare word is the question
    if let Some(w) = p.get("words").and_then(Value::as_str).map(str::to_ascii_lowercase)
        && let Some(k) = ["who", "pauses", "outline", "shots"].into_iter().find(|k| *k == w)
        && let Some(o) = p.as_object_mut()
    {
        o.remove("words");
        o.insert(k.into(), json!(true));
    }
    // `find from= to= words=true`: the read's own key offers it (each word's [text, start, end]); not a search for "true"
    let with_words = p.get("words").and_then(Value::as_bool);
    if with_words.is_some()
        && let Some(o) = p.as_object_mut()
    {
        o.remove("words");
    }
    // no cut with words yet (right after `add`, or no cut open): the words are the sources'
    let no_cut_words = crate::transcript::sequence_words(s).is_empty() && crate::transcript::nested_words(s).is_empty();
    let item = match p.get("item") {
        Some(v) => Some(item_ref(s, v, "find item")?),
        // a read of the words is a read of the source (the only one with words; `outline` covers every source)
        None if no_cut_words && p.get("shots").is_none() && ["from", "to", "who", "pauses"].iter().any(|k| p.get(*k).is_some()) => Some(only_source(s)?),
        None => None,
    };
    let with_item = |mut q: Value| {
        if let Some(i) = item {
            q["item"] = json!(i);
        }
        q
    };
    let limit = p.get("limit").cloned();
    if let Some(w) = p.get("words") {
        let mut q = json!({"query": w});
        if item.is_some() {
            q["footage"] = json!(true);
        }
        if let Some(l) = limit {
            q["limit"] = l;
        }
        return call(s, "transcript.search", q);
    }
    if let Some(at) = p.get("at").and_then(Value::as_f64) {
        let screen = call(s, "qc.sequence", json!({"times": [at], "compact": true}))?;
        let said = call(s, "transcript.read", json!({"start": (at - 4.0).max(0.0), "end": at + 4.0})).map(|r| paragraphs(&r)).unwrap_or_default();
        return Ok(json!({"at": at, "screen": screen["frames"].get(0).cloned().unwrap_or(Value::Null), "said": said}));
    }
    if p.get("who").is_some() {
        return call(s, "transcript.speakers", with_item(json!({})));
    }
    if let Some(v) = p.get("pauses") {
        let min = v.as_f64().unwrap_or(1.0);
        return call(s, "transcript.pauses", with_item(json!({"minSeconds": min})));
    }
    if p.get("outline").is_some() {
        // no cut with words yet: every source that has words
        let sources = if item.is_none() && no_cut_words { talk_sources(s) } else { Vec::new() };
        if guidance_in_engine() {
            MAIN.with(|m| *m.borrow_mut() = Some("transcript.outline".into()));
            if !sources.is_empty() {
                return Ok(json!({"outline": outline_sources(s, &sources)?}));
            }
            return Ok(json!({"outline": outline_text(s, item, OUTLINE_LINES)?}));
        }
        let mut each = Vec::new();
        for i in &sources {
            each.push(call(s, "transcript.outline", json!({"item": i}))?);
        }
        return match <[Value; 1]>::try_from(each) {
            Ok([one]) => Ok(one),
            Err(each) if each.is_empty() => call(s, "transcript.outline", with_item(json!({}))),
            Err(each) => {
                let key = each[0]["key"].clone();
                let items: Vec<Value> = each
                    .into_iter()
                    .map(|mut v| {
                        v.as_object_mut().map(|o| o.remove("key"));
                        v
                    })
                    .collect();
                Ok(json!({"key": key, "time": "media seconds", "items": items}))
            }
        };
    }
    if p.get("shots").is_some() {
        let at = |k: &str| match p.get(k) {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(t)) => mss(t).or_else(|| t.trim().parse().ok()),
            _ => None,
        };
        let (from, to) = (at("from"), at("to"));
        // the open cut's picture changes, unless a source is named
        if item.is_none()
            && let Some(r) = cut_shots(s, from, to)
        {
            return Ok(r);
        }
        let mut q = json!({"shots": true});
        if let Some(i) = item {
            q["items"] = json!([i]);
        }
        if let Some(a) = from {
            q["start"] = json!(a);
        }
        if let Some(b) = to {
            q["end"] = json!(b);
        }
        return call(s, "footage.log", q);
    }
    if p.get("from").is_some() || p.get("to").is_some() {
        // paragraphs with their start/end, not each word's start (a reply of numbers: ~3/4 of its tokens)
        let mut q = with_item(json!({"times": false}));
        if with_words == Some(true) {
            q["words"] = json!(true);
        }
        for (k, num, word) in [("from", "start", "from"), ("to", "end", "to")] {
            match p.get(k) {
                Some(Value::Number(n)) => q[num] = json!(n),
                // "1:49" (an outline's m:ss) is seconds
                Some(Value::String(t)) if mss(t).is_some() => q[num] = json!(mss(t)),
                Some(Value::String(t)) => q[word] = json!(t.trim_start_matches("quote:")),
                _ => {}
            }
        }
        return call(s, "transcript.read", q);
    }
    Err(bad("find", "ask one thing: find \"few words\" | find at=80 | find from=12 to=40 | find who | find pauses | find outline | find shots"))
}

/// The items of `ids` that have words, in id order.
fn talk_items(s: &Session, ids: &[u64]) -> Vec<u64> {
    let mut v: Vec<u64> =
        ids.iter().copied().filter(|i| s.project.transcripts.get(&assembly_project::ItemId(*i)).is_some_and(|t| !t.words.is_empty())).collect();
    v.sort_unstable();
    v
}

/// The media items that have words, in id order.
fn talk_sources(s: &Session) -> Vec<u64> {
    let media: Vec<u64> = s.project.items.values().filter(|i| i.as_media().is_some()).map(|i| i.id.0).collect();
    talk_items(s, &media)
}

/// The outline of several sources, `OUTLINE_LINES` in all (side C's `add` / `find outline` with no cut yet).
fn outline_sources(s: &mut Session, talk: &[u64]) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for (k, item) in talk.iter().enumerate() {
        if lines.len() >= OUTLINE_LINES {
            let rest: Vec<String> = talk[k..].iter().filter_map(|i| s.project.item(assembly_project::ItemId(*i)).map(|x| format!("@{}", x.name))).collect();
            lines.push(format!("not outlined here: {} (find outline item=@name)", rest.join(", ")));
            break;
        }
        lines.extend(outline_text(s, Some(*item), (OUTLINE_LINES / talk.len()).max(4))?);
    }
    Ok(lines)
}

/// `find shots` on the open cut (None: no cut with pictures): cut seconds where the picture changes between `from`
/// and `to`: every video clip's edges plus the changes inside each footage clip (only its used source range is read,
/// small, within the footage log's time limit; a read cut short says how far it got).
fn cut_shots(s: &Session, from: Option<f64>, to: Option<f64>) -> Option<Value> {
    let q = s.active_sequence()?;
    let clips: Vec<&assembly_project::TrackItem> = q.video_tracks.iter().flat_map(|t| t.items.iter()).filter(|c| c.enabled).collect();
    if clips.is_empty() {
        return None;
    }
    let tps = TICKS_PER_SECOND as f64;
    let (a, b) = (from.unwrap_or(0.0).max(0.0), to.unwrap_or(q.duration().0 as f64 / tps));
    let deadline = web_time::Instant::now() + std::time::Duration::from_secs(90);
    let mut at: Vec<f64> = Vec::new();
    let mut partial = None;
    for c in clips {
        let (c0, c1) = (c.start.0 as f64 / tps, c.end().0 as f64 / tps);
        at.extend([c0, c1].into_iter().filter(|t| *t > a && *t < b));
        let (x0, x1) = (c0.max(a), c1.min(b));
        let movie = s.project.item(c.item).and_then(|i| i.as_media()).is_some_and(|m| m.info.kind == assembly_media::MediaKind::Movie);
        if x1 <= x0 || c.speed <= 0.0 || !movie || partial.is_some() {
            continue;
        }
        let Some(src) = s.media.private_full_res_source(&s.project, c.item, &*s.services) else { continue };
        let src_at = |t: f64| c.source_in.0 as f64 / tps + (t - c0) * c.speed;
        let Ok((v, got)) = crate::footage_overview::shot_changes(&*src, src_at(x0), src_at(x1), deadline) else { continue };
        at.extend(v.into_iter().map(|t| c0 + (t - c.source_in.0 as f64 / tps) / c.speed).filter(|t| *t > a && *t < b));
        if got < src_at(x1) - 0.01 {
            partial = Some(c0 + (got - c.source_in.0 as f64 / tps) / c.speed);
        }
    }
    at.sort_by(f64::total_cmp);
    at.dedup_by(|x, y| (*x - *y).abs() < 0.1);
    let mut r = json!({"shots": at.len() + 1, "changes": at.iter().map(|t| (t * 100.0).round() / 100.0).collect::<Vec<_>>(), "from": a, "to": (b * 100.0).round() / 100.0});
    if let Some(p) = partial {
        r["partial"] = json!(format!("time limit: pictures inside clips read up to {p:.1} s; ask from={p:.1} for the rest"));
    }
    Some(r)
}

/// Outline lines in all for `add` / `find outline` (a longer talk gets longer sections, not more lines).
const OUTLINE_LINES: usize = 16;

/// `m:ss` / `h:mm:ss` (an outline's times) as seconds.
fn mss(t: &str) -> Option<f64> {
    let parts: Vec<&str> = t.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    parts.iter().try_fold(0.0, |acc, x| x.parse::<f64>().ok().filter(|v| *v >= 0.0).map(|v| acc * 60.0 + v))
}

fn clock(t: f64) -> String {
    let t = t.max(0.0);
    format!("{}:{:02}", (t / 60.0).floor() as u64, (t % 60.0).floor() as u64)
}

/// What a source (`item`), else the open cut, says, as at most `max` sections of about equal length, one line each:
/// `1:49-2:22 Guest: "So they put an export ban…" … "continue to decline."`, after a head line that says how to read
/// the words of one section (`find from= to=`). A section ends at a sentence end once it is long enough (sooner at a
/// speaker change or a pause). Engine-carried guidance (side A): it replaces reading a whole transcript.
fn outline_text(s: &mut Session, item: Option<u64>, max: usize) -> Result<Vec<String>> {
    let (words, name) = match item {
        Some(i) => (
            crate::transcript::media_words(s, assembly_project::ItemId(i), "find outline")?,
            s.project.item(assembly_project::ItemId(i)).map(|x| x.name.clone()),
        ),
        None => (Some(crate::transcript::sequence_words(s)).filter(|w| !w.is_empty()).unwrap_or_else(|| crate::transcript::nested_words(s)), None),
    };
    let at = name.as_ref().map(|n| format!(" item=@{n}")).unwrap_or_default();
    let sec = |t: assembly_time::Tick| t.seconds();
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return Ok(vec![format!("{}no words to outline", name.map(|n| format!("{n}: ")).unwrap_or_default())]);
    };
    let target = ((sec(last.end) - sec(first.start)) / max.max(1) as f64).max(30.0);
    let mut sections: Vec<std::ops::Range<usize>> = Vec::new();
    let mut a = 0;
    for k in 0..words.len() {
        let long = sec(words[k].end) - sec(words[a].start);
        let next = words.get(k + 1);
        let sentence = words[k].text.trim_end().ends_with(['.', '?', '!']);
        let turn = next.is_some_and(|n| n.speaker != words[k].speaker || sec(n.start) - sec(words[k].end) >= 1.5);
        if next.is_none() || (sentence && long >= target) || (turn && long >= target / 3.0) || long >= target * 1.5 {
            sections.push(a..k + 1);
            a = k + 1;
        }
    }
    let mut speakers: Vec<&str> = Vec::new();
    for w in &words {
        if let Some(n) = w.speaker.as_deref().filter(|n| !speakers.contains(n)) {
            speakers.push(n);
        }
    }
    let text = |r: std::ops::Range<usize>| words.get(r).map(|ws| ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let mut out = vec![format!(
        "{}{} words{}: one line per section (m:ss); the words of one: find from=m:ss to=m:ss{at}",
        name.map(|n| format!("{n}: ")).unwrap_or_default(),
        words.len(),
        if speakers.len() > 1 { format!(", speakers {}", speakers.join(", ")) } else { String::new() },
    )];
    for r in sections.iter().take(max) {
        let mut who: Vec<&str> = Vec::new();
        for n in words[r.clone()].iter().filter_map(|w| w.speaker.as_deref()) {
            if !who.contains(&n) {
                who.push(n);
            }
        }
        let quote =
            if r.len() > 14 { format!("\"{}…\" … \"{}\"", text(r.start..r.start + 8), text(r.end - 5..r.end)) } else { format!("\"{}\"", text(r.clone())) };
        out.push(format!(
            "{}-{} {}{quote}",
            clock(sec(words[r.start].start)),
            clock(sec(words[r.end - 1].end)),
            if speakers.len() > 1 && !who.is_empty() { format!("{}: ", who.join("+")) } else { String::new() },
        ));
    }
    if sections.len() > max {
        out.push(format!("… {} more sections: find from=m:ss{at}", sections.len() - max));
    }
    Ok(out)
}

/// The text of a `transcript.read` answer, one paragraph per entry.
fn paragraphs(r: &Value) -> Vec<String> {
    r["p"].as_array().into_iter().flatten().filter_map(|x| x["text"].as_str().map(str::to_string)).collect()
}

fn cut(s: &mut Session, p: &Value) -> Result<Value> {
    let get = |k: &str| p.get(k).filter(|v| !v.is_null());
    // a join override: lane A's action
    if let Some(join) = get("join") {
        let Some(id) = first_of(&["cut.join", "cut.override"]) else {
            return Err(EngineError::Other("join overrides (`cut join=N in=\"words\"`) are not in this build yet".into()));
        };
        let mut q = json!({"join": join});
        for k in ["in", "out", "pause"] {
            if let Some(v) = get(k) {
                q[k] = v.clone();
            }
        }
        return call(s, id, q);
    }
    // room at a time (default the start): everything from there moves later
    if let Some(g) = get("gap") {
        let mut q = json!({"duration": g});
        if let Some(at) = get("at") {
            q["at"] = at.clone();
        }
        return call(s, "sequence.insertGap", q);
    }
    // pauses on the open cut (no source named): shortened in place, then the longest one left
    if let Some(v) = get("pauses").filter(|_| get("from").is_none() && get("keep").is_none() && get("items").is_none()) {
        let rule = match v {
            Value::Object(_) => v.clone(),
            Value::Bool(true) => json!({}),
            other => {
                json!({"minSeconds": other.as_f64().filter(|x| *x > 0.0).ok_or_else(|| bad("cut", "pauses=0.5 (seconds: longer pauses are shortened) or pauses=true"))?})
            }
        };
        let mut r = call(s, "sequence.cutList", json!({"pauses": rule, "ripple": true}))?;
        if let Some((l, held)) = longest_pause(s, &rule) {
            // gaps the sound fills: a line printed whole (the cut line is cut short)
            if let Some(h) = held {
                let mut relay = r.get("relay").and_then(Value::as_array).cloned().unwrap_or_default();
                relay.push(json!(h));
                r["relay"] = json!(relay);
            }
            r["longest"] = json!(l);
        }
        return Ok(r);
    }
    // the one-call builders, as cut: a camera per person (episode.make), a folder of takes (footage.roughCut)
    if let Some(cams) = get("cameras") {
        let program =
            item_ref(s, get("from").ok_or_else(|| bad("cut", "the recording the cameras sync to: cut from=@mix.wav cameras=[@a.mp4,@b.mp4]"))?, "cut from")?;
        let cams = cams.as_array().cloned().unwrap_or_default().iter().map(|c| item_ref(s, c, "cut cameras")).collect::<Result<Vec<u64>>>()?;
        let mut q = json!({"program": program, "cameras": cams});
        for (k, to) in [("pauses", "removePauses"), ("fillers", "removeFillers"), ("name", "name")] {
            if let Some(v) = get(k) {
                q[to] = v.clone();
            }
        }
        return call(s, "episode.make", q);
    }
    if let Some(takes) = get("takes") {
        let paths = if takes.is_string() { json!([takes]) } else { takes.clone() };
        let mut q = json!({"paths": paths});
        for k in ["transcripts", "target", "aspect", "finish", "name"] {
            if let Some(v) = get(k) {
                q[k] = v.clone();
            }
        }
        return call(s, "footage.roughCut", q);
    }
    if let Some(picks) = get("shorts") {
        let item = item_ref(s, get("from").ok_or_else(|| bad("cut", "shorts come from one source: cut from=@talk.mp4 shorts=[...]"))?, "cut from")?;
        let mut q = json!({"item": item, "picks": picks});
        for k in ["aspect", "layout", "review", "captions", "focus", "endCard", "replace"] {
            if let Some(v) = get(k) {
                q[k] = v.clone();
            }
        }
        // "new":true = another short, never a rebuild of one of the same moment
        if get("new") == Some(&json!(true)) {
            q["replace"] = json!(false);
        }
        return call(s, "shorts.make", q);
    }
    // a new cut from one source (`keep` picks; none = the whole source) or several (`items`)
    if get("keep").is_some() || (get("from").is_some() && get("items").is_none()) {
        let mut q = json!({});
        if let Some(keep) = get("keep") {
            q["keep"] = keep.clone();
        }
        match (get("from"), get("items")) {
            (Some(f), _) => q["item"] = json!(item_ref(s, f, "cut from")?),
            (None, Some(Value::Array(a))) => {
                q["items"] = json!(a.iter().map(|x| item_ref(s, x, "cut items")).collect::<Result<Vec<u64>>>()?);
            }
            _ => {}
        }
        if let Some(v) = get("pauses") {
            q["removePauses"] = v.clone();
        }
        if let Some(v) = get("fillers") {
            q["removeFillers"] = v.clone();
        }
        for k in ["name", "fps", "pad"] {
            if let Some(v) = get(k) {
                q[k] = v.clone();
            }
        }
        // the build script is the living edit: the same cut run again rebuilds its sequence in place
        q["rebuild"] = json!(get("new").and_then(Value::as_bool) != Some(true));
        if let Some((w, h)) = get("size").and_then(Value::as_str).and_then(|t| t.split_once(['x', 'X'])) {
            match (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
                (Ok(w), Ok(h)) => {
                    q["width"] = json!(w);
                    q["height"] = json!(h);
                }
                _ => return Err(bad("cut", "size is \"WIDTHxHEIGHT\", e.g. size=1080x1920")),
            }
        }
        return call(s, "sequence.fromTranscript", q);
    }
    if get("items").is_some() && get("keep").is_none() {
        let a = get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let ids = a.iter().map(|x| item_ref(s, x, "cut items")).collect::<Result<Vec<u64>>>()?;
        let mut q = json!({"items": ids, "rebuild": get("new").and_then(Value::as_bool) != Some(true)});
        for k in ["name", "fps"] {
            if let Some(v) = get(k) {
                q[k] = v.clone();
            }
        }
        return call(s, "sequence.fromTranscript", q);
    }
    if let Some(r) = get("remove") {
        // `{from, to}` in plain words, as `keep` takes them: the seconds those words are said at
        let said = |x: &Value| -> Result<Value> {
            let plain = |k: &str| {
                x.get(k).and_then(Value::as_str).filter(|t| t.trim().parse::<f64>().is_err() && !t.starts_with("quote:") && !t.starts_with("marker:"))
            };
            match (plain("from"), plain("to")) {
                (Some(f), Some(t)) => {
                    let (a, b) = crate::edit_list::said_range(s, f, t, "cut")?;
                    Ok(json!({"from": a, "to": b}))
                }
                _ => Ok(x.clone()),
            }
        };
        let q = match r {
            Value::String(t) => match t.strip_prefix("quote:") {
                Some(words) => json!({"quote": words}),
                None => json!({"quote": t}),
            },
            // one stretch: the action's own from/to (exactly the single-range call)
            Value::Array(a) if a.len() == 1 && a.first().is_some_and(Value::is_object) => said(a.first().unwrap_or(&Value::Null))?,
            Value::Array(a) => {
                let ranges: Vec<Value> = a
                    .iter()
                    .map(|x| match x {
                        Value::Array(se) => Ok(json!({"from": se.first(), "to": se.get(1)})),
                        other => said(other),
                    })
                    .collect::<Result<_>>()?;
                json!({"ranges": ranges})
            }
            Value::Object(_) => said(r)?,
            _ => return Err(bad("cut", "remove=\"quote:the words\" or remove=[{\"from\":12.4,\"to\":15}]")),
        };
        let mut q = q;
        // the opening refusal's way through (`"sentenceStart":false` removes the range as asked)
        if let Some(v) = get("sentenceStart") {
            q["sentenceStart"] = v.clone();
        }
        return call(s, "sequence.rippleDelete", q);
    }
    if get("shorter").is_some() || get("target").is_some() {
        // lane A's menu of clean cuts (pauses, fillers, sentences, asides), picked by id
        if let Some(id) = first_of(&["cut.shorter"]) {
            let mut q = json!({});
            for (k, to) in [("shorter", "by"), ("target", "target"), ("pick", "pick")] {
                if let Some(v) = get(k) {
                    q[to] = v.clone();
                }
            }
            let mut r = call(s, id, q)?;
            // the menu's follow-up as the verb (the action's own hint names `cut.shorter ... (same by/target)`)
            if r.get("apply").is_some() {
                let (k, v) = get("shorter").map_or(("target", get("target")), |v| ("shorter", Some(v)));
                r["apply"] = json!(format!("cut {k}={} pick=[\"A\",\"C\"]", v.cloned().unwrap_or(Value::Null)));
            }
            return Ok(r);
        }
        let mut q = json!({"dryRun": !get("apply").and_then(Value::as_bool).unwrap_or(false)});
        if let Some(v) = get("shorter") {
            q["by"] = v.clone();
        }
        if let Some(v) = get("target") {
            q["target"] = v.clone();
        }
        return call(s, "sequence.tighten", q);
    }
    if let Some(c) = get("clip").or_else(|| get("at").filter(|_| get("edge").is_some())) {
        let edge = get("edge").and_then(Value::as_str).unwrap_or("out");
        // the clip found by its words (`clip="quote:words"`) or the time it plays (`at=`): no clip id to look up
        let heard = c.as_str().is_some_and(|t| t.starts_with("quote:")) || get("clip").is_none();
        let clip = if heard { clip_heard(s, c, edge == "in")? } else { clip_ref(s, c)? };
        let by = get("by")
            .and_then(Value::as_f64)
            .ok_or_else(|| bad("cut", "how far: cut clip=@cam edge=out by=-0.4 (seconds; minus = shorter at the out edge)"))?;
        let ticks = (by * TICKS_PER_SECOND as f64).round() as i64;
        // the clip's length on the timeline; a shorter clip is never made longer (the snap can pull an edge back
        // past where it was) and never trimmed to a few frames
        let len = |s: &Session| s.active_sequence().and_then(|q| q.find_item(assembly_project::ClipId(clip)).map(|(_, i)| i.duration.seconds()));
        let len0 = len(s).unwrap_or(0.0);
        let shorter = (edge == "in") == (by > 0.0);
        let least = 5.0 / s.sequence_rate().as_f64().max(1.0);
        if shorter && len0 - by.abs() < least {
            return Err(bad("cut", format!("by={by}: the clip is {len0:.2} s; that would leave less than 5 frames (remove it instead: cut remove=...)")));
        }
        let before = crate::make_short::picture_span(s, clip);
        let mut r = call(s, "timeline.trim", json!({"clip": clip, "edge": edge, "mode": "ripple", "delta": ticks}))?;
        let len1 = len(s).unwrap_or(len0);
        let changed = (len1 - len0).abs() >= 0.0005;
        if by != 0.0 && (!changed || (len1 < len0) != shorter) {
            // undone with the failed call: the clip stays as it was
            return Err(bad(
                "cut",
                format!(
                    "by={by}: the nearest clean point there puts the {edge} edge back where it was or past it ({len0:.2} s -> {len1:.2} s); the clip is left as it was: ask for more"
                ),
            ));
        }
        if let Some(o) = r.as_object_mut() {
            let mut l = format!("{len1:.2} s (was {len0:.2} s)");
            if !shorter && (len1 - len0) + 0.5 < by.abs() {
                l.push_str("; the footage ends there");
            }
            o.insert("length".into(), json!(l));
        }
        // a lengthened clip of a short framed shot by shot: the other camera shots it gained are framed too
        if let Some(line) = before.map(|b| crate::make_short::frame_gained(s, clip, b)).transpose()?.flatten() {
            if r.is_object() {
                r["framing"] = json!(line);
            } else {
                r = json!({"result": r, "framing": line});
            }
        }
        return Ok(r);
    }
    Err(bad(
        "cut",
        "say what to cut: cut from=@talk.mp4 keep=[{\"from\":\"first words\",\"to\":\"last words\"}] | cut remove=\"quote:the words\" | cut shorter=5 | cut clip=@cam edge=out by=-0.4 | cut from=@talk.mp4 shorts=[{\"from\":\"..\",\"to\":\"..\"}]",
    ))
}

/// The longest pause left in the open cut, as a line: measured in the sound the way `cut pauses=` decides
/// (heard pauses inside each clip; says when none is left that `rule` would shorten), or, when the sound is not
/// analysed, the longest transcript gap between words heard back to back (same clip, or clips that touch), labelled
/// as such.
fn longest_pause(s: &Session, rule: &Value) -> Option<(String, Option<String>)> {
    let q = s.active_sequence()?;
    let words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        return None;
    }
    if let Some((heard, left)) = crate::transcript::heard_pauses(s, &words, rule) {
        let done = if left == 0 { "; nothing left to shorten under this rule" } else { "" };
        // word gaps over the asked length that the sound fills (not pauses by the rule): said, so nobody hunts them
        let filled = match rule.get("minSeconds").and_then(Value::as_f64).filter(|_| left == 0) {
            Some(min) => {
                let g: Vec<(f64, f64)> = words
                    .windows(2)
                    .filter(|w| w[0].clip == w[1].clip)
                    .map(|w| (w[0].end.seconds(), w[1].start.seconds()))
                    .filter(|(a, b)| b - a > min && !heard.iter().any(|(at, len)| *at < *b && at + len > *a && *len > min))
                    .collect();
                g.first().map(|(a, b)| {
                    format!(
                        "{} word gap(s) over {min} s hold sound (not pauses): {} s; cut remove=[{{\"from\":{a:.2},\"to\":{b:.2}}}] takes one out",
                        g.len(),
                        g.iter().take(4).map(|(a, b)| format!("{a:.2}-{b:.2}")).collect::<Vec<_>>().join(", ")
                    )
                })
            }
            None => None,
        };
        let line = match heard.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
            Some((at, gap)) => format!("longest pause now {gap:.2} s (at {at:.1} s){done}"),
            None => format!("no pause heard inside the clips now{done}"),
        };
        return Some((line, filled));
    }
    let touch = |a: assembly_project::ClipId, b: assembly_project::ClipId| {
        a == b || q.find_item(a).zip(q.find_item(b)).is_some_and(|((_, x), (_, y))| (y.start - x.end()).seconds().abs() < 0.05)
    };
    let (gap, at) = words
        .windows(2)
        .filter(|w| touch(w[0].clip, w[1].clip))
        .map(|w| ((w[1].start - w[0].end).seconds(), w[0].end.seconds()))
        .max_by(|a, b| a.0.total_cmp(&b.0))?;
    Some((format!("longest transcript gap now {gap:.2} s (at {at:.1} s; sound not analysed)"), None))
}

fn why(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("join").is_none() {
        return Err(EngineError::Other("`why` explains a join for now: why 7 (a caption or a check finding: `check` gives its measurement)".into()));
    }
    match first_of(&["cut.why"]) {
        Some(id) => call(s, id, json!({"join": p.get("join")})),
        None => {
            Err(EngineError::Other("`why` (the join report's measurements) is not in this build yet; `check` lists each problem with its measurement".into()))
        }
    }
}

/// A `page` line, as `edges.guard` runs it again when the cut under the page changed ([`crate::page_follow`]).
pub(crate) fn place_page_line(s: &mut Session, p: &Value) -> Result<Value> {
    page(s, p)
}

/// [`quote_time`] for the other modules.
pub(crate) fn quote_seconds(s: &mut Session, t: &str) -> Result<f64> {
    quote_time(s, t)
}

fn page(s: &mut Session, p: &Value) -> Result<Value> {
    // placed in seconds before: kept on the words (or cut edges) it sat on when the cut changed
    let raw = p;
    let (followed, moved) = crate::page_follow::typed(s, p);
    let p = &followed;
    let until = page_until(s, p)?;
    let p = until.as_ref().unwrap_or(p);
    // no `for` / `to`: the page plays to the end of the footage under it (the cut), so a rebuilt cut never needs it set
    let end = footage_end(s);
    let start = match p.get("at") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0).max(0.0),
        Some(Value::String(t)) => quote_time(s, t)?,
        _ => 0.0,
    };
    let to_end = match end.filter(|e| p.get("for").is_none() && p.get("to").is_none() && *e > start + 0.04) {
        Some(e) => {
            let mut q = p.clone();
            q["for"] = json!(((e - start) * 1000.0).round() / 1000.0);
            Some(q)
        }
        None => None,
    };
    let p = to_end.as_ref().unwrap_or(p);
    // `times={...}`: the page's script gets them in its own seconds (`window.assembly.times`)
    let with_times = match p.get("times") {
        Some(t) => {
            let mut q = p.clone();
            q["times"] = crate::page_follow::times(s, t, start)?;
            Some(q)
        }
        None => None,
    };
    let p = with_times.as_ref().unwrap_or(p);
    let mut r = page_placed(s, p)?;
    // a page past the end of the footage makes the video longer: say so once (an end card meant to; a length that
    // was set by hand and went stale after a re-cut, not)
    if let (Some(e), Some(f)) = (end, p.get("for").and_then(Value::as_f64))
        && start + f > e + 0.05
        && let Some(o) = r.as_object_mut()
    {
        o.insert(
            "pastEnd".into(),
            json!(format!(
                "plays {:.2} s past the end of the footage ({e:.2} s): the video is now {:.2} s; no `for` = to the end, for=\"end+{:.2}\" = always past it",
                start + f - e,
                start + f,
                start + f - e
            )),
        );
    }
    if let (Some(m), Some(o)) = (moved, r.as_object_mut()) {
        o.insert("moved".into(), json!(m));
    }
    if let Some(f) = p.get("for").and_then(Value::as_f64) {
        crate::page_follow::remember(s, raw, p, start, start + f, p.get("times"), &r);
    }
    Ok(r)
}

/// Where the footage of the open sequence ends (media and nested sequences; engine-made page graphics left out), in
/// seconds; None when it has none (a graphics-only piece).
pub(crate) fn footage_end(s: &Session) -> Option<f64> {
    let q = s.active_sequence()?;
    q.video_tracks
        .iter()
        .chain(&q.audio_tracks)
        .flat_map(|t| &t.items)
        .filter(|c| c.enabled)
        .filter(|c| {
            !s.project.podcast_graphics.contains_key(&c.item)
                && s.project.item(c.item).is_some_and(|i| (i.as_media().is_some() || i.as_sequence().is_some()) && !i.metadata.contains_key("capture.dir"))
        })
        .map(|c| c.end().seconds())
        .reduce(f64::max)
}

fn page_placed(s: &mut Session, p: &Value) -> Result<Value> {
    let file = p.get("file").and_then(Value::as_str).ok_or_else(|| bad("page", "page /abs/page.html at=4 for=3"))?;
    // lane C's layout pages (footage slots, captions from CSS) when this build has them; a graphics-only page keeps
    // the replay path (its browser fallback for WebGL / video, its own track per page)
    let layout = p.get("slots").is_some() || std::fs::read_to_string(file).is_ok_and(|t| t.contains("data-slot") || t.contains("data-captions"));
    if let Some(id) = first_of(&["page.place"]).filter(|_| layout) {
        let mut q = json!({"page": file});
        for (k, to) in [("slots", "slots"), ("at", "at"), ("for", "seconds"), ("name", "name"), ("new", "new"), ("times", "times")] {
            if let Some(v) = p.get(k) {
                q[to] = v.clone();
            }
        }
        if let Some(Value::String(t)) = p.get("at") {
            q["at"] = json!(quote_time(s, t)?);
        }
        return call(s, id, q);
    }
    if p.get("slots").is_some() {
        return Err(EngineError::Other("footage slots (`slots=`) are not in this build yet; place footage with cut and the graphics with page".into()));
    }
    place_page(s, file, p)
}

/// `for="quote:<words>"` / `to="quote:<words>:end"`: the page plays until those words start (or end), so a page from
/// one quote to another follows the cut when it changes; the params with `for` in seconds, None when nothing to do.
fn page_until(s: &mut Session, p: &Value) -> Result<Option<Value>> {
    let Some(t) = p.get("to").or_else(|| p.get("for")).and_then(Value::as_str).filter(|t| t.trim().parse::<f64>().is_err()) else { return Ok(None) };
    let start = match p.get("at") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0).max(0.0),
        Some(Value::String(a)) => quote_time(s, a)?,
        _ => 0.0,
    };
    let end = match crate::page_follow::end_form(s, t) {
        Some(e) => e?,
        None => {
            let q = if t.starts_with("quote:") { t.to_string() } else { format!("quote:{t}") };
            crate::notes::resolve_quote(s, "page", &q).unwrap_or_else(|| Err(bad("page", "to=\"quote:<words>:end\"")))?.seconds()
        }
    };
    if end <= start + 0.04 {
        return Err(bad("page", format!("\"{t}\" is said at {end:.2} s, not after the page's start ({start:.2} s)")));
    }
    let mut q = p.clone();
    if let Some(o) = q.as_object_mut() {
        o.remove("to");
        o.insert("for".into(), json!(((end - start) * 1000.0).round() / 1000.0));
    }
    Ok(Some(q))
}

/// Record the page with the engine's renderer (the browser route for what it lacks) next to the project, then place
/// it as native layers: what `assembly replay` does.
#[cfg(not(target_arch = "wasm32"))]
fn place_page(s: &mut Session, file: &str, p: &Value) -> Result<Value> {
    let project = s.path.clone().ok_or_else(|| EngineError::Other("save the project first (`--save-as`): the page's capture is kept next to it".into()))?;
    let seconds = p.get("for").and_then(Value::as_f64).ok_or_else(|| bad("page", "how long it plays: for=3 (seconds)"))?;
    let path = std::path::Path::new(file);
    let stem = path.file_stem().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let parent = path.parent().and_then(|d| d.file_name()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let name = p.get("name").and_then(Value::as_str).map(str::to_string).unwrap_or(if stem == "index" && !parent.is_empty() { parent } else { stem });
    let dir = crate::graphic_code::new_capture_dir(std::path::Path::new(&project), &name);
    let mut opts = vec!["--name".to_string(), name.clone(), "--seconds".into(), seconds.to_string()];
    match (p.get("size").and_then(Value::as_str), s.active_sequence().map(|q| (q.settings.width, q.settings.height))) {
        (Some(sz), _) => opts.extend(["--size".to_string(), sz.to_string()]),
        (None, Some((w, h))) => opts.extend(["--default-size".to_string(), format!("{w}x{h}")]),
        _ => {}
    }
    let facts = page_facts(s, p, seconds, &mut opts)?;
    if let Some(t) = p.get("times").filter(|t| t.is_object()) {
        opts.extend(["--page-times".to_string(), t.to_string()]);
    }
    let out = crate::graphic_code::capture_page(file, &dir, &opts).map_err(|e| EngineError::Other(format!("page: {e}")))?;
    let mut q = json!({"capture": dir.to_string_lossy(), "name": name});
    // on the nearest frame, as clips placed in seconds land (`timeline.place`, layout pages): at 29.97 / 23.976 the
    // exact second sits between two frames
    let at = match p.get("at") {
        Some(Value::Number(n)) => Some(n.as_f64().unwrap_or(0.0).max(0.0)),
        Some(Value::String(t)) => Some(quote_time(s, t)?),
        _ => None,
    };
    if let Some(at) = at {
        q["time"] = json!(s.sequence_rate().snap_nearest(assembly_time::Tick::from_seconds_f64(at)).0);
    }
    if p.get("new").and_then(Value::as_bool) == Some(true) {
        q["new"] = json!(true);
    }
    let mut r = call(s, "podcast.graphic.replay", q)?;
    if let Some(o) = r.as_object_mut() {
        o.extend(facts);
        if let Some(d) = page_dropped(&dir) {
            o.insert("dropped".into(), json!(d));
        }
        if let Some(e) = page_errors(&dir) {
            o.insert("pageErrors".into(), json!(e));
        }
        // a three.js page the 3D helper could not draw: the one line saying why
        if let Some(line) = out.lines().find(|l| l.starts_with(crate::page3d::FALLBACK)) {
            o.insert("browser".into(), json!(line));
        }
    }
    Ok(r)
}

/// What of the page's CSS did not come through as drawn (the capture's and the replay's flags), in one line; `None`
/// when everything did. Flags that only say how something is drawn (an image sequence, a flat image) are left out.
#[cfg(not(target_arch = "wasm32"))]
fn page_dropped(dir: &std::path::Path) -> Option<String> {
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or(Value::Null);
    let cap = read("capture.json");
    let stats = read("replay-stats.json");
    let mut all: Vec<String> = cap["flags"].as_array().map(|a| a.iter().filter_map(|f| f.as_str().map(str::to_string)).collect()).unwrap_or_default();
    all.extend(stats["result"]["flags"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default());
    let info = ["as an image sequence", "as a flat image", "as a still image", "PNG frames", "recorded with the browser", "drawn natively"];
    all.retain(|f| !info.iter().any(|i| f.contains(i)));
    all.dedup();
    (!all.is_empty()).then(|| all.join("; "))
}

/// The page's own errors while it was recorded (a script that throws, a file it loads that is missing), from the
/// capture's stats: "N errors; first: ..." in one line, `None` when there were none.
#[cfg(not(target_arch = "wasm32"))]
fn page_errors(dir: &std::path::Path) -> Option<String> {
    let stats = ["nobrowser-stats.json", "stats.json"]
        .iter()
        .find_map(|f| std::fs::read_to_string(dir.join(f)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()))?;
    let errors: Vec<&str> = stats["errors"].as_array()?.iter().filter_map(Value::as_str).collect();
    let first: String = errors.first()?.chars().take(160).collect();
    Some(match errors.len() {
        1 => format!("1 error: {first}"),
        n if n >= 50 => format!("50+ errors; first: {first}"),
        n => format!("{n} errors; first: {first}"),
    })
}

/// Program frames looked at for the facts a page is given.
#[cfg(not(target_arch = "wasm32"))]
const PAGE_FACT_SAMPLES: usize = 8;

/// The facts about the picture under a page over its time (`at` for `seconds`): the face area (hair and chin room
/// included) and a static object in front of the person, measured in the program, given to the page as
/// `--face` / `--front` (CSS `--face-left|top|right|bottom`, `window.assembly.face`) and returned for the reply.
/// Rounded to 8 px so a rebuild gives the same values (and reuses the capture).
#[cfg(not(target_arch = "wasm32"))]
fn page_facts(s: &mut Session, p: &Value, seconds: f64, opts: &mut Vec<String>) -> Result<serde_json::Map<String, Value>> {
    let mut out = serde_json::Map::new();
    let Some((sw, sh)) = s.active_sequence().map(|q| (q.settings.width as f32, q.settings.height as f32)) else { return Ok(out) };
    let start = match p.get("at") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0).max(0.0),
        Some(Value::String(t)) => quote_time(s, t)?,
        _ => s.playhead().seconds(),
    };
    let from = assembly_time::Tick::from_seconds_f64(start);
    let Some(samples) = crate::caption_place::face_samples(s, from, from + assembly_time::Tick::from_seconds_f64(seconds.max(0.0)), PAGE_FACT_SAMPLES) else {
        return Ok(out);
    };
    // page pixels: the page's own size when given, else the sequence's
    let (pw, ph) = p
        .get("size")
        .and_then(Value::as_str)
        .and_then(|z| z.split_once('x'))
        .and_then(|(a, b)| Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?)))
        .unwrap_or((sw, sh));
    let (kx, ky) = (pw / sw.max(1.0), ph / sh.max(1.0));
    let px = |b: [f32; 4]| {
        let g = |v: f32, up: bool| (if up { (v / 8.0).ceil() } else { (v / 8.0).floor() } * 8.0) as i64;
        [g((b[0] * kx).max(0.0), false), g((b[1] * ky).max(0.0), false), g((b[2] * kx).min(pw), true), g((b[3] * ky).min(ph), true)]
    };
    for (key, opt, b) in [("face", "--face", crate::caption_place::face_area(&samples)), ("inFront", "--front", crate::caption_place::front_area(&samples))] {
        let Some(b) = b.map(px).filter(|b| b[0] < b[2] && b[1] < b[3]) else { continue };
        opts.extend([opt.to_string(), format!("{},{},{},{}", b[0], b[1], b[2], b[3])]);
        out.insert(key.into(), json!(format!("x{}-{} y{}-{} px", b[0], b[2], b[1], b[3])));
    }
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
fn place_page(_: &mut Session, _: &str, _: &Value) -> Result<Value> {
    Err(EngineError::Other("pages are recorded by the desktop engine".into()))
}

/// Where `"quote:words"` (or bare words) starts on the open cut, in seconds.
fn quote_time(s: &mut Session, t: &str) -> Result<f64> {
    if let Ok(n) = t.trim().parse::<f64>() {
        return Ok(n);
    }
    if let Some(e) = crate::page_follow::end_form(s, t) {
        return e;
    }
    let words = t.trim_start_matches("quote:");
    let hit = aside(s, "transcript.search", json!({"query": words, "limit": 1}))?;
    hit["matches"].get(0).and_then(|m| m["s"].as_f64()).ok_or_else(|| EngineError::Other(format!("\"{words}\" is not said in the open cut")))
}

fn captions(s: &mut Session, p: &Value) -> Result<Value> {
    // numbers out of range fail with the range (never clamped or dropped silently)
    let whole = |k: &str, lo: i64, hi: i64| p.get(k).is_some_and(|v| !v.as_i64().is_some_and(|n| (lo..=hi).contains(&n)));
    if whole("maxWords", 1, 1000) {
        return Err(bad("captions", "maxWords: words per caption, a whole number 1 or more"));
    }
    if whole("lines", 1, 4) {
        return Err(bad("captions", "lines: 1-4 (lines per caption)"));
    }
    if p.pointer("/style/size").and_then(Value::as_f64).is_some_and(|x| x <= 0.0 || !x.is_finite()) {
        return Err(bad("captions", "style size: a number above 0 (pixels)"));
    }
    let mut q = p.clone();
    // `fix={"heard words":"corrected words"}`: the captions corrected now and the fixes saved in the project (captions
    // made again later get them); with nothing else asked, that is all the call does
    if let Some(fix) = q.as_object_mut().and_then(|o| o.remove("fix")) {
        let fixes: Vec<(String, String)> = fix
            .as_object()
            .map(|m| {
                m.iter().filter_map(|(f, w)| Some((f.clone(), w.as_str()?.to_string()))).filter(|(f, w)| !f.trim().is_empty() && !w.trim().is_empty()).collect()
            })
            .unwrap_or_default();
        if fixes.is_empty() {
            return Err(bad("captions", "fix={\"heard words\":\"corrected words\"} (e.g. fix={\"96 and Pala\":\"'96 Impala\"})"));
        }
        let fixed = crate::captions::fix_words(s, &fixes)?;
        if q.as_object().is_none_or(|o| o.is_empty()) {
            return Ok(fixed);
        }
        let mut r = captions(s, &q)?;
        r["fixes"] = fixed;
        return Ok(r);
    }
    if let Some(o) = q.as_object_mut() {
        o.entry("position").or_insert(json!("auto"));
        // `css`: lane C's captions-from-CSS when this build has it
        if o.contains_key("css") {
            return Err(EngineError::Other(
                "a CSS look comes with a layout page (`data-captions` in `page`); here give it as style={font,size,color,highlightColor,...}".into(),
            ));
        }
        if let Some(t) = o.remove("track") {
            o.insert("name".into(), t);
        }
    }
    // a timeline that shows its nested shorts' captions (a review timeline): each short's captions are made, each
    // placed for its own shots, and the timeline's copy follows them
    let seq = s.state.active_sequence;
    let nest = s.active_sequence().and_then(|x| x.caption_tracks.iter().find(|t| t.name == crate::caption_edits::NEST_CAPTIONS)).map(|t| t.id);
    if let (Some(seq), Some(tid)) = (seq, nest) {
        let mut shorts: Vec<assembly_project::ItemId> = vec![];
        for t in crate::caption_edits::targets(&s.project, seq, tid) {
            if t.seq != seq && !shorts.contains(&t.seq) {
                shorts.push(t.seq);
            }
        }
        if !shorts.is_empty() {
            let mut per = vec![];
            let mut r = Ok(());
            for short in shorts {
                aside(s, "sequence.open", json!({"item": short.0}))?;
                let name = s.project.item(short).map(|i| i.name.clone()).unwrap_or_default();
                match call(s, "transcript.createCaptions", q.clone()) {
                    Ok(o) => per.push(json!({"short": name, "captions": o["captions"], "placed": o["placed"].get("line")})),
                    Err(e) => {
                        r = Err(EngineError::Other(format!("\"{name}\": {e}")));
                        break;
                    }
                }
            }
            aside(s, "sequence.open", json!({"item": seq.0}))?;
            r?;
            for o in per.iter_mut().filter_map(Value::as_object_mut) {
                o.retain(|_, v| !v.is_null());
            }
            // where each short's captions went, one line each (`report` is always shown in a brief reply)
            let report: Vec<String> =
                per.iter().filter_map(|o| Some(format!("{}: {} captions, {}", o["short"].as_str()?, o["captions"], o["placed"].as_str()?))).collect();
            return Ok(json!({"shorts": per, "report": report}));
        }
    }
    call(s, "transcript.createCaptions", q)
}

fn sound(s: &mut Session, p: &Value) -> Result<Value> {
    let mut tracks = Map::new();
    for kind in ["dialogue", "music", "sfx", "ambience"] {
        let list: Vec<Value> = match p.get(kind) {
            Some(Value::Array(a)) => a.clone(),
            Some(v @ Value::String(_)) => vec![v.clone()],
            _ => continue,
        };
        for t in list {
            tracks.insert(track_ref(s, &t)?, json!(kind));
        }
    }
    let mut q = json!({});
    if !tracks.is_empty() {
        let music = tracks.values().any(|k| k == "music" || k == "ambience");
        match p.get("duck") {
            Some(d) => q["duck"] = d.clone(),
            // the depth is a taste call: never a silent default (lane D's sound lowers music only to the
            // intelligibility floor without one and says so; this build without it asks)
            None if music && !sound_reports_floor() => {
                let mut fixed = p.clone();
                fixed["duck"] = json!("<dB>");
                return Err(bad("sound", format!("say how far music drops under speech (your call; usually 11-16 dB): {}", line("sound", &fixed))));
            }
            None => {}
        }
        q["tracks"] = Value::Object(tracks);
    }
    match p.get("fade") {
        None => {}
        Some(_) if !sound_reports_floor() => return Err(EngineError::Other("music fades (`fade=`) are not in this build yet".into())),
        Some(Value::Number(n)) => {
            q["fadeIn"] = json!(n);
            q["fadeOut"] = json!(n);
        }
        Some(Value::Array(a)) => {
            q["fadeIn"] = a.first().cloned().unwrap_or(Value::Null);
            q["fadeOut"] = a.get(1).cloned().unwrap_or(Value::Null);
        }
        Some(other) => return Err(bad("sound", format!("fade={other}: seconds (both ends) or [in, out]"))),
    }
    for k in ["fadeIn", "fadeOut"] {
        if let Some(v) = p.get(k) {
            q[k] = v.clone();
        }
    }
    // loudness: as asked; else (engine-carried guidance) the online standard whenever this call sets levels, said
    // in one line. `off` = the mix as the levels leave it.
    let default = p.get("loudness").is_none() && q.get("tracks").is_some() && guidance_in_engine();
    match p.get("loudness") {
        Some(v) => q["loudness"] = v.clone(),
        None if default => q["loudness"] = json!(DEFAULT_LOUDNESS),
        None => {}
    }
    // `level=dB` (from= to=): the named tracks moved that much over the stretch, after any levelling in this call
    let num = |k: &str| match p.get(k) {
        None => Ok(None),
        Some(v) => v.as_f64().map(Some).ok_or_else(|| bad("sound", format!("{k}={v}: seconds"))),
    };
    let (level, from, to) = (num("level")?, num("from")?, num("to")?);
    if level.is_none() && (from.is_some() || to.is_some()) {
        return Err(bad("sound", "from= to= are the stretch for level=<dB> (e.g. sound music=A2 level=-8 from=120 to=130)"));
    }
    if let Some(db) = level {
        let Some(tracks) = q.get("tracks").and_then(Value::as_object).cloned() else {
            return Err(bad("sound", "level= needs the track it moves (e.g. sound music=A2 level=-8 from=120 to=130)"));
        };
        let only = ["dialogue", "duck", "fade", "fadeIn", "fadeOut", "loudness"].iter().all(|k| p.get(*k).is_none());
        let mut r = if only {
            json!({})
        } else {
            let loud = q.as_object_mut().and_then(|o| o.remove("loudness"));
            let mut r = call(s, "audio.levels", q.clone())?;
            if let Some(l) = loud {
                r["loudness"] = l;
            }
            r
        };
        let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
        let clips: Vec<assembly_project::ClipId> = tracks
            .keys()
            .filter_map(|t| t.strip_prefix('A')?.parse::<usize>().ok()?.checked_sub(1))
            .filter_map(|i| seq.audio_tracks.get(i))
            .flat_map(|t| t.items.iter().filter(|i| i.enabled).map(|i| i.id))
            .collect();
        let changed = crate::essential_sound::level_range(s, &clips, from, to, db)?;
        let names: Vec<&str> = tracks.keys().map(String::as_str).collect();
        let span = match (from, to) {
            (None, None) => "whole clips".to_string(),
            (a, b) => format!("{}-{} s", a.map_or("start".into(), |x| format!("{x}")), b.map_or("end".into(), |x| format!("{x}"))),
        };
        r["level"] = json!(format!(
            "{} {span}: {db:+} dB on {} clip(s), {} s ramps outside it; the rest kept",
            names.join("+"),
            changed.len(),
            crate::essential_sound::RANGE_RAMP_S
        ));
        if default && !only {
            r["defaults"] = json!(format!("loudness {DEFAULT_LOUDNESS} LUFS (online) · loudness= to change"));
        }
        if let Some(l) = r.as_object_mut().and_then(|o| o.remove("loudness")) {
            let m = call(s, "audio.levels", json!({"loudness": l}))?;
            r["tracks"] = m["tracks"].clone();
            r["mix"] = m["mix"].clone();
        }
        return Ok(r);
    }
    let mut r = call(s, "audio.levels", q)?;
    if default {
        r["defaults"] = json!(format!("loudness {DEFAULT_LOUDNESS} LUFS (online) · loudness= to change"));
    }
    Ok(r)
}

/// The loudness `sound` brings a mix to when not asked (online video: YouTube, social, podcasts).
const DEFAULT_LOUDNESS: f64 = -16.0;

/// V5 A/B switch (one helper for the whole engine): see [`crate::readout::guidance_in_engine`].
pub(crate) use crate::readout::guidance_in_engine;

/// This build's `audio.levels` is lane D's: phrase lifts, fades, the intelligibility floor when no depth is given.
fn sound_reports_floor() -> bool {
    crate::commands::find("audio.levels").is_some_and(|c| c.params.contains("fadeIn"))
}

fn cutout(s: &mut Session, p: &Value) -> Result<Value> {
    let Some(id) = first_of(&["media.cutout"]) else {
        return Err(EngineError::Other("`cutout` is not in this build yet".into()));
    };
    let mut q = json!({});
    match p.get("item") {
        Some(Value::String(f)) if f.contains(['/', '\\']) && !f.starts_with('@') => q["path"] = json!(f),
        Some(v) => q["item"] = json!(item_ref(s, v, "cutout item")?),
        None => {}
    }
    if let Some(v) = p.get("clip") {
        q["clip"] = json!(clip_ref(s, v)?);
    }
    if let Some(at) = p.get("at") {
        q["seconds"] = at.clone();
        if let (Some(a), Some(f)) = (at.as_f64(), p.get("for").and_then(Value::as_f64)) {
            q["end"] = json!(a + f);
        }
    }
    for k in ["out", "subject", "keep", "crop", "pad", "import"] {
        if let Some(v) = p.get(k) {
            q[k] = v.clone();
        }
    }
    call(s, id, q)
}

fn look(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(q) = p.get("sequence") {
        let id = item_ref(s, q, "look sequence")?;
        aside(s, "sequence.open", json!({"item": id}))?;
    }
    let what = p.get("what").and_then(Value::as_str).unwrap_or("");
    // `look item=@clip` / `look item=[@a,@b]` / `look sources`: one timestamped sheet of the source footage
    if p.get("item").is_some() || what.eq_ignore_ascii_case("sources") {
        let ids: Vec<assembly_project::ItemId> = match p.get("item") {
            Some(Value::Array(a)) => a.iter().map(|v| item_ref(s, v, "look item").map(assembly_project::ItemId)).collect::<Result<_>>()?,
            Some(v) => vec![assembly_project::ItemId(item_ref(s, v, "look item")?)],
            None => {
                // footage only: not the captures of pages
                let mut v: Vec<_> = s
                    .project
                    .items
                    .values()
                    .filter(|i| i.as_media().is_some_and(|m| m.info.video.is_some()) && !i.metadata.contains_key("capture.dir"))
                    .map(|i| i.id)
                    .collect();
                v.sort_unstable();
                v
            }
        };
        let range = (p.get("from").and_then(Value::as_f64), p.get("to").and_then(Value::as_f64));
        return crate::qc::source_sheet(s, &ids, range, p.get("dir").and_then(Value::as_str));
    }
    let times: Vec<Value> = match p.get("at") {
        Some(Value::Array(a)) => a.clone(),
        Some(v @ Value::Number(_)) => vec![v.clone()],
        _ => Vec::new(),
    };
    if what.is_empty() && times.is_empty() {
        return Err(bad(
            "look",
            "look storyboard (the whole edit as text) and/or look at=1.5,22,58 (stills), or look sources / look item=@clip (a sheet of the footage)",
        ));
    }
    if !what.is_empty() && !what.eq_ignore_ascii_case("storyboard") {
        return Err(bad("look", format!("`{what}`: look storyboard, or stills with at=1.5,22,58")));
    }
    let mut out = json!({});
    if !what.is_empty() {
        out["storyboard"] = json!(storyboard(s, p.get("frames").and_then(Value::as_bool) != Some(false))?);
    }
    if !times.is_empty() {
        let mut q = json!({"times": times, "pastEnd": "last"});
        for k in ["size", "dir", "pattern"] {
            if let Some(v) = p.get(k) {
                q[k] = v.clone();
            }
        }
        // `out=/abs/t001.0.png`: one still under that exact name (a folder = `dir`)
        if let Some(o) = p.get("out").and_then(Value::as_str) {
            let path = std::path::Path::new(o);
            match path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()) {
                Some(e) if e == "png" || e == "jpg" || e == "jpeg" => {
                    if times.len() != 1 {
                        return Err(bad("look", "out=/abs/file.png is one still: give one `at` (several: dir= and pattern=\"t{s:05.1f}.png\")"));
                    }
                    q["dir"] = json!(path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default());
                    q["pattern"] = json!(path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default());
                }
                _ => q["dir"] = json!(o),
            }
        }
        // `size=1080x1920`: the still's width
        if let Some(w) = p.get("size").and_then(Value::as_str).and_then(|t| t.split(['x', 'X']).next()).and_then(|w| w.trim().parse::<u64>().ok()) {
            q["size"] = json!(w);
        }
        let r = call(s, "file.exportStills", q)?;
        // the stills' pixel size and the one contact sheet (all of them in one image), so nobody opens the files
        // to find either; the export's warnings (offline media, past the end, size capped) only when they happen
        if let Some([w, h]) = r.get("size").and_then(Value::as_array).and_then(|a| Some([a.first()?.as_u64()?, a.get(1)?.as_u64()?])) {
            out["size"] = json!(format!("{w}x{h}"));
        }
        if let Some(p) = r.get("sheet").and_then(|sh| sh.get("path")) {
            out["sheet"] = p.clone();
        }
        for k in ["warning", "pastEnd", "skipped", "sized"] {
            if let Some(v) = r.get(k) {
                out[k] = v.clone();
            }
        }
        out["stills"] = r.get("stills").cloned().unwrap_or(r);
    }
    Ok(out)
}

/// Most shots in a storyboard: past this, the shortest shots merge into their neighbours.
const MAX_SHOTS: usize = 40;

/// The whole open edit as text: a head line (size, fps, length, captions, mix), then one line per shot: its time,
/// what plays (track, name, source second), the words heard and what is on screen in the middle of it.
pub(crate) fn storyboard(s: &mut Session, screen: bool) -> Result<Vec<String>> {
    let (name, w, h, fps, dur, shots, captions) = {
        let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
        let name = s.state.active_sequence.and_then(|id| s.project.item(id)).map(|i| i.name.clone()).unwrap_or_default();
        let dur = q.duration();
        let mut cuts: Vec<i64> = vec![0, dur.0];
        for t in &q.video_tracks {
            for c in t.items.iter().filter(|c| c.enabled) {
                cuts.push(c.start.0);
                cuts.push(c.end().0);
            }
        }
        cuts.sort_unstable();
        let min_gap = TICKS_PER_SECOND / 5;
        let mut b: Vec<i64> = Vec::new();
        for c in cuts.into_iter().filter(|c| *c >= 0 && *c <= dur.0) {
            if b.last().is_none_or(|l| c - *l >= min_gap) {
                b.push(c);
            }
        }
        if let (Some(l), true) = (b.last_mut(), dur.0 > 0) {
            *l = dur.0;
        }
        let mut shots: Vec<(i64, i64)> = b.windows(2).filter_map(|w| Some((*w.first()?, *w.get(1)?))).collect();
        while shots.len() > MAX_SHOTS {
            let Some((i, _)) = shots.iter().enumerate().min_by_key(|(_, (a, b))| b - a) else { break };
            let j = if i == 0 { 1 } else { i - 1 };
            let (lo, hi) = (i.min(j), i.max(j));
            let (Some(a), Some(b)) = (shots.get(lo).copied(), shots.get(hi).copied()) else { break };
            shots[lo] = (a.0, b.1);
            shots.remove(hi);
        }
        let captions: Vec<String> =
            q.caption_tracks.iter().enumerate().map(|(i, t)| format!("C{} \"{}\" ({} captions)", i + 1, t.name, t.captions.len())).collect();
        (name, q.settings.width, q.settings.height, q.settings.frame_rate.as_f64(), dur, shots, captions)
    };
    let words = {
        let mut w = crate::transcript::sequence_words(s);
        if w.is_empty() {
            w = crate::transcript::nested_words(s);
        }
        w
    };
    let plays = |s: &Session, at: i64| -> String {
        let Some(q) = s.active_sequence() else { return String::new() };
        let mut parts = Vec::new();
        for (i, t) in q.video_tracks.iter().enumerate().rev() {
            if let Some(c) = t.items.iter().find(|c| c.enabled && c.start.0 <= at && at < c.end().0) {
                let src = c.source_in.0 as f64 + (at - c.start.0) as f64 * c.speed;
                let item = s.project.item(c.item).map(|i| i.name.as_str()).unwrap_or("");
                let nm = if c.name.is_empty() { item } else { c.name.as_str() };
                parts.push(format!("V{} \"{nm}\" @{:.1}", i + 1, src / TICKS_PER_SECOND as f64));
            }
        }
        parts.join(" + ")
    };
    let mids: Vec<f64> = shots.iter().map(|(a, b)| (a + (b - a) / 2) as f64 / TICKS_PER_SECOND as f64).collect();
    let screens: Vec<String> = if screen && !mids.is_empty() {
        let mids_r: Vec<f64> = mids.iter().map(|m| (m * 100.0).round() / 100.0).collect();
        match aside(s, "qc.sequence", json!({"times": mids_r, "compact": true})) {
            Ok(r) => r["frames"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| f.as_str().unwrap_or("").split_once(": ").map_or(String::new(), |(_, rest)| rest.to_string()))
                .collect(),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let mix = aside(s, "audio.levels", json!({})).ok();
    let mut out = Vec::new();
    let mut head = format!("\"{name}\" {w}x{h} {:.2} fps, {:.2} s, {} shots", fps, secs(dur), shots.len());
    if !captions.is_empty() {
        head.push_str(&format!(", {}", captions.join(", ")));
    }
    if let Some(m) = &mix {
        head.push_str(&format!(", mix {} LUFS / {} dBTP", m["mix"]["lufs"], m["mix"]["truePeakDbtp"]));
        for t in m["tracks"].as_array().into_iter().flatten() {
            head.push_str(&format!(
                "; {} {} {} LUFS",
                t["track"].as_str().unwrap_or(""),
                t["type"].as_str().filter(|x| !x.is_empty()).unwrap_or("audio"),
                t["lufs"]
            ));
            if t["ducked"] == true {
                head.push_str(" ducked");
            }
        }
    }
    out.push(head);
    for (i, (a, b)) in shots.iter().enumerate() {
        let said: Vec<&str> = words.iter().filter(|w| w.start.0 >= *a && w.start.0 < *b).map(|w| w.text.as_str()).collect();
        let said = match said.len() {
            0 => String::new(),
            n if n > 18 => format!(" \"{} ... {}\"", said.get(..9).unwrap_or(&[]).join(" "), said.get(n - 6..).unwrap_or(&[]).join(" ")),
            _ => format!(" \"{}\"", said.join(" ")),
        };
        // what is on screen in the middle of the shot (the check's own frame line: tracks, source second, box,
        // captions, faces), else just what plays there
        let mid = a + (b - a) / 2;
        let screen = screens.get(i).filter(|x| !x.is_empty()).cloned().unwrap_or_else(|| plays(s, mid));
        let l = format!("{:>2} {:.2}-{:.2}{said} | {screen}", i + 1, *a as f64 / TICKS_PER_SECOND as f64, *b as f64 / TICKS_PER_SECOND as f64);
        out.push(l);
    }
    Ok(out)
}

fn check(s: &mut Session, p: &Value) -> Result<Value> {
    let mut r = check_only(s, p)?;
    // V5: how the edit reads, after any fix (side C only; empty = left out)
    let reads = crate::readout::reads(s);
    if !reads.is_empty()
        && let Some(o) = r.as_object_mut()
    {
        o.insert("reads".into(), json!(reads));
    }
    // picture problems text can't show + the look fact (grain) (both sides; left out when fine)
    let (warn, look) = crate::warn::checks(s);
    if let Some(o) = r.as_object_mut() {
        if let Some(w) = warn {
            // where the reply has `reads` (side C reads those lines), the warn line is their last line, not a key
            match o.get_mut("reads").and_then(Value::as_array_mut) {
                Some(reads) => reads.push(json!(w)),
                None => {
                    o.insert("warn".into(), json!(w));
                }
            }
        }
        if let Some(g) = look {
            o.insert("look".into(), json!(g));
        }
    }
    Ok(r)
}

fn check_only(s: &mut Session, p: &Value) -> Result<Value> {
    let mut q = p.clone();
    let fix = q.as_object_mut().and_then(|o| o.remove("fix")).and_then(|v| v.as_bool()).unwrap_or(false);
    // a length, loudness, range, moments or the optional lines asked for: the review measures those (the physics
    // check does not), after the physics fix when one is asked for too
    if ["target", "loudness", "all", "from", "to", "times"].iter().any(|k| q.get(*k).is_some()) {
        let fixed = match (fix, first_of(&["qc.physics"])) {
            (false, _) => None,
            (true, Some(id)) => Some(call(s, id, json!({"fix": true}))?),
            (true, None) => Some(call(s, "qc.fix", json!({}))?),
        };
        let mut r = call(s, "qc.review", q)?;
        if let (Some(f), Some(o)) = (fixed, r.as_object_mut()) {
            o.insert("fixed".into(), f.get("fixed").cloned().unwrap_or(f));
        }
        return Ok(r);
    }
    // lane A's physics-only check (each line measured / estimated / not checked; fix = physics only)
    if let Some(id) = first_of(&["qc.physics"]) {
        return call(s, id, json!({"fix": fix}));
    }
    if fix {
        let r = call(s, "qc.fix", json!({}))?;
        return Ok(r);
    }
    call(s, "qc.review", q)
}

fn version(s: &mut Session, p: &Value) -> Result<Value> {
    use crate::edit_versions as ev;
    // bare words (`version open v2`, `version compare v1 v2`) arrive as one list: the action, then its labels
    let words: Vec<&str> = p.get("action").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if p.get("action").is_some_and(|a| !a.is_string()) && words.is_empty() {
        return Err(bad("version", "version save | option | list | open=v2 | compare a=v1 b=v2"));
    }
    let action = p.get("action").and_then(Value::as_str).or(words.first().copied()).unwrap_or(if p.get("open").is_some() {
        "open"
    } else if p.get("a").is_some() {
        "compare"
    } else {
        "list"
    });
    let word = |i: usize| words.get(i).copied();
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let label_seq = |s: &Session, label: &str| -> Result<assembly_project::ItemId> {
        let edit = ev::edit_of(&s.project, seq).ok_or_else(|| EngineError::Other("the open cut is not a version yet: `version save` first".into()))?;
        version_by_label(&ev::versions(&s.project, &edit), label)
    };
    let rest = words.get(1..).map(|w| w.join(" ")).unwrap_or_default();
    if !rest.is_empty() && !matches!(action, "open" | "compare") {
        return Err(bad("version", format!("`{rest}`: version {action} name=\"...\"")));
    }
    match action {
        "list" => {
            let Some(edit) = ev::edit_of(&s.project, seq) else {
                return Ok(json!({"versions": [], "note": "the open cut is not a version yet; `version save name=...` makes it v1"}));
            };
            let open = ev::version_of(&s.project, seq).map(|v| v.label);
            let list: Vec<String> = ev::versions(&s.project, &edit)
                .iter()
                .map(|v| {
                    let mut l = format!("{} {}", v.label, v.name);
                    if !v.note.is_empty() {
                        l.push_str(&format!(" ({})", v.note));
                    }
                    if v.set_aside {
                        l.push_str(" [hidden]");
                    }
                    l
                })
                .collect();
            Ok(json!({"edit": edit, "open": open, "versions": list}))
        }
        "save" => {
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let note = p.get("note").and_then(Value::as_str).unwrap_or("");
            // the v1 a first build tagged: the first save names it in place (as the first save of an untagged cut does)
            let auto = s.project.item(seq).is_some_and(|i| i.metadata.contains_key(crate::edit_list::META_AUTO_VERSION));
            if let (true, Some(v)) = (auto, ev::version_of(&s.project, seq)) {
                let stage = p.get("stage").and_then(Value::as_str).unwrap_or(&v.stage).to_string();
                let nm = if name.is_empty() { stage.clone() } else { name.to_string() };
                let note = note.to_string();
                s.edit("Save Version", |pr, _| {
                    if let Some(it) = pr.items.get_mut(&seq) {
                        it.metadata.remove(crate::edit_list::META_AUTO_VERSION);
                        it.metadata.insert("appa.stage".into(), stage.clone());
                        it.metadata.insert("appa.versionName".into(), nm.clone());
                        if !note.is_empty() {
                            it.metadata.insert("appa.versionNote".into(), note.clone());
                        }
                    }
                    Ok(())
                })?;
                return Ok(json!({"edit": ev::edit_of(&s.project, seq), "version": v.number, "label": v.label, "sequence": seq.0}));
            }
            if ev::edit_of(&s.project, seq).is_none() {
                // the first save: the open cut becomes v1 of an edit named after it; a cut rebuilt as a new
                // sequence under an edit's name counts on from that edit's last version (v3, not v1 again)
                let edit = s.project.item(seq).map(|i| i.name.clone()).unwrap_or_else(|| "Edit".into());
                let (number, parent) = match ev::versions(&s.project, &edit).last() {
                    Some(last) => (ev::next_number(&s.project, &edit), Some(last.number)),
                    None => (1, None),
                };
                let stage = p.get("stage").and_then(Value::as_str).unwrap_or(ev::STAGES[0]).to_string();
                let nm = if name.is_empty() { stage.clone() } else { name.to_string() };
                s.edit("Save Version", |pr, _| {
                    ev::tag_new(pr, seq, &ev::NewVersion { edit: &edit, number, parent, stage: &stage, name: &nm, note, option: "" });
                    if let Some(it) = pr.items.get_mut(&seq) {
                        it.metadata.insert("appa.tier".into(), "milestone".into());
                    }
                    Ok(())
                })?;
                let label = ev::version_of(&s.project, seq).map_or_else(|| format!("v{number}"), |v| v.label);
                return Ok(json!({"edit": edit, "version": number, "label": label, "sequence": seq.0}));
            }
            let mut q = json!({"tier": "milestone"});
            if !name.is_empty() {
                q["name"] = json!(name);
            }
            let r = call(s, "editVersion.duplicate", q)?;
            open_only(s, seq, r["sequence"].as_u64())?;
            if !note.is_empty()
                && let Some(new) = r["sequence"].as_u64().map(assembly_project::ItemId)
            {
                let note = note.to_string();
                s.edit("Version Note", |pr, _| {
                    if let Some(it) = pr.items.get_mut(&new) {
                        it.metadata.insert("appa.versionNote".into(), note.clone());
                    }
                    Ok(())
                })?;
            }
            Ok(r)
        }
        "option" => {
            let r = call(s, "editVersion.addOption", json!({"name": p.get("name")}))?;
            open_only(s, seq, r["sequence"].as_u64())?;
            Ok(r)
        }
        "open" => {
            let label = p
                .get("open")
                .or_else(|| p.get("name"))
                .and_then(Value::as_str)
                .or((!rest.is_empty()).then_some(rest.as_str()))
                .ok_or_else(|| bad("version", "version open=v2"))?;
            let to = label_seq(s, label)?;
            open_only(s, seq, Some(to.0))?;
            // the label it has on the list ("v1" opens "v1 A" once v1 has options)
            let label = ev::version_of(&s.project, to).map_or_else(|| label.to_string(), |v| v.label);
            Ok(json!({"open": label, "sequence": to.0}))
        }
        "compare" => {
            let (a, b) = (p.get("a").and_then(Value::as_str).or(word(1)).unwrap_or(""), p.get("b").and_then(Value::as_str).or(word(2)).unwrap_or(""));
            let (sa, sb) = (label_seq(s, a)?, label_seq(s, b)?);
            let facts = |s: &Session, id: assembly_project::ItemId| -> Value {
                s.project.sequence(id).map_or(Value::Null, |q| {
                    let clips: usize = q.video_tracks.iter().chain(q.audio_tracks.iter()).map(|t| t.items.len()).sum();
                    let caps: usize = q.caption_tracks.iter().map(|t| t.captions.len()).sum();
                    json!({"seconds": secs(q.duration()), "clips": clips, "captions": caps, "tracks": format!("V{} A{} C{}", q.video_tracks.len(), q.audio_tracks.len(), q.caption_tracks.len())})
                })
            };
            Ok(json!({a: facts(s, sa), b: facts(s, sb)}))
        }
        other => Err(bad("version", format!("`{other}`: version save | option | list | open=v2 | compare a=v1 b=v2"))),
    }
}

/// The version a label names, as `version list` prints it ("v2", "v1 B"; any case, spaces optional: "v1b", "1 B"), else
/// what its tab shows (the picked option's "v1"), else its name when only one version has it, else the version a plain
/// number was before it got options ("v1" = "v1 A"). A miss names the labels.
fn version_by_label(vs: &[crate::edit_versions::Version], label: &str) -> Result<assembly_project::ItemId> {
    let norm = |x: &str| -> String {
        let x: String = x.chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_')).flat_map(char::to_lowercase).collect();
        x.strip_prefix('v').map(str::to_string).unwrap_or(x)
    };
    let want = norm(label);
    let named: Vec<_> = vs.iter().filter(|v| v.name.trim().eq_ignore_ascii_case(label.trim())).collect();
    vs.iter()
        .find(|v| norm(&v.label) == want)
        .or_else(|| vs.iter().find(|v| v.tab != v.label && norm(&v.tab) == want))
        .or(if named.len() == 1 { named.first().copied() } else { None })
        .or_else(|| vs.iter().find(|v| v.option == "A" && v.label.split(' ').next().is_some_and(|n| norm(n) == want)))
        .map(|v| v.seq)
        .ok_or_else(|| {
            let labels: Vec<&str> = vs.iter().map(|v| v.label.as_str()).collect();
            EngineError::Other(format!("no version `{label}` of this edit; versions: {}", labels.join(", ")))
        })
}

/// Open `to` and close the tab of the version it came from: one tab per edit.
fn open_only(s: &mut Session, from: assembly_project::ItemId, to: Option<u64>) -> Result<()> {
    let Some(to) = to else { return Ok(()) };
    aside(s, "sequence.open", json!({"item": to}))?;
    if to != from.0 && has("sequence.close") {
        let _ = aside(s, "sequence.close", json!({"item": from.0}));
    }
    Ok(())
}

fn export(s: &mut Session, p: &Value) -> Result<Value> {
    let file = p.get("file").and_then(Value::as_str).ok_or_else(|| bad("export", "export /abs/out/final.mp4 (only when the user asks for a file)"))?;
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let format = match ext.as_str() {
        "mp4" | "m4v" => "h264",
        "mov" => "prores",
        "wav" => "wav",
        "aif" | "aiff" => "aiff",
        "png" => "png",
        "gif" => "gif",
        "mxf" => "mxf-op1a",
        _ => return Err(bad("export", format!("`.{ext}`: export to .mp4, .mov, .wav, .aiff, .png, .gif or .mxf"))),
    };
    let mut q = json!({"path": file, "format": format, "wait": true});
    // one end given: the other is the cut's start / end (never the whole cut silently)
    let (from, to) = (p.get("from").and_then(Value::as_f64), p.get("to").and_then(Value::as_f64));
    let end = || s.active_sequence().map(|q| q.duration().seconds());
    if let (Some(a), Some(b)) = (from.or(to.map(|_| 0.0)), to.or_else(|| from.and_then(|_| end()))) {
        q["range"] = json!("custom");
        q["startSeconds"] = json!(a);
        q["endSeconds"] = json!(b);
    }
    match p.get("captions").and_then(Value::as_str) {
        Some("burn") => q["burnCaptions"] = json!(true),
        Some(fmt @ ("srt" | "vtt")) => q["captionSidecar"] = json!(fmt),
        Some(o) => return Err(bad("export", format!("captions=`{o}`: burn, srt or vtt"))),
        None => {}
    }
    if p.get("audio") == Some(&json!(false)) {
        q["audio"] = json!(false);
    }
    if let Some((w, h)) = p.get("size").and_then(Value::as_str).and_then(|t| t.split_once(['x', 'X']))
        && let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>())
    {
        q["width"] = json!(w);
        q["height"] = json!(h);
    }
    call(s, "file.exportMedia", q)
}

fn notes(s: &mut Session, p: &Value) -> Result<Value> {
    match p.get("text").and_then(Value::as_str) {
        Some(t) => {
            let append = p.get("replace").and_then(Value::as_bool) != Some(true);
            call(s, "project.notes.set", json!({"text": t, "append": append}))
        }
        None => {
            let r = call(s, "project.summary", json!({"detail": "brief"}))?;
            Ok(json!({"notes": r.get("notes").cloned().unwrap_or(Value::Null)}))
        }
    }
}

#[cfg(test)]
#[path = "verbs_tests.rs"]
mod tests;
