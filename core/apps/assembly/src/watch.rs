//! Heavy commands (export, stills, scripts) run in a child process of the CLI, which watches it. When the system
//! or another program kills that work (SIGKILL, exit 137, e.g. for using too much memory) a process prints nothing at
//! all, so a caller piping the output saw no error and went hunting; the watcher says in one line what happened and
//! what to do.

use crate::args::Args;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, exit};
use std::time::{Duration, Instant};

/// Set in the watched child: the watcher's pid.
const CHILD: &str = "ASSEMBLY_WATCHED_BY";

/// Commands that render or build (memory-heavy); quick lookups run as they are.
const WATCHED: &[&str] = &["export", "exec", "run", "apply", "render", "replay"];

/// Watch this invocation when it is heavy: run it as a child, report a kill, exit with the child's code. Returns
/// in the child (and for commands not watched) to run the command itself.
pub fn run_watched() {
    if let Some(parent) = std::env::var_os(CHILD) {
        exit_with_watcher(parent.to_str().and_then(|p| p.parse().ok()));
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = Args::parse(args.iter().cloned());
    let Some(cmd) = a.pos(0) else { return };
    if a.flag("--help") || a.flag("--bridge") || !(WATCHED.contains(&cmd) || assembly_engine::verbs::is_verb(cmd)) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let t0 = Instant::now();
    let Some(status) = spawn(&exe, &args) else { return };
    let Some(signal) = status.signal() else { exit(status.code().unwrap_or(1)) };
    let what = describe(&a);
    let secs = t0.elapsed().as_secs_f64();
    if signal != 9 {
        eprintln!("assembly: {what} was stopped by signal {signal} after {secs:.0}s; nothing after that point was written");
        exit(128 + signal);
    }
    let killed = "killed (SIGKILL, exit 137) by the system or another program, most often for using too much memory";
    let hint = if mentions(&args, "file.exportStills") || cmd == "look" {
        "stills written before the kill are on disk, the rest are missing: ask for fewer at a time (about 8 times per call)"
    } else if cmd == "export" && a.opt("--gpu") != Some("off") {
        "nothing was written to the destination (run it again as is); if it was memory: --gpu off (the CPU renderer, less memory, slower) or shorter ranges (--start/--end)"
    } else if cmd == "export" {
        "nothing was written to the destination (run it again as is); if it was memory: shorter ranges (--start/--end) or close other memory-heavy programs"
    } else {
        "nothing after that point was written or saved: split the work into smaller calls, or close other memory-heavy programs"
    };
    eprintln!("assembly: {what} was {killed} after {secs:.0}s; {hint}");
    exit(137)
}

/// Run this executable again with `args` as the watched child; `None` if it cannot start (then run unwatched).
fn spawn(exe: &std::path::Path, args: &[String]) -> Option<ExitStatus> {
    Command::new(exe).args(args).env(CHILD, std::process::id().to_string()).status().ok()
}

/// In the child: stop when the watcher is gone (killed itself), so the work never runs on unwatched and unowned.
fn exit_with_watcher(parent: Option<u32>) {
    let Some(parent) = parent else { return };
    let _ = std::thread::Builder::new().name("assembly-watcher".into()).spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            if std::os::unix::process::parent_id() != parent {
                exit(143);
            }
        }
    });
}

fn mentions(args: &[String], word: &str) -> bool {
    args.iter().any(|a| a.contains(word))
}

/// The command in a few words: `export out.mp4`, `exec file.exportStills`, `run build.txt`.
fn describe(a: &Args) -> String {
    let words: Vec<&str> = (0..2).filter_map(|i| a.pos(i)).map(|w| if w.len() > 60 { "..." } else { w }).collect();
    format!("`assembly {}`", words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A heavy command runs as a watched child: the child (here: a shell killing itself the way the system does)
    /// is reported, not silent.
    #[test]
    fn a_killed_child_is_seen_as_signal_9() {
        let status = Command::new("/bin/sh").args(["-c", "kill -9 $$"]).status().unwrap();
        assert_eq!(status.signal(), Some(9));
        let a = Args::parse(["--project".into(), "p.assembly".into(), "export".into(), "out.mp4".into()]);
        assert_eq!(describe(&a), "`assembly export out.mp4`");
        assert!(mentions(&["exec".into(), "file.exportStills".into()], "file.exportStills"));
    }
}
