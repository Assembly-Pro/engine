//! Paths in a saved project file are relative to the project's own folder, so a shared project never names the
//! user's home folder for what sits beside it and opens from any working folder. In memory every path stays as it was
//! (absolute).
//! - Save ([`to_disk`]): a JSON string, or a word in a shell line kept in one, that starts with the project's folder
//!   + `/` is written as `./...`.
//! - Open ([`from_disk`]): a JSON string that starts with `./` is the project's folder again.
//! - A plain relative media path (written by hand or by older builds) is read beside the project when the file is
//!   there ([`anchor_media`]), not from the shell's working folder.
//!
//! Folders that JSON writes escaped (a quote, backslash or control character, so every Windows path) keep the
//! absolute form, as before.

use std::borrow::Cow;
use std::path::Path;

use assembly_project::{MediaRef, Project};

/// The project's folder, absolute, when JSON writes it unescaped.
fn folder(project_path: &str) -> Option<String> {
    let dir = std::path::absolute(project_path).ok()?.parent()?.to_string_lossy().into_owned();
    (dir.len() > 1 && !dir.chars().any(|c| c == '"' || c == '\\' || c.is_control())).then_some(dir)
}

/// `from` replaced by `to` wherever it follows one of `after`.
fn replace_after<'a>(bytes: &'a [u8], from: &[u8], to: &[u8], after: &[u8]) -> Cow<'a, [u8]> {
    let mut out: Option<Vec<u8>> = None;
    let mut done = 0;
    let mut i = 1;
    while i + from.len() <= bytes.len() {
        if bytes[i] == from[0] && after.contains(&bytes[i - 1]) && bytes[i..].starts_with(from) {
            let o = out.get_or_insert_with(|| Vec::with_capacity(bytes.len()));
            o.extend_from_slice(&bytes[done..i]);
            o.extend_from_slice(to);
            i += from.len();
            done = i;
        } else {
            i += 1;
        }
    }
    match out {
        Some(mut o) => {
            o.extend_from_slice(&bytes[done..]);
            Cow::Owned(o)
        }
        None => Cow::Borrowed(bytes),
    }
}

/// The encoded project as it is written to `project_path`.
pub(crate) fn to_disk<'a>(bytes: &'a [u8], project_path: &str) -> Cow<'a, [u8]> {
    match folder(project_path) {
        Some(dir) => replace_after(bytes, format!("{dir}/").as_bytes(), b"./", b"\" "),
        None => Cow::Borrowed(bytes),
    }
}

/// A project file read from `project_path`, with its `./` paths made absolute again.
pub(crate) fn from_disk<'a>(bytes: &'a [u8], project_path: &str) -> Cow<'a, [u8]> {
    match folder(project_path) {
        Some(dir) => replace_after(bytes, b"./", format!("{dir}/").as_bytes(), b"\""),
        None => Cow::Borrowed(bytes),
    }
}

/// A text written next to the project (the project note): the project's folder as `./`, the home folder as `~`.
pub(crate) fn shareable_text(text: String, project_path: &str) -> String {
    let Some(dir) = folder(project_path) else { return text };
    let t = replace_after(text.as_bytes(), format!("{dir}/").as_bytes(), b"./", b"\" `").into_owned();
    let t = match std::env::var("HOME").ok().filter(|h| h.len() > 1) {
        Some(home) => replace_after(&t, format!("{home}/").as_bytes(), b"~/", b" `").into_owned(),
        None => t,
    };
    String::from_utf8(t).unwrap_or(text)
}

/// Relative media and proxy paths that exist beside the project are read from there.
pub(crate) fn anchor_media(project: &mut Project, project_path: &str, services: &dyn crate::Services) {
    let Some(dir) = std::path::absolute(project_path).ok().and_then(|p| p.parent().map(Path::to_path_buf)) else { return };
    let anchor = |r: &mut MediaRef| {
        if let MediaRef::File { path } = r
            && !path.is_empty()
            && !path.contains("://")
            && Path::new(path.as_str()).is_relative()
        {
            let beside = dir.join(path.as_str()).to_string_lossy().into_owned();
            if services.file_size(&beside).is_ok() {
                *path = beside;
            }
        }
    };
    for item in project.items.values_mut() {
        if let Some(m) = item.as_media_mut() {
            anchor(&mut m.media);
            if let Some(p) = m.proxy.as_mut() {
                anchor(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_beside_the_project_are_saved_relative_and_read_back_absolute() {
        let p = "/home/ana/show/ep1.assembly";
        let enc = br#"{"a":"/home/ana/show/media/a.mov","b":"/home/ana/shows/x.mov","c":"/mnt/home/ana/show/y.mov","d":"[{\"dir\":\"/home/ana/show/stills\"}]","e":"--project /home/ana/show/ep1.assembly --save run s.txt"}"#;
        let disk = to_disk(enc, p);
        let text = std::str::from_utf8(&disk).unwrap();
        assert!(!text.contains("\"/home/ana/show/"), "{text}");
        assert!(text.contains(r#""a":"./media/a.mov""#) && text.contains(r#"\"dir\":\"./stills\""#), "{text}");
        assert!(text.contains(r#""b":"/home/ana/shows/x.mov""#) && text.contains(r#""c":"/mnt/home/ana/show/y.mov""#), "another folder stays: {text}");
        assert!(text.contains("--project ./ep1.assembly --save"), "{text}");
        // read back: JSON strings are absolute again (a shell line stays as written)
        let back = from_disk(&disk, p);
        let back = std::str::from_utf8(&back).unwrap();
        assert!(back.contains(r#""a":"/home/ana/show/media/a.mov""#) && back.contains(r#"\"dir\":\"/home/ana/show/stills\""#), "{back}");
        // the same file opened from where it was copied to: beside the copy
        let moved = from_disk(&disk, "/Volumes/Card/show/ep1.assembly");
        assert!(std::str::from_utf8(&moved).unwrap().contains(r#""a":"/Volumes/Card/show/media/a.mov""#));
        // a folder JSON writes escaped (a quote here, a backslash on Windows) keeps absolute paths
        assert!(matches!(to_disk(br#"{"a":"/tmp/a\"b/a.mov"}"#, "/tmp/a\"b/p.assembly"), Cow::Borrowed(_)));
    }

    #[test]
    fn the_note_names_the_project_folder_and_home_without_the_user() {
        let home = std::env::var("HOME").unwrap_or_default();
        if home.len() < 2 {
            return;
        }
        let p = format!("{home}/show/ep1.assembly");
        let md = format!("Calls: `{home}/bin/assembly --project {home}/show/ep1.assembly exec`\n    [\"add\",{{\"files\":\"{home}/show/a.mov\"}}]\n");
        let out = shareable_text(md, &p);
        assert_eq!(out, "Calls: `~/bin/assembly --project ./ep1.assembly exec`\n    [\"add\",{\"files\":\"./a.mov\"}]\n");
    }
}
