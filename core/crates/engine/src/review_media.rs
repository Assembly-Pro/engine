//! Review mode pictures (sketch boards, `crates/ui-egui/src/review_panel/boards/`): the Program frame grabbed into a
//! board to draw on (`review.grabFrame`), and a finished board saved next to the project (`review.attachment.save`).
//! Files go to `<project folder>/Review`, this module's own folder (the same pattern as `file.exportStills` and
//! `<project folder>/Stills`). Stills only: nothing here renders or exports video, and the project does not change.

use std::path::{Path, PathBuf};

use assembly_project::ItemId;
use assembly_project::gtemplate::{base64_decode, base64_encode};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq, str_p};
use crate::{EngineError, Result, Session};

const GRAB: &str = "review.grabFrame";
const SAVE: &str = "review.attachment.save";
/// A grabbed frame is at most this wide (a 4K sequence is scaled down; smaller ones stay at their size).
const GRAB_MAX_WIDTH: f32 = 1920.0;
/// A grabbed frame also comes back as a data URL when its PNG is at most this big.
const INLINE_MAX: usize = 4 << 20;
/// A board PNG may be at most this big (a 4K board is ~10 MB at worst).
const SAVE_MAX: usize = 32 << 20;
const MAX_NOTE: usize = 4000;
const BOARDS: [&str; 4] = ["whiteboard", "canvas", "storyboard", "motion"];
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// `<project folder>/Review` (created), or None for a project that was never saved.
fn review_dir(s: &Session, cmd: &str) -> Result<Option<PathBuf>> {
    let Some(project) = s.path.as_deref().and_then(|p| Path::new(p).parent()).filter(|d| d.is_absolute()) else { return Ok(None) };
    let d = project.join("Review");
    std::fs::create_dir_all(&d).map_err(|e| bad(cmd, format!("{}: {e}", d.display())))?;
    let dir = crate::media_import::resolve_any(&d.to_string_lossy(), &crate::media_import::approved_roots(s)).map_err(|e| bad(cmd, e))?;
    if !dir.is_dir() {
        return Err(bad(cmd, format!("{}: not a folder", dir.display())));
    }
    Ok(Some(dir))
}

fn write(s: &Session, cmd: &str, path: &Path, bytes: &[u8]) -> Result<()> {
    // Never through a link or onto a folder.
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(bad(cmd, format!("{} exists and is not a plain file", path.display())));
    }
    let name = path.to_string_lossy();
    s.services.write_file(&name, bytes).map_err(|e| EngineError::Other(format!("{name}: {e}")))
}

