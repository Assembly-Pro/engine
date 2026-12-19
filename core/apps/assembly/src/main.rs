//! Assembly Pro Engine headless CLI: every engine command is one shell call away, for scripts and AI agents.
//!
//! Run `assembly help` for the full reference (also in docs/agents.md).

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

mod args;
mod brief;
mod capture;
mod doctor;
mod lookup;
mod probe;
mod script;
mod share;
#[cfg(unix)]
mod watch;

use args::{Args, parse_value};
use assembly_automation::BridgeClient;
use assembly_engine::Session;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

const SHORT_HELP: &str = "\
assembly: edit video from the shell (headless engine; --bridge drives the running app)

START  `assembly exec guide` (pick your job, then `exec guide <job>`: one page that is enough)
VERBS  add find cut why page captions sound cutout look check version export notes: in seconds, quoted words and
       names (`commands` lists them; `describe <verb>`); a script line or `assembly --project p.assembly <verb> ...`

  run <script | ->              the whole job in one call, one command per line; --check first
  apply <script | ->            one change (a note) in one call: run + save + cut list + changed stills + what changed
  exec <id> [key=value ...]     one command (or '<json params>'); prints a short JSON answer
  commands <word>               commands for an everyday word (silence, crop, srt...), id, label or description: best 10
  describe <id>                 one command's params
  inspect [project|sequence]    · probe <media|folder...> · render --seconds S --out f.png
  --project p.assembly  --save  --save-as p.assembly  --full (whole answers)  --continue (run past failures)
  doctor                        something failing? run this first: version, GPU, capture tools, python, ffmpeg
  share <p.assembly>            one file showing how a project was made (prompts, steps, tokens, computer) to send someone
  plugins [install <f.wasm> | remove <id>]   effect plug-ins: list, install (checked + copied to the Plug-ins folder), remove
  help full                     every subcommand and option (export, presets, mcp, values, exit codes)
";

const HELP: &str = "\
assembly: Assembly Pro Engine from the shell (headless engine, or the live app with --bridge)

USAGE
  assembly [OPTIONS] <SUBCOMMAND> [ARGS]

