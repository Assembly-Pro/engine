//! `share`: how a project was made, in one file to send someone (`assembly_engine::share_process`). Shows
//! what it will write and asks first; `--yes` skips the question.

use std::io::{IsTerminal, Write as _};

use assembly_engine::share_process::{Level, plan};

use crate::args::Args;

pub const USAGE: &str = "share <p.assembly> [--prompts-only | --with-footage] [--out FILE] [--session LOG[,LOG]] [--yes]";

pub fn run(a: &Args, version: &str) {
    let project = a.pos(1).unwrap_or_else(|| crate::usage(USAGE));
    let level = match (a.flag("--prompts-only"), a.flag("--with-footage")) {
        (true, true) => crate::usage("share: pick one of --prompts-only and --with-footage"),
        (true, false) => Level::Prompts,
        (false, true) => Level::Footage,
        (false, false) => Level::Full,
    };
    let out = a.opt("--out").map(|o| std::path::PathBuf::from(crate::absolute(o)));
    let gpu = if level == Level::Prompts { None } else { assembly_export::gpu::headless_adapter().map(|(name, backend)| format!("{name} ({backend})")) };
    let plan = plan(project, level, out, a.opt("--session"), version, gpu).unwrap_or_else(|e| crate::fail(format!("share: {e}")));
    eprintln!("{}", plan.preview());
    if !a.flag("--yes") {
        if !std::io::stdin().is_terminal() {
            crate::usage("share: add --yes to write it without asking (nothing is written until then)");
        }
        eprint!("Write it? [y/N] ");
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
            eprintln!("Nothing written.");
            return;
        }
    }
    match plan.write() {
        Ok(v) => crate::print(a, &v),
        Err(e) => crate::fail(format!("share: writing {}: {e}", plan.out.display())),
    }
}