/// `review.grabFrame {sequence?, at?}`: the Program frame of `sequence` (default the open one) at `at` (ticks, default
/// its playhead) as a PNG in `<project folder>/Review` (a new file each time). Returns `{path, width, height, time, dataUrl?}`; `dataUrl` when
/// the PNG is small enough to hand to the web panel directly. A project that was never saved gets only `dataUrl`.
fn grab_frame(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = match p.get("sequence").filter(|v| !v.is_null()) {
        None => s.state.active_sequence.ok_or(EngineError::NoSequence)?,
        Some(v) => ItemId(v.as_u64().ok_or_else(|| bad(GRAB, "`sequence` must be a sequence id"))?),
    };
    let q = s.project.sequence(seq).ok_or_else(|| bad(GRAB, format!("{} is not a sequence", seq.0)))?;
    let at = match p.get("at").filter(|v| !v.is_null()) {
        None => s.state.playheads.get(&seq).copied().unwrap_or_default(),
        Some(v) => Tick(v.as_i64().filter(|t| *t >= 0).ok_or_else(|| bad(GRAB, "`at` must be a time in ticks, 0 or more"))?),
    };
    let scale = (GRAB_MAX_WIDTH / q.settings.width.max(1) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let img = assembly_render::render_sequence(&s.project, seq, at, assembly_render::RenderOptions { scale, captions: true, ..Default::default() }, &provider);
    let (w, h) = (img.w as u32, img.h as u32);
    let png =
        assembly_export::encode_still(assembly_export::Format::PngSequence, img.over_black_rgba8(), w, h).map_err(|e| EngineError::Other(e.to_string()))?;
    let mut out = json!({"width": w, "height": h, "time": at.0, "sequence": seq.0});
    let dir = review_dir(s, GRAB)?;
    if let Some(dir) = &dir {
        // A grab never replaces an earlier one (a note's attachment may point at it): the next free number.
        let name =
            |k: u32| if k == 1 { format!("frame-{}-{:08.2}s.png", seq.0, at.seconds()) } else { format!("frame-{}-{:08.2}s-{k}.png", seq.0, at.seconds()) };
        let k = (1u32..100_000).find(|k| !dir.join(name(*k)).exists()).ok_or_else(|| bad(GRAB, "the Review folder is full"))?;
        let path = dir.join(name(k));
        write(s, GRAB, &path, &png)?;
        out["path"] = json!(path);
    }
    if dir.is_none() || png.len() <= INLINE_MAX {
        out["dataUrl"] = json!(format!("data:image/png;base64,{}", base64_encode(&png)));
    }
    Ok(out)
}

/// `review.attachment.save {png_base64, board, note?}`: a finished board (PNG, plain base64 or a data URL) saved as
/// `<project folder>/Review/<board>-<n>.png` (the next free number; nothing is overwritten). A note, when given, is
/// written beside it as `<board>-<n>.json`. Returns `{path}`.
fn save_attachment(s: &mut Session, p: &Value) -> Result<Value> {
    let board = str_p(p, "board").ok_or_else(|| bad(SAVE, format!("need `board`: {}", BOARDS.join(", "))))?;
    if !BOARDS.contains(&board) {
        return Err(bad(SAVE, format!("unknown board `{board}`: {}", BOARDS.join(", "))));
    }
    let note = match p.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(n)) if n.chars().count() <= MAX_NOTE => Some(n.trim().to_string()).filter(|n| !n.is_empty()),
        Some(_) => return Err(bad(SAVE, format!("`note` must be text of at most {MAX_NOTE} characters"))),
    };
    let data = str_p(p, "png_base64").ok_or_else(|| bad(SAVE, "need `png_base64` (the board as a PNG)"))?;
    let data = data.strip_prefix("data:image/png;base64,").unwrap_or(data);
    if data.len() > SAVE_MAX / 3 * 4 + 4 {
        return Err(bad(SAVE, format!("the picture is larger than {} MB", SAVE_MAX >> 20)));
    }
    let png = base64_decode(data.trim()).ok_or_else(|| bad(SAVE, "`png_base64` is not base64"))?;
    if !png.starts_with(PNG_MAGIC) {
        return Err(bad(SAVE, "`png_base64` is not a PNG"));
    }
    let dir = review_dir(s, SAVE)?.ok_or_else(|| bad(SAVE, "save the project first (board pictures are kept next to it)"))?;
    let n = (1u32..100_000).find(|n| !dir.join(format!("{board}-{n}.png")).exists()).ok_or_else(|| bad(SAVE, "the Review folder is full"))?;
    let path = dir.join(format!("{board}-{n}.png"));
    write(s, SAVE, &path, &png)?;
    let mut out = json!({"path": path});
    if let Some(note) = note {
        let side = dir.join(format!("{board}-{n}.json"));
        let body = serde_json::to_vec_pretty(&json!({"board": board, "picture": format!("{board}-{n}.png"), "note": note})).unwrap_or_default();
        write(s, SAVE, &side, &body)?;
        out["note"] = json!(side);
    }
    Ok(out)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: GRAB,
            label: "Grab Program Frame for a Sketch",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id? (default the open one),"at":ticks? (default its playhead)}"#,
            enabled: has_seq,
            run: grab_frame,
            journal: false,
        },
        CommandSpec {
            id: SAVE,
            label: "Save Sketch Picture",
            menu: &[],
            shortcut: None,
            params: r#"{"png_base64":str (PNG, base64 or data URL),"board":"whiteboard|canvas|storyboard|motion","note":str?}"#,
            enabled: always,
            run: save_attachment,
            journal: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> Session {
        let mut s = Session::default();
        s.open_test_fixture().unwrap();
        s
    }

    /// A saved project in an approved folder.
    fn saved(s: &mut Session, name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fc-review-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let d = std::fs::canonicalize(d).unwrap();
        s.prefs.media.approved_import_folders.push(d.to_string_lossy().into_owned());
        s.path = Some(d.join("p.assembly").to_string_lossy().into_owned());
        d.join("Review")
    }

    fn png_of(r: &Value) -> Vec<u8> {
        let url = r["dataUrl"].as_str().unwrap();
        base64_decode(url.strip_prefix("data:image/png;base64,").unwrap()).unwrap()
    }

    #[test]
    fn grab_frame_writes_a_png_next_to_the_project_and_changes_nothing() {
        let mut s = demo();
        let dir = saved(&mut s, "grab");
        let before = serde_json::to_string(&*s.project).unwrap();
        let undo = s.history.undo.len();
        let q = s.active_sequence().unwrap();
        let (sw, sh) = (q.settings.width, q.settings.height);
        let r = s.execute(GRAB, json!({"at": Tick::from_seconds_f64(1.0).0})).unwrap();
        let path = r["path"].as_str().unwrap();
        assert!(path.starts_with(dir.to_str().unwrap()), "{path}");
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.starts_with(PNG_MAGIC));
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (r["width"].as_u64().unwrap() as u32, r["height"].as_u64().unwrap() as u32));
        let expect = (GRAB_MAX_WIDTH / sw as f32).min(1.0);
        assert_eq!(img.width(), (sw as f32 * expect).round() as u32, "sequence size, capped at 1920 wide ({sw}x{sh})");
        assert_eq!(png_of(&r), bytes, "a small frame also comes back inline");
        assert_eq!(serde_json::to_string(&*s.project).unwrap(), before, "the project does not change");
        assert_eq!(s.history.undo.len(), undo, "no undo step");
        let again = s.execute(GRAB, json!({"at": Tick::from_seconds_f64(1.0).0})).unwrap();
        assert_ne!(again["path"], r["path"], "a second grab of the same moment keeps the first file");
        assert!(std::fs::read(path).unwrap() == bytes);
    }

    #[test]
    fn grab_frame_defaults_to_the_playhead_and_works_unsaved() {
        let mut s = demo();
        let seq = s.state.active_sequence.unwrap();
        let at = Tick::from_seconds_f64(2.0);
        s.state.playheads.insert(seq, at);
        let r = s.execute(GRAB, json!({})).unwrap();
        assert_eq!(r["time"], json!(at.0));
        assert!(r.get("path").is_none(), "never saved: nothing written");
        assert!(png_of(&r).starts_with(PNG_MAGIC));
        assert!(s.execute(GRAB, json!({"sequence": 999_999})).is_err());
        assert!(s.execute(GRAB, json!({"at": -5})).is_err());
    }

    #[test]
    fn attachment_save_numbers_files_and_keeps_the_note() {
        let mut s = demo();
        let dir = saved(&mut s, "save");
        let grab = s.execute(GRAB, json!({})).unwrap();
        let url = grab["dataUrl"].as_str().unwrap().to_string();
        let a = s.execute(SAVE, json!({"png_base64": url, "board": "canvas"})).unwrap();
        assert_eq!(a["path"].as_str().unwrap(), dir.join("canvas-1.png").to_str().unwrap());
        assert!(a.get("note").is_none());
        let plain = url.strip_prefix("data:image/png;base64,").unwrap();
        let b = s.execute(SAVE, json!({"png_base64": plain, "board": "canvas", "note": "  the ball lands here "})).unwrap();
        assert_eq!(b["path"].as_str().unwrap(), dir.join("canvas-2.png").to_str().unwrap(), "nothing is overwritten");
        assert_eq!(std::fs::read(dir.join("canvas-2.png")).unwrap(), png_of(&grab));
        let side: Value = serde_json::from_slice(&std::fs::read(b["note"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(side["note"], "the ball lands here");
        assert_eq!(side["picture"], "canvas-2.png");
    }

    #[test]
    fn attachment_save_refuses_bad_input() {
        let mut s = demo();
        let png = base64_encode(PNG_MAGIC);
        let err = |s: &mut Session, p: Value| s.execute(SAVE, p).unwrap_err().to_string();
        assert!(err(&mut s, json!({"png_base64": png, "board": "canvas"})).contains("save the project first"));
        saved(&mut s, "bad");
        assert!(err(&mut s, json!({"png_base64": png, "board": "napkin"})).contains("unknown board"));
        assert!(err(&mut s, json!({"png_base64": base64_encode(b"GIF89a"), "board": "motion"})).contains("not a PNG"));
        assert!(err(&mut s, json!({"png_base64": "%%%", "board": "motion"})).contains("not base64"));
        assert!(err(&mut s, json!({"board": "motion"})).contains("png_base64"));
        assert!(s.execute(SAVE, json!({"png_base64": png, "board": "storyboard"})).is_ok());
    }
}