SUBCOMMANDS
  <verb> [words] [key=value ...]  add | find | cut | why | page | captions | sound | cutout | look | check | version |
                                export | notes: one verb, in seconds, quoted words and names (`@take.mov`, `@cam`,
                                track names); bare words go to its main param (`find \"few words\"`); one undo step
  exec <id> [key=value ...]     run one command; prints its result as JSON
  exec <id> '<json params>'     same, params as one JSON object
  run <script | ->              a whole job in one call: one command per line, as `id key=value ... as=name`,
                                {\"id\",\"params\",\"as\"?} (may span lines) or [\"id\",{params},\"as\"] (# // comments ok).
                                Every line is checked first (ids, params, references): when any is
                                wrong, all problems are listed and nothing runs. References:
                                  \"as\":\"seq\" names a line's result; later \"$seq.sequence\",
                                  \"$imp.items[0]\", \"$imp.items[-1]\", \"$seq\" use it (whole
                                  string values; numbers stay numbers); \"@take3.mov\" = the id
                                  of the item with that name (text when none has it);
                                  \"$$x\" / \"@@x\" = literal \"$x\" / \"@x\".
                                Prints one short line per command (key ids; queries and failures in
                                full; --full prints every result), then {\"done\",\"ran\",\"failed\"}.
                                --check: only check, list every problem with a fix, change nothing.
                                --continue: run past failed lines (lines using their names are
                                skipped). --save/--save-as save only if every line succeeded
                                (or with --continue).
  apply <script | -> [--out DIR] [--sequence ID]
                                one change in one call (needs --project; a missing project is made):
                                runs the script like `run` and saves only when every line worked (a
                                failing line saves nothing and is printed with its error and the
                                params it takes); then writes DIR/cutlist.json (the cut as source
                                pieces) and DIR/deliverable.json (default DIR: ./out), re-renders only
                                the remembered stills (file.exportStills) whose picture changed, and
                                prints what changed: length, source ranges removed / added with their
                                words, picture changes, captions, and only the problems the change
                                itself made (a word cut into at a new join, black, a sliver).
                                With --bridge 127.0.0.1:PORT: the same in the app (one edit.apply
                                call; DIR only with --out; no `$name` results)
  commands [filter] [--json]    the verbs (a filter: the verbs it means); --all: every editor action too
  describe <id>                 one command as JSON (menu, shortcut, params, enabled now)
  inspect [project|sequence]    project tree or active sequence as JSON (default: both)
  import <file>...              import media into the project
  export <out> [--preset name] [--format f] [--range r] [--start s --end s] [--settings json]
                                export the active sequence and wait for it to finish: with an
                                export preset (`export --list-presets`; built-in or the user's), or
                                a format (h264|hevc|prores|dnxhr|mjpeg|mxf-op1a|mxf-opatom|png|tiff|bmp|gif|wav|aiff,
                                guessed from the extension; .mp4 is h264); --range entire|inOut|workArea, or a custom
                                range in seconds; --settings is ExportSettings JSON merged over the
                                preset; --queue adds to the export queue and runs it instead;
                                --gpu auto|off: composite on the GPU when the machine has one
                                (default auto; the result's `renderer` says which ran) or always
                                on the CPU (off: the byte-exact, deterministic reference renderer)
  export --list-presets [query] list export presets (name, category, format) as JSON
  render --seconds S --out f.png [--max 640]     render one Program frame to PNG (--max: long side px, the way to peek; --scale 0.5)
  replay <page.html | url | module.js | folder> --seconds D [--start S] [--fps 30] [--size 1920x1080] [--name N]
         [--control auto|clock|gsap|fn:NAME] [--at S] [--windows N] [--refs N] [--composition ID] [--new]
                                run an agent's animated page once: HTML / SVG with the built-in renderer
                                (no Node or browser), the rest (WebGL, video, URLs) with tools/capture
                                (Node + a headless browser); also a Node canvas or SVG-per-frame module, or a
                                Remotion project: --composition picks one, else the one named --name
                                or the only one; its size, fps and length are used, --seconds optional),
                                record every frame, and place it as native graphic
                                clips at --at seconds (else the playhead); replaying the same page again
                                replaces its earlier clip in place (--new adds another); needs --project or --save-as
                                (the capture is kept in <project folder>/captures/)
  probe <media|folder>... [--image-sequence]   (several files or a folder: one line each)
                                media info as JSON, with MXF / Ogg / BWF details; with
                                --image-sequence <media> is the first numbered still of a sequence
  bench-decode <media> [--frames N]
  mcp                           MCP server on stdio (headless, or --bridge to the live app)
  plugins [list]                effect plug-ins installed in the Plug-ins folder (<data dir>/Plug-ins): id, name,
                                version, params, broken files with the fix, plug-ins the open project lacks
  plugins install <file.wasm>   check a plug-in (sandboxed WebAssembly, plug-in API v1), copy it into the folder
                                as <id>.wasm and load it; a new build of the same id updates it
  plugins remove <id|name>      delete it from the folder (projects keep the effect; it renders unchanged)
  plugins folder                print the install folder. Use one: exec effects.apply clips=[id] effect=<plug-in id>
  doctor                        check this machine (run it first when something fails): engine version, the
                                GPU exports render on (stills render on the CPU), capture tools for code
                                graphics (Node, Playwright and its browser), python3, ffmpeg (+ drawtext);
                                JSON on stdout, plain text on stderr; only looks, never installs
  share <p.assembly> [--prompts-only | --with-footage] [--out FILE] [--session LOG[,LOG]] [--yes]
                                how this project was made, in one file to send someone: the prompts, every
                                step the AI agent took (tool + input, never its output), token use per
                                model, working time, this computer, the project file and its notes, as
                                <name>-share.zip next to the project. Read from the project, its in-app Chat
                                log and the Claude Code / Codex session logs that name it (--session picks
                                logs by hand). --prompts-only: one Markdown file with the summary and
                                prompts. --with-footage: the media files too. Shows what it will write and
                                asks first (--yes skips asking); removes API keys, the home folder path and
                                the user name; no AI call, nothing uploaded
  help, --help, -h              this text
  --version                     print the version and the commit it was built from

OPTIONS
  --project <p.assembly>          open this project first (headless)
  --demo                        open the built-in demo project (headless)
  --save                        save the project back to --project when done
  --save-as <p.assembly>          save the project to this path when done
  --bridge <127.0.0.1:PORT>     send commands to the running app (started with `--control PORT`)
  --assistant-only             MCP: expose only podcast inspection and dry-run tools
  --data-dir <dir>              engine data directory for user export presets (headless;
                                default: the app's data directory)
  --continue, --keep-going      `run`: report failing lines and continue
  --full                        the commands' full answers (default is the brief agent mode below)
  --pretty                      indented JSON (default: one line; --compact is still accepted)

BRIEF OUTPUT (default; --full turns it off)
  Output is one-line JSON. Reads that have a compact form answer with it unless the params set
  `compact` (sequence.inspect, captions.list, podcast.graphic.inspect, podcast.graphic.command;
  `inspect sequence` too); selection echoes are dropped. `run` prints its own short line per
  command (see RUN SCRIPTS). Verbs answer with what the next step needs: verdicts, counts, ids,
  ROUGH joins with their options, failures in full (a command's params on its first failure).

VALUES
  key=value parses value as JSON when it can (3.5, true, [1,2], {\"a\":1}), else as a string:
  `exec timeline.razor seconds=3.5`, `exec file.newBin name=Selects`.
  Times: 254016000000 ticks per second; most commands also take seconds=, frame= or timecode=.

EXIT STATUS
  0 success · 1 a command failed · 2 usage error
";

/// The commit this binary was built from (build.rs), else the engine's hand-set build label.
const BUILD: &str = match option_env!("ASSEMBLY_BUILD") {
    Some(b) => b,
    None => assembly_engine::ASSEMBLY_BUILD_ID,
};

fn usage(msg: impl std::fmt::Display) -> ! {
    eprintln!("assembly: {msg}\nRun `assembly help` for usage.");
    exit(2)
}

fn fail(msg: impl std::fmt::Display) -> ! {
    // bounded: an error may echo a caller's value
    eprintln!("assembly: {}", assembly_engine::clip_text(&msg.to_string(), 16_000));
    exit(1)
}

/// The picture checks an export ran while it encoded ([`Backend::checks_while_exporting`]).
type Checked = Arc<Mutex<Option<(Option<String>, Option<String>)>>>;

/// Where commands go: an in-process session, or the desktop app's control channel.
enum Backend {
    Local(Box<Session>),
    Bridge(BridgeClient),
}

impl Backend {
    fn open(a: &Args) -> Self {
        if let Some(addr) = a.opt("--bridge") {
            if a.opt("--project").is_some() || a.flag("--demo") {
                usage("--bridge drives the running app; open projects there (exec file.open path=…)");
            }
            return Backend::Bridge(BridgeClient::new(addr).unwrap_or_else(|e| usage(e)));
        }
        let mut s = Session::default();
        // user export presets (and other per-user libraries) from the data directory
        if let Some(dir) = a.opt("--data-dir").map(std::path::PathBuf::from).or_else(assembly_engine::autosave::default_data_dir) {
            s.export_presets.set_dir(&dir);
            // effect plug-ins installed in `<dir>/Plug-ins` (before the project opens, so its plug-in effects render)
            assembly_engine::plugins::load_installed(&assembly_engine::plugins::folder_in(&dir));
            // and the show libraries (`<dir>/show-library`), so headless workflow steps see the show's designs and kit
            s.data_dir = Some(dir);
        }
        // The shell's working folder counts as approved for this run (never saved: no prefs file
        // headless), so `file.exportStills {dir}` and footage can sit next to the project folder.
        if let Ok(cwd) = std::env::current_dir() {
            s.prefs.media.approved_import_folders.push(cwd.to_string_lossy().into_owned());
        }
        // No proxy jobs on import: a headless run ends before one finishes, and it wrote the
        // proxies next to the source media.
        s.prefs.media.proxy_mode = "off".into();
        // a caption size / height change says where the captions now sit (no still needed)
        s.caption_lines = true;
        // ...and so does the system temp folder (scratch stills and test copies)
        for t in [std::env::temp_dir(), std::path::PathBuf::from("/tmp")] {
            if let Ok(t) = std::fs::canonicalize(t) {
                s.prefs.media.approved_import_folders.push(t.to_string_lossy().into_owned());
            }
        }
        // `apply` makes a project that does not exist yet (the script builds it)
        if let Some(p) = a.opt("--project").filter(|p| a.pos(0) != Some("apply") || std::path::Path::new(&absolute(p)).exists()) {
            let t0 = std::time::Instant::now();
            let opened = s.execute("file.open", json!({"path": absolute(p)}));
            if std::env::var_os("ASSEMBLY_TIMINGS").is_some() {
                eprintln!("[timing] file.open {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0);
            }
            match opened {
                Ok(v) => note_new_path(&v),
                Err(e) => fail(e),
            }
        } else if a.flag("--demo") {
            let _ = s.execute("file.openDemoProject", json!({}));
        } else if let Some(p) = a.opt("--save-as") {
            // a build saved at the end already knows where it goes: page captures, cut-outs and stills land next to
            // it during the run (nothing is written to that path before the save)
            s.path = Some(absolute(p));
        }
        // the folder holding the project's folder counts too (`job/out/stills` next to `job/project/p.assembly`)
        // (never a home folder or one above it)
        if let Some(job) =
            a.opt("--project").or(a.opt("--save-as")).and_then(|p| std::path::Path::new(&absolute(p)).parent()?.parent().map(|d| d.to_path_buf()))
            && std::env::var_os("HOME").is_none_or(|h| !std::path::Path::new(&h).starts_with(&job))
            && job.components().count() > 3
        {
            s.prefs.media.approved_import_folders.push(job.to_string_lossy().into_owned());
        }
        Backend::Local(Box::new(s))
    }

    async fn exec(&mut self, id: &str, mut params: Value) -> Result<Value, String> {
        absolutize_paths(id, &mut params);
        match self {
            Backend::Local(s) if std::env::var_os("ASSEMBLY_TIMINGS").is_some() => {
                let t0 = std::time::Instant::now();
                let r = s.execute(id, params).map_err(|e| e.to_string());
                eprintln!("[timing] {id} {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0);
                r
            }
            Backend::Local(s) => s.execute(id, params).map_err(|e| e.to_string()),
            Backend::Bridge(b) => b.call("engine.execute", json!({"command": id, "params": params})).await.map_err(|e| e.to_string()),
        }
    }

    /// Save to the --project path (`--save`) or to `--save-as`. Bridge mode saves in the app. True when
    /// it saved.
    async fn finish(&mut self, a: &Args) -> bool {
        let r = if let Some(p) = a.opt("--save-as") {
            // a new project's folder is made, so the work of the call is never lost to a missing folder
            if let (Backend::Local(_), Some(d)) = (&*self, std::path::Path::new(&absolute(p)).parent()) {
                let _ = std::fs::create_dir_all(d);
            }
            Some(self.exec("file.saveAs", json!({"path": absolute(p)})).await)
        } else if a.flag("--save") {
            // `--project` was opened: the project's own path (an old project file opens as its `.assembly`
            // copy when it has one, and the engine never rewrites an old file)
            Some(self.exec("file.save", json!({})).await)
        } else {
            None
        };
        match r {
            Some(Err(e)) => fail(format!("saving: {e}")),
            Some(Ok(v)) => {
                note_new_path(&v);
                if let Backend::Local(s) = self {
                    write_project_md(s);
                }
                true
            }
            None => false,
        }
    }

    /// The open project's change counter (headless only), to tell whether a call changed it.
    fn revision(&self) -> Option<u64> {
        match self {
            Backend::Local(s) => Some(s.revision),
            Backend::Bridge(_) => None,
        }
    }

    /// A change to `--project` without `--save` would be lost when the call ends. A note (keeping it is the call's
    /// whole point) is saved; any other change says so in one line. Silent when nothing changed. Not `version`: a
    /// saved version opens its copy, so an unasked save would switch the working sequence mid-note (revision lanes
    /// combined bench 12-11: an agent's "before-rev1" checkpoint moved the work to the copy and cost ~20 calls).
    async fn keep_or_say(&mut self, a: &Args, id: &str, changed: bool) {
        if !changed || a.flag("--save") || a.opt("--save-as").is_some() || a.opt("--project").is_none() || matches!(self, Backend::Bridge(_)) {
            return;
        }
        if !matches!(id, "notes" | "project.notes.set") {
            println!("{UNSAVED}");
            return;
        }
        match self.exec("file.save", json!({})).await {
            Ok(v) => {
                note_new_path(&v);
                if let Backend::Local(s) = self {
                    write_project_md(s);
                }
            }
            Err(e) => fail(format!("saving: {e}")),
        }
    }

    /// Remember a command that worked as this project's example of it (headless only). True when the
    /// command had no example yet.
    fn remember(&mut self, id: &str, params: &Value) -> bool {
        match self {
            Backend::Local(s) => assembly_engine::project_note::remember_call(s, id, params),
            Backend::Bridge(_) => false,
        }
    }
}

/// Said when a change to `--project` is dropped because the call had no `--save`.
const UNSAVED: &str = "not saved: add --save to keep this change";

/// The CLI as the user called it (so a printed command can be pasted back).
fn cli_name() -> String {
    std::env::args().next().unwrap_or_else(|| "assembly".into())
}

/// Saved projects in the working folder or one folder down (`--project` wins).
fn find_projects(a: &Args) -> Vec<String> {
    if let Some(p) = a.opt("--project") {
        return vec![p.to_string()];
    }
    let mut out = Vec::new();
    let is_proj = |p: &std::path::Path| p.extension().and_then(|e| e.to_str()).is_some_and(assembly_engine::format::is_project_extension) && p.is_file();
    let Ok(rd) = std::fs::read_dir(".") else { return out };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for e in entries {
        if is_proj(&e) {
            out.push(e.to_string_lossy().trim_start_matches("./").to_string());
        } else if e.is_dir()
            && let Ok(sub) = std::fs::read_dir(&e)
        {
            let mut sub: Vec<_> = sub.flatten().map(|x| x.path()).filter(|x| is_proj(x)).collect();
            sub.sort();
            out.extend(sub.into_iter().map(|x| x.to_string_lossy().trim_start_matches("./").to_string()));
        }
        if out.len() >= 3 {
            break;
        }
    }
    out
}

/// One line for an agent coming back to a saved project: read its project note first, not the help.
fn project_hint(a: &Args) -> Option<String> {
    let ps = find_projects(a);
    let first = ps.first()?;
    let also = if ps.len() > 1 { format!(" (also here: {})", ps[1..].join(", ")) } else { String::new() };
    if std::path::Path::new(&format!("{first}.md")).is_file() {
        return Some(format!(
            "EXISTING PROJECT {first}{also}. Coming back to it? Read `{first}.md` first (your notes, a working example per command, the timeline with words): it replaces this help and the guides; skip them. Next day: search once (`exec transcript.search \"few words\"`), then act."
        ));
    }
    Some(format!(
        "EXISTING PROJECT {first}{also}. Revising it? Run `{} --project {first} exec project.summary` first: the last session's notes, every edit list with ids, remembered stills and the exact calls that revise it (no guide or old scripts to re-read).",
        cli_name()
    ))
}

fn print_help(a: &Args, full: bool) {
    if let Some(h) = project_hint(a) {
        println!("{h}\n");
    }
    print!("{}", if full { HELP } else { SHORT_HELP });
}

/// One line when the project now lives in a new `.assembly` file because `--project` named an old project
/// file (the engine never rewrites those): scripts and agents use the new path from then on.
fn note_new_path(v: &Value) {
    if v.get("oldProject").is_some()
        && let Some(note) = v["note"].as_str()
    {
        eprintln!("assembly: {note}");
    }
}

/// `<project>.assembly.md` next to a saved project, the project note (`assembly_engine::project_note`):
/// what an agent coming back reads first.
fn write_project_md(s: &Session) {
    if let (Some(path), Some(md)) = (s.path.as_deref(), assembly_engine::project_note::note(s, &cli_name())) {
        let _ = std::fs::write(format!("{path}.md"), md);
    }
}

/// A path from the command line, relative to the shell's working folder, made absolute (the
/// engine resolves project-relative paths such as `file.exportStills {dir}` from it).
fn absolute(p: &str) -> String {
    // `../out` from the shell's folder is a plain folder path (the engine refuses `..` in paths)
    let lexical = |a: std::path::PathBuf| {
        let mut out = std::path::PathBuf::new();
        for c in a.components() {
            match c {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                c => out.push(c),
            }
        }
        out
    };
    std::path::absolute(p).map_or_else(|_| p.to_string(), |a| lexical(a).to_string_lossy().into_owned())
}

/// File and caption commands take absolute paths; on the command line a relative `path`, `dir`
/// or `paths` item means "from the shell's working folder", as it does for every other tool.
fn absolutize_paths(id: &str, params: &mut Value) {
    let fix = |v: &mut Value| {
        if let Some(t) = v.as_str().filter(|t| !t.is_empty() && !t.contains("://") && !std::path::Path::new(t).is_absolute()) {
            *v = json!(absolute(t));
        }
    };
    // `add` files too: the project keeps where they are, not where the shell was
    if id == "add" {
        match params.get_mut("files") {
            Some(Value::Array(a)) => a.iter_mut().for_each(fix),
            Some(v) => fix(v),
            None => {}
        }
        return;
    }
    if !(id.starts_with("file.") || id.starts_with("captions.")) {
        return;
    }
    for k in ["path", "dir"] {
        if let Some(v) = params.get_mut(k) {
            fix(v);
        }
    }
    if let Some(a) = params.get_mut("paths").and_then(Value::as_array_mut) {
        a.iter_mut().for_each(fix);
    }
}

fn print(a: &Args, v: &Value) {
    let s = if a.flag("--pretty") { serde_json::to_string_pretty(v) } else { serde_json::to_string(v) };
    println!("{}", s.unwrap_or_default());
}

/// Reads that have a smaller agent form (`compact: true`), asked for by default in brief mode.
const COMPACT_READS: &[&str] = &["sequence.inspect", "captions.list", "podcast.graphic.inspect", "podcast.graphic.command"];
/// A `run` line's result over this many bytes is summarized in brief mode.
/// Brief mode (the default): every command's answer an agent reads stays small.
fn brief(a: &Args) -> bool {
    !a.flag("--full")
}

/// Brief mode asks a read for its compact form unless the caller chose.
fn brief_params(a: &Args, id: &str, mut params: Value) -> Value {
    if brief(a)
        && COMPACT_READS.contains(&id)
        && let Some(p) = params.as_object_mut()
    {
        p.entry("compact").or_insert(json!(true));
    }
    // fonts.list: the bundled fonts (the ones that draw the same in a page and in the engine) unless asked
    // (`system: true`); the system scan is ~500 families, most of them private UI fonts
    if brief(a)
        && id == "fonts.list"
        && let Some(p) = params.as_object_mut()
    {
        p.entry("system").or_insert(json!(false));
    }
    // transcript.read: words without their start times unless asked (`times: true`); paragraphs keep s/e
    if brief(a)
        && id == "transcript.read"
        && let Some(p) = params.as_object_mut()
    {
        p.entry("times").or_insert(json!(false));
    }
    // qc.review {sheet: true} in a build that is not saved yet (`--save-as`): the sheet goes where the project's
    // Stills folder will be
    if id == "qc.review"
        && a.opt("--project").is_none()
        && let Some(dest) = a.opt("--save-as")
        && let Some(p) = params.as_object_mut()
        && p.get("sheet") == Some(&json!(true))
        && let Some(dir) = std::path::Path::new(&absolute(dest)).parent().map(|d| d.join("Stills"))
    {
        let _ = std::fs::create_dir_all(&dir);
        p.insert("sheet".into(), json!(dir.join("review-sheet.png").to_string_lossy()));
    }
    params
}

/// Brief mode drops the selection echo some commands add to their answer.
fn brief_result(a: &Args, mut v: Value) -> Value {
    if brief(a)
        && let Some(o) = v.as_object_mut()
    {
        if o.len() > 1 {
            o.remove("selection");
        }
        // transcript.search: a match's times in seconds (s/e) only, not again in ticks
        if let Some(Value::Array(ms)) = o.get_mut("matches") {
            for m in ms.iter_mut().filter_map(Value::as_object_mut) {
                if m.contains_key("s") && m.contains_key("e") {
                    m.remove("start");
                    m.remove("end");
                }
            }
        }
        // file.exportStills: one folder + file names instead of an absolute path per still
        if let Some(Value::Array(st)) = o.get("stills").cloned()
            && let Some(dir) = st.first().and_then(|x| x["path"].as_str()).and_then(|p| std::path::Path::new(p).parent())
            && st.iter().all(|x| x["path"].as_str().is_some_and(|p| std::path::Path::new(p).parent() == Some(dir)))
        {
            let names: Vec<Value> =
                st.iter().filter_map(|x| std::path::Path::new(x["path"].as_str()?).file_name()).map(|n| json!(n.to_string_lossy())).collect();
            let dir = dir.to_path_buf();
            o.insert("dir".into(), json!(dir.to_string_lossy()));
            o.insert("stills".into(), Value::Array(names));
            // `look`'s sheet is the path itself
            let sheet = o.get_mut("sheet").and_then(|sh| if sh.is_string() { Some(sh) } else { sh.get_mut("path") });
            if let Some(sp) = sheet
                && let Some(name) = sp.as_str().and_then(|p| std::path::Path::new(p).strip_prefix(&dir).ok()).map(|n| n.to_string_lossy().to_string())
            {
                *sp = json!(name);
            }
        }
    }
    v
}

/// `guide.editing {topic}` as text (`None` = the full editing guide).
async fn guide_text(b: &mut Backend, topic: Option<&str>) -> String {
    let p = topic.map(|t| json!({"topic": t})).unwrap_or(json!({}));
    match b.exec("guide.editing", p).await {
        Ok(v) => v["guide"].as_str().unwrap_or("").to_string(),
        Err(e) => fail(format!("guide: {e}")),
    }
}

async fn print_guide(a: &Args, topic: Option<&str>) {
    if let Some(h) = project_hint(a) {
        println!("{h}\n");
    }
    let mut b = Backend::open(a);
    let t = guide_text(&mut b, topic).await;
    print!("{t}");
    if !t.ends_with('\n') {
        println!();
    }
}

/// Export format from the output file's extension.
fn format_for(path: &str) -> Option<&'static str> {
    let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp4" | "m4v" => "h264",
        "mov" => "prores",
        "mxf" => "mxf-op1a",
        "png" => "png",
        "gif" => "gif",
        "wav" => "wav",
        "tif" | "tiff" => "tiff",
        "bmp" => "bmp",
        "aif" | "aiff" => "aiff",
        _ => return None,
    })
}

/// `assembly plugins` in plain words (stderr; the JSON goes to stdout).
fn plugins_text(v: &Value) -> String {
    let mut out = format!("Plug-ins folder: {}\n", v["folder"].as_str().unwrap_or("(none: set ASSEMBLY_DATA_DIR)"));
    let list = v["plugins"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        out.push_str("No plug-ins installed. Install one: assembly plugins install <file.wasm>\n");
    }
    for p in &list {
        let params: Vec<String> = p["params"].as_array().map(|ps| ps.iter().filter_map(|q| q["id"].as_str().map(str::to_string)).collect()).unwrap_or_default();
        out.push_str(&format!(
            "  {} ({}) {}  {}  params: {}\n",
            p["name"].as_str().unwrap_or(""),
            p["id"].as_str().unwrap_or(""),
            p["version"].as_str().unwrap_or(""),
            if p["loaded"] == true { "loaded" } else { "not loaded" },
            params.join(", ")
        ));
    }
    for e in v["errors"].as_array().cloned().unwrap_or_default() {
        out.push_str(&format!("  BROKEN {}: {}\n", e["file"].as_str().unwrap_or(""), e["error"].as_str().unwrap_or("")));
    }
    for m in v["missing"].as_array().cloned().unwrap_or_default() {
        out.push_str(&format!("  MISSING {} (the open project uses it; it renders as no change until installed)\n", m.as_str().unwrap_or("")));
    }
    out.trim_end().to_string()
}

/// Exit the process, first letting a background GPU start leave the driver (at most 10 s): exiting
/// while that thread is inside it crashes in the exit handlers on Linux (Mesa Vulkan).
fn exit(code: i32) -> ! {
    assembly_engine::podcast_graphics::wait_for_background_gpu(std::time::Duration::from_secs(10));
    std::process::exit(code)
}

fn main() {
    // heavy commands run watched: a kill by the system (out of memory) is said, not silent
    #[cfg(unix)]
    watch::run_watched();
    cli();
    exit(0)
}

#[tokio::main]
async fn cli() {
    if matches!(std::env::args().nth(1).as_deref(), Some("--version" | "-V")) {
        println!("assembly {} ({}) Assembly Pro Engine", env!("CARGO_PKG_VERSION"), BUILD);
        return;
    }
    // OS hardware video decoders (VideoToolbox on macOS) in front of our own, as in the desktop app.
    let _ = assembly_platform::register();
    // no monitor, no playback: idle clips' decoded frames go at once (many-clip checks stay within memory)
    assembly_codecs::gop::set_headless();
    // exports composite on the GPU (a headless device) when there is one, unless `--gpu off`
    assembly_export::gpu::enable_headless();
    // ... with VideoToolbox pictures kept on that GPU (zero-copy) when it can sample them, as the app's exports do
    #[cfg(target_os = "macos")]
    assembly_export::gpu::on_headless_device(|d| {
        let _ = assembly_platform::vt_surface::enable_for_device(d);
    });
    let a = Args::parse(std::env::args().skip(1));
    if a.flag("--data-dir") && a.opt("--data-dir").is_none_or(str::is_empty) {
        usage("--data-dir needs a folder");
    }
    if a.flag("--help") {
        print_help(&a, false);
        return;
    }
    let Some(cmd) = a.pos(0) else { usage("missing subcommand") };
    match cmd {
        "help" | "--help" | "-h" => print_help(&a, a.pos(1) == Some("full")),
        "guide" => print_guide(&a, a.pos(1)).await,
        // `assembly version` alone is the engine's version; `assembly --project p version save ...` is the verb
        "version" if a.pos(1).is_none() && a.opt("--project").is_none() && a.opt("--save-as").is_none() => {
            println!("assembly {} ({}) Assembly Pro Engine", env!("CARGO_PKG_VERSION"), BUILD)
        }
        "doctor" => {
            let r = doctor::report(&format!("assembly {} ({})", env!("CARGO_PKG_VERSION"), BUILD));
            eprintln!("{}", doctor::text(&r));
            print(&a, &r);
        }
        "share" => share::run(&a, &format!("assembly {} ({})", env!("CARGO_PKG_VERSION"), BUILD)),
        "probe" => {
            let path = a.pos(1).unwrap_or_else(|| usage("probe <media|folder>... [--image-sequence]"));
            // several files or a folder: one short line per file (`--full`: each file's JSON)
            let paths: Vec<String> = (1..).map_while(|i| a.pos(i).map(String::from)).collect();
            if !a.flag("--image-sequence") && (paths.len() > 1 || std::path::Path::new(path).is_dir()) {
                if a.flag("--full") {
                    for p in &paths {
                        match probe::probe(p, false) {
                            Ok(v) => print(&a, &v),
                            Err(e) => eprintln!("assembly: {e}"),
                        }
                    }
                } else {
                    println!("{}", probe::lines(&paths));
                }
                return;
            }
            match probe::probe(path, a.flag("--image-sequence")).map(|mut v| {
                // seconds next to the duration in ticks, so no one has to divide
                if let Some(t) = v["duration"].as_f64() {
                    v["seconds"] = json!((t / assembly_time::TICKS_PER_SECOND as f64 * 1000.0).round() / 1000.0);
                }
                // footage: the facts of its picture (face, green screen, object in front, clear bands), as `add` gives them
                let screen = v["source"].as_str().and_then(|l| l.split_once(" · ")).map(|t| t.1.to_string());
                if v["video"].is_object()
                    && !a.flag("--image-sequence")
                    && let Some(l) = probe::source_line(path, screen)
                {
                    v["source"] = json!(l);
                }
                v
            }) {
                Ok(v) => print(&a, &v),
                Err(e) => fail(e),
            }
        }
        "bench-decode" => {
            let path = a.pos(1).unwrap_or_else(|| usage("bench-decode <media>"));
            let n: i64 = a.opt("--frames").and_then(|v| v.parse().ok()).unwrap_or(120);
            let src = assembly_codecs::open_bytes(path, std::fs::read(path).unwrap_or_else(|e| fail(e)).into()).unwrap_or_else(|e| fail(e));
            let rate = src.info().frame_rate();
            let t0 = std::time::Instant::now();
            for f in 0..n {
                src.video_frame(assembly_media::FrameRequest::full(rate.tick_of(f))).unwrap_or_else(|e| fail(e));
            }
            let dt = t0.elapsed().as_secs_f64();
            println!("{n} frames in {dt:.2}s → {:.1} fps (sequential, via Mp4Source)", n as f64 / dt);
            let t1 = std::time::Instant::now();
            let f = src.video_frame(assembly_media::FrameRequest::full(rate.tick_of(n / 2))).unwrap_or_else(|e| fail(e));
            let (w, h, _) = f.to_linear_f32_decimated(2);
            println!("½-res linear conversion {w}x{h}: {:.1} ms", t1.elapsed().as_secs_f64() * 1000.0);
        }
        "plugins" | "plugin" => {
            // `assembly plugins [list] | install <file.wasm> | remove <id|name> | folder`
            let (id, params) = match a.pos(1).unwrap_or("list") {
                "list" | "ls" => ("plugins.list", json!({})),
                "install" | "add" => {
                    let f = a.pos(2).unwrap_or_else(|| usage("plugins install <file.wasm>"));
                    ("plugins.install", json!({"path": absolute(f)}))
                }
                "remove" | "rm" | "uninstall" => {
                    let w = a.pos(2).unwrap_or_else(|| usage("plugins remove <id|name>  (`assembly plugins` lists them)"));
                    ("plugins.remove", json!({"plugin": w}))
                }
                "folder" | "dir" => ("plugins.list", json!({})),
                other => usage(format!("unknown `plugins {other}`: use plugins [list] | install <file.wasm> | remove <id|name> | folder")),
            };
            let mut b = Backend::open(&a);
            match b.exec(id, params).await {
                Ok(v) if a.pos(1).is_some_and(|w| w == "folder" || w == "dir") => println!("{}", v["folder"].as_str().unwrap_or("")),
                Ok(v) => {
                    if id == "plugins.list" {
                        eprintln!("{}", plugins_text(&v));
                    }
                    print(&a, &v);
                }
                Err(e) => fail(format!("plugins: {e}")),
            }
        }
        "commands" | "describe" => {
            let mut b = Backend::open(&a);
            let list = b.exec("command.list", json!({})).await.unwrap_or_else(|e| fail(e));
            // the editor's own interface (playhead, shortcuts, media browser, marker navigation, Source monitor,
            // review UI) is never listed to agents; those commands still run
            let list: Vec<Value> = list
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|c| !assembly_engine::verbs::editor_only(c["id"].as_str().unwrap_or("")))
                .collect();
            if cmd == "describe" {
                let id = a.pos(1).unwrap_or_else(|| usage("describe <id>"));
                if let Some(v) = assembly_engine::verbs::verb(id) {
                    print(&a, &json!({"id": v.id, "label": v.label, "params": v.params(), "example": v.example}));
                    return;
                }
                // an id renamed before launch describes the command it runs now
                let id = assembly_engine::deprecated::renamed(id).unwrap_or(id);
                match list.iter().find(|c| c["id"] == id) {
                    // brief: what a caller needs to write the line (--full: menu, shortcuts, enabled now)
                    Some(c) if brief(&a) => print(&a, &json!({"id": c["id"], "label": c["label"], "params": c["params"]})),
                    Some(c) => print(&a, c),
                    None => match assembly_engine::deprecated::instead(id) {
                        Some(i) => fail(format!("`{id}` is deprecated (still runs; not for agents): use {i}")),
                        // the command it most likely means, described, so no second lookup
                        None => match assembly_engine::nearest_command(id).and_then(|n| list.iter().find(|c| c["id"] == n)) {
                            Some(c) => fail(format!(
                                "unknown command `{id}`; did you mean `{}`?\n{}",
                                c["id"].as_str().unwrap_or(""),
                                json!({"id": c["id"], "label": c["label"], "params": c["params"]})
                            )),
                            None => fail(format!("unknown command `{id}` (try `assembly commands {}`)", id.rsplit('.').next().unwrap_or(id))),
                        },
                    },
                }
                return;
            }
            // every word after `commands` (`commands remove clip`), not only the first
            let f = a.positionals.get(1..).unwrap_or_default().join(" ").to_ascii_lowercase();
            if f.is_empty() && !a.flag("--all") && !a.flag("--json") {
                // the whole catalog is ~130K chars: bare `commands` is a menu (job pages, everyday calls, the filter);
                // the "coming back to a project?" hint only here, not on every search
                if let Some(h) = project_hint(&a) {
                    eprintln!("{h}");
                }
                print!("{}", lookup::menu(&assembly_engine::job_names(), list.len()));
                return;
            }
            // the verbs first: `commands <word>` shows the verbs it means; the editor actions behind them with --all
            // (or when no verb fits, so a search never ends empty-handed)
            let verbs = if f.is_empty() { Vec::new() } else { lookup::verbs_for(&f) };
            let list: Vec<Value> = if a.flag("--all") || a.flag("--json") {
                list
            } else {
                list.into_iter().filter(|c| !assembly_engine::verbs::is_verb(c["id"].as_str().unwrap_or(""))).collect()
            };
            if !verbs.is_empty() && !a.flag("--all") && !a.flag("--json") {
                for v in &verbs {
                    println!("{} {}  e.g. `{}`", v.id, lookup::excerpt(v.params(), &f, 400), v.example);
                }
                let (more, _, tip) = lookup::rank(&f, &list);
                if !more.is_empty() {
                    println!("(+{} editor actions behind the verbs: `commands {f} --all`, run with `exec <id>`)", more.len());
                }
                if let Some(t) = tip {
                    println!("tip: {t}");
                }
                return;
            }
            // the words people use (synonyms), then ids and labels, then parameter descriptions; best first
            let (list, guide, tip) = if f.is_empty() { (list, None, None) } else { lookup::rank(&f, &list) };
            if a.flag("--json") {
                print(&a, &Value::Array(list));
            } else if brief(&a) {
                // the best 3 with their params (long ones cut: `describe <id>` has the rest), then id + label
                for (i, c) in list.iter().take(lookup::TOP).enumerate() {
                    let id = c["id"].as_str().unwrap_or("");
                    if i < 3 {
                        println!("{id} {}", lookup::short(c["params"].as_str().unwrap_or(""), 400));
                    } else {
                        println!("{id} ({})", c["label"].as_str().unwrap_or(""));
                    }
                }
                if list.len() > lookup::TOP {
                    println!("(+{} more: `commands {f} --full`)", list.len() - lookup::TOP);
                }
                if let Some(t) = tip {
                    println!("tip: {t}");
                }
                if let Some(g) = guide {
                    println!("the whole job: `assembly exec guide {g}`");
                }
                if list.is_empty() && tip.is_none() {
                    println!("no command matches `{f}`; try another word, or `exec guide`");
                }
            } else {
                for c in &list {
                    let s = |k: &str| c[k].as_str().unwrap_or("").to_string();
                    println!("{:<32} {:<34} {:<14} {}", s("id"), s("label"), s("shortcut"), s("params"));
                }
            }
        }
        "exec" => {
            let id = a.pos(1).unwrap_or_else(|| usage("exec <id> [key=value ...]"));
            // `exec guide [job]` / `exec guide.editing [topic=job]`: the guide as plain text (no JSON escaping)
            if brief(&a) && matches!(id, "guide" | "guide.editing" | "guide.motion" | "code.guide") {
                let topic = a.pos(2).map(|t| t.strip_prefix("topic=").unwrap_or(t).to_string());
                if id == "guide" || id == "guide.editing" {
                    print_guide(&a, topic.as_deref().or(if id == "guide" { Some("jobs") } else { None })).await;
                } else {
                    let mut b = Backend::open(&a);
                    let p = topic.map(|t| json!({"topic": t})).unwrap_or(json!({}));
                    match b.exec(id, p).await {
                        Ok(v) => print!("{}", v["guide"].as_str().map(str::to_string).unwrap_or_else(|| v.to_string())),
                        Err(e) => fail(format!("{id}: {e}")),
                    }
                }
                return;
            }
            // `exec transcript.search "few words" ["other words"]`: bare phrases are the query
            let phrases: Vec<&String> = a.positionals.get(2..).unwrap_or_default().iter().collect();
            let mut params = if assembly_engine::verbs::is_verb(id) {
                verb_params(&a, 2).unwrap_or_else(|e| usage(e))
            } else if id == "transcript.search" && !phrases.is_empty() && phrases.iter().all(|w| !w.contains('=') && !w.trim_start().starts_with('{')) {
                if let [one] = phrases[..] { json!({"query": one}) } else { json!({"query": phrases}) }
            } else {
                a.params_from(2).unwrap_or_else(|e| usage(e))
            };
            // In Terminal there is no playhead scene to default to: check every demo lesson.
            if id == "demo.check"
                && let Some(p) = params.as_object_mut()
            {
                p.entry("lesson").or_insert(json!("all"));
            }
            let mut b = Backend::open(&a);
            // `item=@take3.mov`: item names resolve as in `run` scripts (unresolved, a read would ignore the item)
            let params = if script::has_item_refs(&params) && script::uses(&params).is_empty() && !script::names_own_items(id) {
                let known = project_items(&mut b).await;
                script::resolve(&params, &HashMap::new(), &mut |n| script::find_item(&known, n)).unwrap_or_else(|e| usage(e))
            } else {
                params
            };
            let params = brief_params(&a, id, params);
            // A command that worked becomes the project's example of it; the project note keeps it on the next save
            // (`--save`). Without `--save` nothing is written: a look-only call never changes the user's files.
            let rev = b.revision();
            match b.exec(id, params.clone()).await {
                Ok(v) => {
                    let changed = b.revision() != rev;
                    print(&a, &if brief(&a) { brief::shape(&via(id), brief_result(&a, v)) } else { v });
                    // a 3D clip or model is never better as a page: no nudge off the user's chosen 3D route
                    if brief(&a) && places_visuals(id) && !id.starts_with("scene3d.") {
                        eprintln!("{PAGE_HINT}");
                    }
                    b.remember(id, &params);
                    b.keep_or_say(&a, id, changed).await;
                }
                // wrong params: the error carries the command's params, so no `describe` round trip is needed
                // a verb's error already carries the corrected call
                Err(e) if e.contains("invalid parameters") && !assembly_engine::verbs::is_verb(id) => match assembly_engine::find_command(id) {
                    Some(spec) => fail(format!("{id}: {e}\nparams: {}", spec.params)),
                    None => fail(format!("{id}: {e}")),
                },
                Err(e) => fail(format!("{id}: {e}")),
            }
            b.finish(&a).await;
        }
        "run" => {
            let script = a.pos(1).unwrap_or_else(|| usage("run <script.jsonl | ->"));
            let text = if script == "-" {
                std::io::read_to_string(std::io::stdin()).unwrap_or_else(|e| fail(e))
            } else {
                std::fs::read_to_string(script).unwrap_or_else(|e| fail(format!("{script}: {e}")))
            };
            run_script(&a, &text).await;
        }
        "apply" => {
            let script = a.pos(1).unwrap_or_else(|| usage("apply <script | -> --project /abs/p.assembly"));
            let text = if script == "-" {
                std::io::read_to_string(std::io::stdin()).unwrap_or_else(|e| fail(e))
            } else {
                std::fs::read_to_string(script).unwrap_or_else(|e| fail(format!("{script}: {e}")))
            };
            apply_script(&a, &text).await;
        }
        "inspect" => {
            let mut b = Backend::open(&a);
            let what = a.pos(1).unwrap_or("all");
            let brief = brief(&a);
            let mut get = async |id: &str| {
                let p = if brief && id == "sequence.inspect" { json!({"compact": true}) } else { json!({}) };
                b.exec(id, p).await.unwrap_or_else(|e| fail(e))
            };
            let v = match what {
                "project" => get("project.inspect").await,
                "sequence" => get("sequence.inspect").await,
                "all" => json!({"project": get("project.inspect").await, "sequence": get("sequence.inspect").await}),
                other => usage(format!("inspect: unknown `{other}` (project | sequence)")),
            };
            print(&a, &v);
        }
        "import" => {
            let paths: Vec<String> =
                a.positionals[1..].iter().map(|p| std::fs::canonicalize(p).map(|c| c.to_string_lossy().into_owned()).unwrap_or_else(|_| p.clone())).collect();
            if paths.is_empty() {
                usage("import <file>...");
            }
            let mut b = Backend::open(&a);
            match b.exec("file.import", json!({"paths": paths})).await {
                Ok(v) => print(&a, &v),
                Err(e) => fail(format!("import: {e}")),
            }
            b.finish(&a).await;
        }
        "export" => {
            if a.flag("--list-presets") {
                let mut b = Backend::open(&a);
                let q = a.pos(1).map(|q| json!({"query": q})).unwrap_or(json!({}));
                match b.exec("export.presets.list", q).await {
                    Ok(v) => print(&a, &v["presets"]),
                    Err(e) => fail(format!("export: {e}")),
                }
                return;
            }
            // the verb's form (`export out.mp4 from=1 to=2 audio=false`): its key=value words are the verb's, never dropped
            if export_as_verb(&a).unwrap_or_else(|e| usage(e)) {
                return exec_verb(&a, "export").await;
            }
            let out = a.pos(1).unwrap_or_else(|| usage("export <out> [--preset name | --format f]"));
            let mut p = json!({"path": out, "wait": true});
            match (a.opt("--preset"), a.opt("--format")) {
                (Some(preset), f) => {
                    p["preset"] = json!(preset);
                    if let Some(f) = f {
                        p["format"] = json!(f);
                    }
                }
                (None, f) => {
                    let format = f.or_else(|| format_for(out)).unwrap_or_else(|| usage("export: give --preset or --format (unknown extension)"));
                    p["format"] = json!(format);
                }
            }
            for (k, key) in [("--scale", "scale"), ("--quality", "quality")] {
                if let Some(v) = a.opt(k) {
                    p[key] = parse_value(v);
                }
            }
            if let Some(r) = a.opt("--range") {
                p["range"] = json!(r);
            }
            if let (Some(s0), Some(s1)) = (a.opt("--start"), a.opt("--end")) {
                p["range"] = json!("custom");
                p["startSeconds"] = parse_value(s0);
                p["endSeconds"] = parse_value(s1);
            }
            if let Some(js) = a.opt("--settings") {
                p["settings"] = serde_json::from_str(js).unwrap_or_else(|e| usage(format!("--settings: {e}")));
            }
            if a.flag("--no-audio") {
                p["audio"] = json!(false);
            }
            match a.opt("--gpu") {
                None => {}
                Some(g @ ("auto" | "off")) => {
                    if !p["settings"].is_object() {
                        p["settings"] = json!({});
                    }
                    p["settings"]["gpu"] = json!(g);
                }
                Some(g) => usage(format!("--gpu {g}: auto or off")),
            }
            // Motion graphics composite on the GPU: start that device while the project opens, so
            // the export's first graphic frame does not wait for it (~35 ms; it otherwise
            // starts with the first graphic source).
            if a.opt("--gpu") != Some("off") {
                assembly_engine::podcast_graphics::warm_up_gpu();
            }
            let mut b = Backend::open(&a);
            let t0 = std::time::Instant::now();
            let mut ran = None;
            let r = if a.flag("--queue") {
                let mut q = p.clone();
                q["start"] = json!(true);
                b.exec("export.queue.add", q).await.and_then(|v| {
                    let failed: Vec<&Value> = v["items"].as_array().map(|i| i.iter().filter(|x| x["status"] != "done").collect()).unwrap_or_default();
                    if failed.is_empty() { Ok(v) } else { Err(format!("queue: {}", Value::Array(failed.into_iter().cloned().collect()))) }
                })
            } else {
                let checked = b.checks_while_exporting();
                let r = b.exec("file.exportMedia", p.clone()).await;
                ran = b.checks_ran(checked);
                r
            };
            match r {
                Ok(mut v) => {
                    if let Some(o) = v.as_object_mut() {
                        let (warn, look) = ran.unwrap_or_else(|| b.checks());
                        if let Some(w) = warn {
                            o.insert("warn".into(), json!(w));
                        }
                        if let Some(g) = look {
                            o.insert("look".into(), json!(g));
                        }
                    }
                    print(&a, &v);
                    eprintln!("exported {out} in {:.1}s", t0.elapsed().as_secs_f64());
                    b.remember("file.exportMedia", &p);
                }
                Err(e) => fail(format!("export: {e}")),
            }
        }
        "replay" => {
            let page = a.pos(1).unwrap_or_else(|| usage("replay <page.html | url | module.js | folder> --seconds D"));
            let page = if page.contains("://") {
                page.to_string()
            } else {
                std::fs::canonicalize(page).unwrap_or_else(|e| fail(format!("{page}: {e}"))).to_string_lossy().into_owned()
            };
            let project = a
                .opt("--save-as")
                .or(a.opt("--project"))
                .unwrap_or_else(|| usage("replay needs --project or --save-as (captures are kept next to the project)"));
            let Backend::Local(mut s) = Backend::open(&a) else { usage("replay is headless (no --bridge)") };
            let fail_s = |e: assembly_engine::EngineError| -> ! { fail(format!("replay: {e}")) };
            if let Some(p) = a.opt("--save-as") {
                // the project's folder is where the engine accepts the capture's still images from
                s.execute("file.saveAs", json!({"path": p})).unwrap_or_else(|e| fail_s(e));
            }
            let project = std::path::absolute(project).unwrap_or_else(|e| fail(e));
            let stem = std::path::Path::new(&page).file_stem().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let parent = std::path::Path::new(&page).parent().and_then(|d| d.file_name()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let name = a.opt("--name").map(str::to_string).unwrap_or(if stem == "index" && !parent.is_empty() { parent } else { stem });
            let dir = capture::new_capture_dir(&project, &name);
            let t0 = std::time::Instant::now();
            let seq = s.active_sequence().map(|q| (q.settings.width, q.settings.height));
            capture::capture(&a, &page, &dir, &name, seq).unwrap_or_else(|e| fail(format!("replay: {e}")));
            let captured = t0.elapsed().as_secs_f64();
            if s.state.active_sequence.is_none() {
                let (w, h, fps) = capture::captured_format(&dir).unwrap_or((1920, 1080, 30.0));
                s.execute("file.newSequence", json!({"name": name, "width": w, "height": h, "fps": fps})).unwrap_or_else(|e| fail_s(e));
            }
            let mut p = json!({"capture": dir.to_string_lossy(), "name": name});
            if let Some(at) = a.opt("--at") {
                let at: f64 = at.parse().unwrap_or_else(|_| usage("--at: seconds"));
                p["time"] = json!(assembly_time::Tick::from_seconds_f64(at.max(0.0)).0);
            }
            if let Some(n) = a.opt("--windows") {
                p["windows"] = json!(n.parse::<i64>().unwrap_or_else(|_| usage("--windows: a whole number")));
            }
            if a.flag("--new") {
                p["new"] = json!(true);
            }
            let mut r = s.execute("podcast.graphic.replay", p).unwrap_or_else(|e| fail_s(e));
            r["captureSeconds"] = json!((captured * 100.0).round() / 100.0);
            print(&a, &r);
            let mut b = Backend::Local(s);
            b.finish(&a).await;
        }
        "render" => {
            if a.opt("--bridge").is_some() {
                usage("render is headless; with --bridge use the MCP `render_frame` tool or `exec` ui commands");
            }
            let Backend::Local(mut s) = Backend::open(&a) else { usage("render is headless") };
            let secs: f64 = a.opt("--seconds").and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let mut scale: f32 = a.opt("--scale").and_then(|v| v.parse().ok()).unwrap_or(1.0);
            // `--max N`: the long side at most N px (a cheap peek; an image costs the AI ~w*h/750 tokens).
            if let Some(max) = a.opt("--max").and_then(|v| v.parse::<f32>().ok()).filter(|m| *m >= 16.0)
                && let Some(q) = s.active_sequence()
            {
                let long = q.settings.width.max(q.settings.height).max(1) as f32;
                scale = scale.min(max / long);
            }
            let out = a.opt("--out").unwrap_or("frame.png");
            s.set_playhead(assembly_time::Tick::from_seconds_f64(secs));
            let t0 = std::time::Instant::now();
            let Some(img) = s.render_program(scale) else { fail("no sequence") };
            let dt = t0.elapsed();
            let png = assembly_automation::png_rgba(img.w as u32, img.h as u32, img.over_black_rgba8(), 0).unwrap_or_else(|e| fail(e));
            std::fs::write(out, png).unwrap_or_else(|e| fail(format!("{out}: {e}")));
            eprintln!("rendered {}x{} in {:.1} ms → {out}", img.w, img.h, dt.as_secs_f64() * 1000.0);
            if let Some(w) = s.state.active_sequence.and_then(|q| assembly_engine::relink::offline_warning(&s, q)) {
                eprintln!("warning: {w}");
            }
        }
        "mcp" => {
            let server = match a.opt("--bridge") {
                Some(addr) => assembly_automation::AssemblyMcp::bridge(addr).unwrap_or_else(|e| fail(e)),
                None => match Backend::open(&a) {
                    Backend::Local(s) => assembly_automation::AssemblyMcp::headless(*s),
                    Backend::Bridge(_) => usage("mcp: use --bridge ADDR to drive a running app"),
                },
            };
            let server = if a.flag("--assistant-only") { server.assistant_only() } else { server };
            if let Err(e) = server.serve_stdio().await {
                fail(format!("mcp: {e}"));
            }
            // stdin closed: leave now, not when a tool call still running finishes (the runtime would wait for it;
            // a save in flight leaves the saved file as it was: saves write a temp file and rename it)
            exit(0)
        }
        // a verb straight from the shell: `assembly --project p.assembly --save cut remove="quote:the words"`
        v if assembly_engine::verbs::is_verb(v) => exec_verb(&a, v).await,
        other => usage(format!("unknown subcommand `{other}`")),
    }
}

/// `exec` of an editor action that places or styles a picture by hand: one layer per call, so a look built this way
/// takes many steps. Said once per call on stderr (stdout stays one JSON line for scripts).
const PAGE_HINT: &str =
    "tip: pictures, titles and layout take fewer steps as a page: write the HTML, then `page /abs/p.html at=S for=S` (slots= places footage)";

fn places_visuals(id: &str) -> bool {
    let journal = assembly_engine::find_command(id).is_some_and(|c| c.journal);
    let area = ["timeline.place", "graphics.", "effects.", "masks.", "color.", "stack.", "compose3d.", "scene3d.", "podcast.graphic."];
    let clip = ["transform", "position", "scale", "crop", "motion", "keyframe", "opacity", "rotat"];
    journal && (area.iter().any(|p| id.starts_with(p)) || (id.starts_with("clip.") && clip.iter().any(|w| id.to_lowercase().contains(w))))
}

/// The id a reply is shaped as: a verb answers as the action it ran (`cut remove=` = `sequence.rippleDelete`).
fn via(id: &str) -> String {
    if assembly_engine::verbs::is_verb(id) { assembly_engine::verbs::take_main_action().unwrap_or_else(|| id.to_string()) } else { id.to_string() }
}

/// A line that makes or rebuilds a cut or a page layout: its reply ends with how the edit reads (V5 readout).
fn builds(id: &str) -> bool {
    const IDS: &[&str] = &[
        "cut",
        "page",
        "sequence.fromTranscript",
        "sequence.cutList",
        "shorts.make",
        "footage.roughCut",
        "episode.make",
        "page.place",
        "podcast.graphic.replay",
    ];
    IDS.contains(&id)
}

/// A move never shows an edge (`edges.guard`): after a build, full-frame footage a move pulled off an edge is held
/// full-frame on the sequences the build touched (the open one by default); the one line it says, if any.
async fn edges_guard(b: &mut Backend, changed: &[(String, Vec<String>)]) -> Option<String> {
    let seqs: Vec<u64> = changed.iter().flat_map(|(_, ids)| ids.iter()).filter_map(|k| k.strip_prefix("sequence ")?.parse().ok()).collect();
    let r = b.exec("edges.guard", json!({ "sequences": seqs })).await.ok()?;
    r.get("edges").and_then(Value::as_str).map(str::to_string)
}

/// A line whose reply also carries the automatic checks (`warn:` / `look:`): a build, or a change to the grade / effects.
fn checks_look(id: &str) -> bool {
    builds(id) || id.starts_with("color.") || id.starts_with("effects.")
}

impl Backend {
    /// How the open edit reads (`readout`): headless only; empty on side B (the default; side C: `ASSEMBLY_GUIDANCE=engine`).
    fn reads(&mut self) -> Vec<String> {
        match self {
            Backend::Local(s) => assembly_engine::readout::reads(s),
            Backend::Bridge(_) => Vec::new(),
        }
    }

    /// Picture problems of the open edit (`warn: ...`) and the look fact (grain), both sides: headless only; None when
    /// fine.
    fn checks(&mut self) -> (Option<String>, Option<String>) {
        match self {
            Backend::Local(s) => assembly_engine::warn::checks(s),
            Backend::Bridge(_) => (None, None),
        }
    }

    /// Let the next waited export run [`Self::checks`] while it encodes (the engine does when that can't change
    /// them); [`Self::checks_ran`] gives what they said.
    fn checks_while_exporting(&mut self) -> Checked {
        let out: Checked = Arc::default();
        if let Backend::Local(s) = self {
            let o = out.clone();
            s.while_exporting = Some(Box::new(move |s| *o.lock().unwrap_or_else(PoisonError::into_inner) = Some(assembly_engine::warn::checks(s))));
        }
        out
    }

    /// The checks the export ran as it encoded, or None (then they run now, after it).
    fn checks_ran(&mut self, checked: Checked) -> Option<(Option<String>, Option<String>)> {
        if let Backend::Local(s) = self {
            s.while_exporting = None;
        }
        checked.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// A verb's params from the words after it: `key=value` pairs (JSON when they parse), one JSON object, or bare words
/// for its main key (`find "few words"`, `add /abs/a.mp4 /abs/b.mov`, `look storyboard`).
fn verb_params(a: &Args, from: usize) -> Result<Value, String> {
    let rest = a.positionals.get(from..).unwrap_or_default();
    if let [one] = rest
        && one.trim_start().starts_with('{')
    {
        return serde_json::from_str(one).map_err(|e| format!("params JSON: {e}"));
    }
    let id = a.pos(from - 1).unwrap_or("");
    let mut m = serde_json::Map::new();
    let mut bare = Vec::new();
    for w in rest {
        match w.split_once('=').filter(|(k, _)| script::is_key(k)) {
            Some((k, v)) => {
                m.insert(k.to_string(), parse_value(v));
            }
            None => bare.push(match parse_value(w) {
                v @ (Value::Number(_) | Value::Array(_) | Value::Object(_) | Value::Bool(_)) => v,
                _ => Value::String(w.clone()),
            }),
        }
    }
    script::put_bare(id, &mut m, bare)?;
    Ok(Value::Object(m))
}

/// `export out.mp4 from=1 to=2 audio=false`: words after the file are the `export` verb's (its key=value form), run as
/// the verb; mixed with the subcommand's own options (`--start`, `--end`, `--no-audio`...) they are refused, so a range
/// or a setting is never dropped.
fn export_as_verb(a: &Args) -> Result<bool, &'static str> {
    if a.positionals.len() <= 2 {
        return Ok(false);
    }
    let own = ["--preset", "--format", "--scale", "--quality", "--range", "--start", "--end", "--settings", "--no-audio", "--gpu", "--queue"];
    if own.iter().any(|k| a.flag(k)) {
        return Err("export: key=value words (from= to= audio= captions= size=) or the --start/--end/--no-audio options, not both");
    }
    Ok(true)
}

/// `assembly <verb> ...`: the verb as one call (`exec <verb>`), saved with `--save` / `--save-as`.
async fn exec_verb(a: &Args, id: &str) {
    let params = verb_params(a, 1).unwrap_or_else(|e| usage(e));
    let mut b = Backend::open(a);
    let rev = b.revision();
    let checked = (id == "export").then(|| b.checks_while_exporting());
    let r = b.exec(id, params.clone()).await;
    let ran = checked.and_then(|c| b.checks_ran(c));
    match r {
        Ok(v) => {
            let changed = b.revision() != rev;
            let mut v = if brief(a) { brief::shape(&via(id), brief_result(a, v)) } else { v };
            let edges = if builds(id) { edges_guard(&mut b, &[]).await } else { None };
            if let (Some(e), Some(o)) = (edges, v.as_object_mut()) {
                o.insert("edges".into(), json!(e));
            }
            if builds(id)
                && let Some(o) = v.as_object_mut()
            {
                let reads = b.reads();
                if !reads.is_empty() {
                    o.insert("reads".into(), json!(reads));
                }
            }
            if (checks_look(id) || id == "export")
                && let Some(o) = v.as_object_mut()
            {
                let (warn, look) = ran.unwrap_or_else(|| b.checks());
                if let Some(w) = warn {
                    o.insert("warn".into(), json!(w));
                }
                if let Some(g) = look {
                    o.insert("look".into(), json!(g));
                }
            }
            print(a, &v);
            b.remember(id, &params);
            b.keep_or_say(a, id, changed).await;
        }
        Err(e) => fail(format!("{id}: {e}")),
    }
    b.finish(a).await;
}

/// Items `(id, name)` of the open project, for `@name` look-ups.
async fn project_items(b: &mut Backend) -> Vec<(u64, String)> {
    b.exec("project.inspect", json!({})).await.map(|v| script::items_of_project(&v)).unwrap_or_default()
}

/// The ids a change answers with (`sequence 12`, `item 41`, `clip 7`), for the automatic note.
fn key_ids(r: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["sequence", "item", "clip"] {
        if let Some(n) = r.get(k).and_then(Value::as_u64) {
            out.push(format!("{k} {n}"));
        }
    }
    if let Some(a) = r.get("items").and_then(Value::as_array) {
        let ids: Vec<String> = a.iter().filter_map(Value::as_u64).take(6).map(|n| n.to_string()).collect();
        if !ids.is_empty() {
            out.push(format!("items {}", ids.join(",")));
        }
    }
    out
}

/// One machine line for the project's notes after a saved `run` that changed it and wrote no notes
/// itself: `[auto] fix2.jsonl: graphics.make.title x2 (item 41, item 42); sequence.cutList`.
fn auto_note(a: &Args, changed: &[(String, Vec<String>)]) -> Option<String> {
    if changed.is_empty() {
        return None;
    }
    let mut order: Vec<(&str, usize, Vec<String>)> = Vec::new();
    for (id, ids) in changed {
        match order.iter_mut().find(|o| o.0 == id) {
            Some(o) => {
                o.1 += 1;
                o.2.extend(ids.iter().cloned());
            }
            None => order.push((id, 1, ids.clone())),
        }
    }
    let parts: Vec<String> = order
        .iter()
        .map(|(id, n, ids)| {
            let x = if *n > 1 { format!(" x{n}") } else { String::new() };
            let ids = if ids.is_empty() { String::new() } else { format!(" ({})", ids.iter().take(6).cloned().collect::<Vec<_>>().join(", ")) };
            format!("{id}{x}{ids}")
        })
        .collect();
    let script = a.pos(1).map(|p| std::path::Path::new(p).file_name().map_or(p.to_string(), |n| n.to_string_lossy().into_owned())).unwrap_or_default();
    let mut line = format!("[auto] run {script}: {}", parts.join("; "));
    if line.chars().count() > 300 {
        line = line.chars().take(297).collect::<String>() + "...";
    }
    Some(line)
}

/// `run`: check every line first (nothing runs when one is wrong), then run them in order,
/// resolving `$name` / `@item` references; print one short line per command (queries and
/// failures in full) and a closing `{"done"}` line. With `--save`/`--save-as` the project is saved
/// only when every line succeeded, or with `--continue`.
async fn run_script(a: &Args, text: &str) {
    let go_on = a.flag("--continue") || a.flag("--keep-going");
    let wants_save = a.opt("--save-as").is_some() || a.flag("--save");
    let (lines, mut problems) = script::parse(text);
    let mut b = Backend::open(a);
    let known = project_items(&mut b).await;
    problems.extend(script::check(&lines, &known));
    problems.sort_by_key(|p| p.line);
    let errors = problems.iter().filter(|p| p.error).count();
    if a.flag("--check") {
        for p in &problems {
            println!("{}", p.to_json());
        }
        let warnings = problems.len() - errors;
        println!("{}", json!({"check": if errors == 0 { "ok" } else { "failed" }, "commands": lines.len(), "errors": errors, "warnings": warnings}));
        exit(if errors == 0 { 0 } else { 2 });
    }
    if errors > 0 {
        for p in problems.iter().filter(|p| p.error) {
            println!("{}", p.to_json());
        }
        println!(
            "{}",
            json!({"done": false, "ran": 0, "errors": errors, "note": "nothing ran: every problem is listed above; fix them and run again (the project is unchanged)"})
        );
        exit(2);
    }
    let mut vars: HashMap<String, Value> = HashMap::new();
    // names whose line failed: later lines that use them are skipped, not run with a hole
    let mut broken: HashMap<String, usize> = HashMap::new();
    let mut failures: Vec<usize> = Vec::new();
    let mut ran = 0;
    // changes that ran (command, key ids of its result) for the automatic note
    let mut changed: Vec<(String, Vec<String>)> = Vec::new();
    // brief: a command's params (`expected`) are shown on its first failure only
    let mut explained: Vec<String> = Vec::new();
    // the readout: once, on the closing line (a check's own when nothing was built after it)
    let mut reads: Option<Vec<String>> = None;
    let mut built = false;
    // the warn line + look fact: once, on the closing line (a check's own when nothing visual changed after it)
    let mut warn: Option<String> = None;
    let mut look: Option<String> = None;
    let mut visual = false;
    // brief: join report lines this run already printed (each `cut remove` line repeats the whole report)
    let mut said: Vec<String> = Vec::new();
    // brief, with a `cut join=` line in the script: the lines are printed at the end, so a ROUGH join that a later
    // line of the same run settles shows only its final state
    let settle = brief(a) && lines.iter().any(|l| (l.id == "cut" && l.params.get("join").is_some()) || l.id == "cut.join");
    let mut held: Vec<Value> = Vec::new();
    let emit = |m: Value, held: &mut Vec<Value>| if settle { held.push(m) } else { println!("{m}") };
    for l in &lines {
        let mut report = |what: String, params: Option<&Value>, held: &mut Vec<Value>| {
            let mut m = json!({"line": l.n, "id": l.id, "ok": false, "error": what});
            // brief: the line number points at the call; its params are not echoed back
            if let Some(p) = params.filter(|_| !brief(a)) {
                m["params"] = p.clone();
            }
            if let Some(spec) = assembly_engine::find_command(&l.id)
                && (!brief(a) || !explained.contains(&l.id))
            {
                m["expected"] = json!(spec.params);
                explained.push(l.id.clone());
            }
            emit(m, held);
        };
        let resolved = match script::uses(&l.params).iter().find_map(|n| broken.get(n).map(|at| (n, *at))) {
            Some((n, at)) => Err(format!("skipped: `${n}` comes from line {at}, which failed")),
            None => {
                let known = if script::has_item_refs(&l.params) { project_items(&mut b).await } else { Vec::new() };
                script::resolve_line(&l.id, &l.params, &vars, &known)
            }
        };
        let outcome = match resolved {
            Err(e) => Err((e, None)),
            Ok(params) => {
                ran += 1;
                let params = brief_params(a, &l.id, params);
                let r = b.exec(&l.id, params.clone()).await;
                if r.is_ok() {
                    b.remember(&l.id, &params);
                }
                r.map_err(|e| (e, Some(params)))
            }
        };
        match outcome {
            Ok(r) => {
                let query = assembly_engine::find_command(&l.id).is_some_and(|s| !s.journal);
                let shown = via(&l.id);
                let mut r = r;
                if let Some(x) = r.as_object_mut().and_then(|o| o.remove("reads")) {
                    reads = serde_json::from_value(x).ok();
                    built = false;
                } else if builds(&l.id) {
                    built = true;
                }
                if l.id == "check" {
                    warn = r.as_object_mut().and_then(|o| o.remove("warn")).and_then(|x| x.as_str().map(str::to_string));
                    look = r.as_object_mut().and_then(|o| o.remove("look")).and_then(|x| x.as_str().map(str::to_string));
                    visual = false;
                } else if checks_look(&l.id) || places_visuals(&l.id) {
                    visual = true;
                }
                if !query && !l.id.starts_with("playhead.") && !l.id.contains("select") {
                    changed.push((l.id.clone(), key_ids(&r)));
                }
                let mut m = json!({"line": l.n, "id": l.id, "ok": true});
                if let Some(name) = &l.name {
                    m["as"] = json!(name);
                }
                m["result"] = if a.flag("--full") {
                    r.clone()
                } else if query {
                    brief::shape(&shown, brief_result(a, r.clone()))
                } else {
                    let keep: Vec<&str> = brief::keep(&shown).iter().chain(brief::keep(&l.id)).copied().collect();
                    script::summarize_keeping(&brief::shape(&shown, r.clone()), &keep)
                };
                if brief(a) && !settle {
                    said_once(&mut m["result"], &mut said);
                }
                if m["result"] == json!({"ok": true}) || m["result"] == json!({}) {
                    m.as_object_mut().map(|o| o.remove("result"));
                }
                emit(m, &mut held);
                if let Some(name) = &l.name {
                    vars.insert(name.clone(), r);
                }
            }
            Err((e, params)) => {
                report(e, params.as_ref(), &mut held);
                failures.push(l.n);
                if let Some(name) = &l.name {
                    broken.insert(name.clone(), l.n);
                }
                if !go_on {
                    break;
                }
            }
        }
    }
    if settle {
        drop_settled(&mut held);
        for mut m in held {
            if let Some(r) = m.get_mut("result") {
                said_once(r, &mut said);
            }
            println!("{m}");
        }
    }
    let edges = if failures.is_empty() && !changed.is_empty() { edges_guard(&mut b, &changed).await } else { None };
    let save = wants_save && (failures.is_empty() || go_on);
    if built && failures.is_empty() {
        reads = Some(b.reads());
    }
    if visual && failures.is_empty() {
        (warn, look) = b.checks();
    }
    if failures.is_empty()
        && let Backend::Local(s) = &mut b
        && let Some(script) = a.pos(1).filter(|p| *p != "-")
    {
        let target = match (a.opt("--save-as"), a.opt("--project")) {
            (Some(p), _) => format!("--save-as {} ", absolute(p)),
            (None, Some(p)) => format!("--project {} {}", absolute(p), if a.flag("--save") { "--save " } else { "" }),
            (None, None) => String::new(),
        };
        assembly_engine::project_note::remember_run(s, &format!("{target}run {}", absolute(script)));
    }
    if save
        && matches!(b, Backend::Local(_))
        && !lines.iter().any(|l| l.id == "project.notes.set" || l.id == "notes")
        && let Some(note) = auto_note(a, &changed)
    {
        let _ = b.exec("project.notes.set", json!({"text": note, "append": true})).await;
    }
    if save {
        b.finish(a).await;
    }
    let mut done = json!({"done": failures.is_empty(), "ran": ran, "of": lines.len(), "failed": failures});
    if let Some(e) = edges {
        done["edges"] = json!(e);
    }
    if let Some(r) = reads.filter(|r| !r.is_empty() && failures.is_empty()) {
        done["reads"] = json!(r);
    }
    if let Some(w) = warn.filter(|_| failures.is_empty()) {
        done["warn"] = json!(w);
    }
    if let Some(g) = look.filter(|_| failures.is_empty()) {
        done["look"] = json!(g);
    }
    // An old project file is never rewritten: say which file holds the project now.
    if let (Backend::Local(s), Some(p)) = (&b, a.opt("--project"))
        && let Some(now) = s.path.as_deref().filter(|now| *now != absolute(p))
    {
        done["projectPath"] = json!(now);
    }
    if wants_save {
        done["saved"] = json!(save);
        if !save {
            done["note"] = json!(if matches!(b, Backend::Bridge(_)) {
                "not saved; the running app keeps the edits made before the failure (undo them there)"
            } else {
                "not saved: the project file is unchanged (--continue keeps going past failures and saves)"
            });
        }
    } else if a.opt("--project").is_some() && !changed.is_empty() && matches!(b, Backend::Local(_)) {
        done["saved"] = json!(false);
        done["note"] = json!(UNSAVED);
    }
    println!("{done}");
    if !failures.is_empty() {
        exit(1);
    }
}

/// The two sides of a join line (`join 3 @17.83 "...all You my" | "killed two great"  ...`): the quoted words.
fn join_sides(l: &str) -> Option<(String, String)> {
    let rest = l.split_once(" @")?.1.split_once(' ')?.1;
    let (left, right) = rest.split_once(" | ")?;
    let right = right.split("  ").next()?;
    Some((left.to_string(), right.to_string()))
}

/// Held `run` lines: a ROUGH join line that a later `cut join=` line of the same run settled (same words on a side)
/// is dropped from the earlier lines' join reports (their rough count follows), so only the final state shows.
fn drop_settled(held: &mut [Value]) {
    for k in (0..held.len()).rev() {
        let Some(sides) = held[k].pointer("/result/line").and_then(Value::as_str).filter(|l| l.starts_with("join ")).and_then(join_sides) else { continue };
        for m in held[..k].iter_mut() {
            let Some(j) = m.pointer_mut("/result/joins") else { continue };
            let Some(Value::Array(ls)) = j.get_mut("lines") else { continue };
            let before = ls.len();
            ls.retain(|x| {
                let l = x.as_str().unwrap_or("");
                !(l.contains("ROUGH") && join_sides(l).is_some_and(|(a, b)| a == sides.0 || b == sides.1))
            });
            let gone = before - ls.len();
            if gone > 0
                && let Some(r) = j.get("rough").and_then(Value::as_u64)
            {
                j["rough"] = json!(r.saturating_sub(gone as u64));
            }
        }
    }
}

/// A `run` line's join report lines (`joins.lines`) already printed by an earlier line of the same run become
/// `join N @t as above`; a `cut join=` line's own `line` counts as printed.
fn said_once(r: &mut Value, said: &mut Vec<String>) {
    if let Some(Value::Array(ls)) = r.get_mut("joins").and_then(|j| j.get_mut("lines")) {
        for x in ls.iter_mut() {
            let Some(l) = x.as_str().map(str::to_string) else { continue };
            if said.contains(&l) {
                *x = json!(format!("{} as above", l.split(' ').take(3).collect::<Vec<_>>().join(" ")));
            } else {
                said.push(l);
            }
        }
    }
    // the "no quiet to add" fact is said once per run
    if let Some(Value::Object(j)) = r.get_mut("joins")
        && let Some(n) = j.get("noRoom").and_then(Value::as_str).map(str::to_string)
    {
        if said.contains(&n) {
            j.remove("noRoom");
        } else {
            said.push(n);
        }
    }
    if let Some(l) = r.get("line").and_then(Value::as_str).filter(|l| l.starts_with("join ")) {
        said.push(l.to_string());
    }
}

/// `apply`: one change in one call. The script runs like `run` (every line checked first, `$name` /
/// `@item` references); the project is saved only when every line worked, then the engine reports
/// what the change did (`edit_apply::report`): cut list + deliverable facts in `--out` (default
/// ./out), the remembered stills whose picture changed, and a short text diff with only the problems
/// the change itself made.
async fn apply_script(a: &Args, text: &str) {
    if a.opt("--bridge").is_some() {
        return apply_bridge(a, text).await;
    }
    let project =
        absolute(a.opt("--project").unwrap_or_else(|| usage("apply needs --project /abs/p.assembly (saved when every line works; made when missing)")));
    let exists = std::path::Path::new(&project).exists();
    let asked = project.clone();
    let (lines, mut problems) = script::parse(text);
    let mut b = Backend::open(a);
    let before = match &b {
        Backend::Local(s) => assembly_engine::edit_apply::before(s),
        Backend::Bridge(_) => usage("apply is headless"),
    };
    let known = project_items(&mut b).await;
    problems.extend(script::check(&lines, &known));
    problems.sort_by_key(|p| p.line);
    if problems.iter().any(|p| p.error) {
        for p in problems.iter().filter(|p| p.error) {
            println!("{}", p.to_json());
        }
        println!("apply: nothing ran and nothing was saved; fix the lines above (each says how) and run the same apply again");
        exit(2);
    }
    let mut vars: HashMap<String, Value> = HashMap::new();
    let mut changed: Vec<(String, Vec<String>)> = Vec::new();
    let mut shown = Vec::new();
    // lines a command asks to be shown to the user as they are (`relay`, e.g. tighten's options)
    let mut relay: Vec<String> = Vec::new();
    let mut answers: Vec<String> = Vec::new();
    let mut reads: Option<Vec<String>> = None;
    let mut built = false;
    let mut warn: Option<String> = None;
    let mut look: Option<String> = None;
    let mut visual = false;
    for l in &lines {
        let known = if script::has_item_refs(&l.params) { project_items(&mut b).await } else { Vec::new() };
        let params = script::resolve_line(&l.id, &l.params, &vars, &known);
        let r = match params {
            Ok(params) => {
                let params = brief_params(a, &l.id, params);
                b.exec(&l.id, params.clone()).await.map_err(|e| (e, Some(params)))
            }
            Err(e) => Err((e, None)),
        };
        match r {
            Ok(r) => {
                let query = assembly_engine::find_command(&l.id).is_some_and(|s| !s.journal);
                if !query && !l.id.starts_with("playhead.") && !l.id.contains("select") {
                    changed.push((l.id.clone(), key_ids(&r)));
                }
                let mut r = r;
                if let Some(x) = r.as_object_mut().and_then(|o| o.remove("reads")) {
                    reads = serde_json::from_value(x).ok();
                    built = false;
                } else if builds(&l.id) {
                    built = true;
                }
                if l.id == "check" {
                    warn = r.as_object_mut().and_then(|o| o.remove("warn")).and_then(|x| x.as_str().map(str::to_string));
                    look = r.as_object_mut().and_then(|o| o.remove("look")).and_then(|x| x.as_str().map(str::to_string));
                    visual = false;
                } else if checks_look(&l.id) || places_visuals(&l.id) {
                    visual = true;
                }
                // a read asked for inside a note (`why join=3`) is the answer itself: printed whole, after the list
                let read = query && !r.is_null();
                if read {
                    let whole = if brief(a) { brief::shape(&via(&l.id), r.clone()) } else { r.clone() }.to_string();
                    let whole =
                        if brief(a) && whole.chars().count() > 3000 { whole.chars().take(3000).collect::<String>() + "… (--full: all of it)" } else { whole };
                    answers.push(format!("  {} {whole}", l.id));
                }
                let mut sum = script::summarize(&brief::shape(&via(&l.id), r.clone()));
                // relay lines are printed whole after the list; a check's verdict leads (the line is cut at 160)
                let mut verdict = String::new();
                if let Some(o) = sum.as_object_mut() {
                    o.remove("relay");
                    if let Some(Value::String(v)) = o.remove("verdict") {
                        verdict = format!("{v}; ");
                    }
                }
                // a `report` the cut line would lose (one line per short placed...): its lines printed whole after the list
                if format!("{verdict}{sum}").chars().count() > 160
                    && let Some(Value::Array(rep)) = sum.as_object_mut().and_then(|o| o.remove("report"))
                {
                    relay.extend(rep.iter().filter_map(Value::as_str).map(|x| format!("  {} {x}", l.id)));
                }
                let mut sum = format!("{verdict}{sum}");
                if sum.chars().count() > 160 {
                    sum = sum.chars().take(157).collect::<String>() + "...";
                }
                if !read {
                    shown.push(format!("  {} {}{sum}", l.id, l.name.as_ref().map_or(String::new(), |n| format!("as {n}: "))));
                }
                relay.extend(r.get("relay").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(|x| format!("  {x}")));
                if let Some(name) = &l.name {
                    vars.insert(name.clone(), r);
                }
            }
            Err((e, params)) => {
                println!("apply: line {} `{}` failed: {e}", l.n, l.id);
                if let Some(p) = params {
                    println!("  the call: {} {p}", l.id);
                }
                if let Some(fix) = problems.iter().find(|p| p.line == l.n).and_then(|p| p.fix.as_ref()) {
                    println!("  corrected: {fix}");
                }
                if let Some(spec) = assembly_engine::find_command(&l.id) {
                    println!("  params it takes: {}", spec.params);
                }
                println!("nothing was saved (the project file is unchanged); fix line {} and run the same apply again", l.n);
                exit(1);
            }
        }
    }
    let edges = if changed.is_empty() { None } else { edges_guard(&mut b, &changed).await };
    if !lines.iter().any(|l| l.id == "project.notes.set" || l.id == "notes")
        && let Some(note) = auto_note(a, &changed)
    {
        let _ = b.exec("project.notes.set", json!({"text": note, "append": true})).await;
    }
    let save = if exists { b.exec("file.save", json!({"path": project})).await } else { b.exec("file.saveAs", json!({"path": project})).await };
    let project = match save {
        Ok(v) => {
            note_new_path(&v);
            v["path"].as_str().map_or(project, str::to_string)
        }
        Err(e) => fail(format!("saving {project}: {e}")),
    };
    let Backend::Local(s) = &mut b else { usage("apply is headless") };
    write_project_md(s);
    // the project path is the caller's own --project: said again only when the project moved
    if project == asked {
        println!("applied {} line(s), saved", lines.len());
    } else {
        println!("applied {} line(s), saved {project}", lines.len());
    }
    let more = shown.len().saturating_sub(6);
    for l in shown.into_iter().take(6) {
        println!("{l}");
    }
    if more > 0 {
        println!("  ... {more} more");
    }
    assembly_engine::last_layouts(&mut relay);
    relay.iter().for_each(|l| println!("{l}"));
    answers.iter().for_each(|l| println!("{l}"));
    if let Some(e) = &edges {
        println!("{e}");
    }
    let sequence = a.opt("--sequence").map(|v| v.parse::<u64>().unwrap_or_else(|_| usage("--sequence: a sequence id"))).map(assembly_project::ItemId);
    let opts = assembly_engine::edit_apply::Opts { out: Some(std::path::PathBuf::from(absolute(a.opt("--out").unwrap_or("out")))), sequence };
    match assembly_engine::edit_apply::report(s, &before, &opts) {
        Ok(lines) => lines.iter().for_each(|l| println!("{l}")),
        Err(e) => println!("report: {e} (the change is saved)"),
    }
    if built {
        reads = Some(assembly_engine::readout::reads(s));
    }
    if let Some(r) = reads.filter(|r| !r.is_empty()) {
        println!("reads:");
        r.iter().for_each(|l| println!("  {l}"));
    }
    if visual {
        (warn, look) = assembly_engine::warn::checks(s);
    }
    if let Some(w) = warn {
        println!("{w}");
    }
    if let Some(g) = look {
        println!("look: {g}");
    }
}

/// `apply` against the running app (`--bridge`): the same script, sent as one engine `edit.apply`
/// call (the app checks every line, changes nothing unless all work, saves, writes the project note
/// and answers with the same report). `@item` names resolve here; `$name` results cannot (one call).
async fn apply_bridge(a: &Args, text: &str) {
    let (lines, mut problems) = script::parse(text);
    let mut b = Backend::open(a);
    let known = project_items(&mut b).await;
    problems.extend(script::check(&lines, &known));
    problems.sort_by_key(|p| p.line);
    if problems.iter().any(|p| p.error) {
        for p in problems.iter().filter(|p| p.error) {
            println!("{}", p.to_json());
        }
        println!("apply: nothing ran and nothing was saved; fix the lines above (each says how) and run the same apply again");
        exit(2);
    }
    let mut sent = Vec::new();
    for l in &lines {
        if let Some(n) = script::uses(&l.params).first() {
            usage(format!("line {}: `${n}` needs the result of an earlier line; against the app the change is one call: give the ids instead", l.n));
        }
        let params = script::resolve_line(&l.id, &l.params, &HashMap::new(), &known).unwrap_or_else(|e| usage(format!("line {}: {e}", l.n)));
        let mut params = brief_params(a, &l.id, params);
        absolutize_paths(&l.id, &mut params);
        sent.push(json!([l.id, params]));
    }
    let mut p = json!({"lines": sent, "save": true});
    if let Some(o) = a.opt("--out") {
        p["out"] = json!(absolute(o));
    }
    if let Some(q) = a.opt("--sequence") {
        p["sequence"] = json!(q.parse::<u64>().unwrap_or_else(|_| usage("--sequence: a sequence id")));
    }
    match b.exec(assembly_engine::edit_apply::APPLY, p).await {
        Ok(r) => r["report"].as_array().into_iter().flatten().filter_map(Value::as_str).for_each(|l| println!("{l}")),
        Err(e) => {
            println!("apply: {e}");
            exit(1);
        }
    }
}

#[cfg(test)]
mod format_tests {
    #[test]
    fn export_with_key_words_runs_the_verb_and_never_drops_them() {
        let a = |w: &[&str]| crate::args::Args::parse(w.iter().map(|x| x.to_string()));
        assert_eq!(super::export_as_verb(&a(&["export", "o.mp4", "from=1", "to=2", "audio=false"])), Ok(true));
        assert_eq!(super::export_as_verb(&a(&["--project", "p.assembly", "export", "o.mp4", "from=1"])), Ok(true));
        assert_eq!(super::export_as_verb(&a(&["export", "o.mp4", "--start", "1", "--end", "2"])), Ok(false));
        assert!(super::export_as_verb(&a(&["export", "o.mp4", "from=1", "--no-audio"])).is_err());
    }

    #[test]
    fn export_format_from_extension() {
        assert_eq!(super::format_for("out/clip.MXF"), Some("mxf-op1a"));
        assert_eq!(super::format_for("a.mov"), Some("prores"));
        assert_eq!(super::format_for("noext"), None);
    }

    #[test]
    fn a_run_says_each_join_line_once() {
        use serde_json::json;
        let set = "join 8 @31.10 \"...suppliers.\" | \"it wasn't an\"  pause 0.00 s  clean  set by you";
        let rough = "join 15 @88.57 \"...overseas,\" | \"refineries\"  ROUGH: options: (a) in=\"they pay a\"";
        let mut said = Vec::new();
        let mut join = json!({"join": 8, "line": set});
        super::said_once(&mut join, &mut said);
        assert_eq!(join["line"], set, "a cut join= line is shown");
        let mut r = json!({"joins": {"lines": [set, rough], "n": 25, "rough": 1}});
        super::said_once(&mut r, &mut said);
        assert_eq!(r["joins"]["lines"], json!(["join 8 @31.10 as above", rough]));
        let mut r = json!({"joins": {"lines": [set, rough], "n": 26, "rough": 1}});
        super::said_once(&mut r, &mut said);
        assert_eq!(r["joins"]["lines"], json!(["join 8 @31.10 as above", "join 15 @88.57 as above"]));
    }
}
