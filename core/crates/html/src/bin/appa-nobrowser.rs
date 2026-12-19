//! The no-browser renderer on its own (tools/capture/capture.mjs calls it; so do the benchmark scripts).
//!
//! usage: appa-nobrowser replay <captureDir>   (replay.mjs in the built-in JS runtime)
//!        appa-nobrowser <page.html|.svg> <outDir> --seconds D [--fps 30] [--size WxH] [--start S]
//!          [--times a,b,c] [--capture [--refs N]] [--control auto|...] [--capture-page capture-page.js]
//!          [--cache dir] [--fonts dir] [--no-svg-fix] [--snap] [--probe js [--probe-t t]]
//! Prints the run's stats as one JSON line. Exit 0 = done, 3 = the page uses something the renderer does not support
//! (`unsupported: <why>` on stderr), 2 = bad arguments, 1 = failed.
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use std::path::PathBuf;
    let a: Vec<String> = std::env::args().skip(1).collect();
    // `appa-nobrowser replay <captureDir>`: tools/capture/replay.mjs in the built-in JS runtime (no Node)
    if a.first().is_some_and(|x| x == "replay") {
        match a.get(1).map(|d| assembly_html::tools::replay(std::path::Path::new(d))) {
            Some(Ok(out)) => println!("{out}"),
            Some(Err(e)) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
            None => std::process::exit(2),
        }
        return;
    }
    let mut pos = vec![];
    let mut opt = std::collections::HashMap::new();
    let mut i = 0;
    while i < a.len() {
        if let Some(k) = a[i].strip_prefix("--") {
            if matches!(k, "snap" | "no-svg-fix" | "capture") {
                opt.insert(k.to_string(), String::new());
            } else {
                opt.insert(k.to_string(), a.get(i + 1).cloned().unwrap_or_default());
                i += 1;
            }
        } else {
            pos.push(a[i].clone());
        }
        i += 1;
    }
    if pos.len() < 2 {
        eprintln!("usage: appa-nobrowser <page.html|.svg> <outDir> --seconds D [--fps 30] [--size WxH] [--times a,b] [--capture]");
        std::process::exit(2);
    }
    let num = |k: &str, d: f64| opt.get(k).map_or(Ok(d), |s| s.parse::<f64>().map_err(|_| format!("--{k} {s}: not a number")));
    let parsed = (|| -> Result<assembly_html::Opts, String> {
        let mut o = assembly_html::Opts::new(&pos[0], &pos[1]);
        o.seconds = num("seconds", o.seconds)?;
        o.fps = num("fps", o.fps)?;
        o.start = num("start", 0.0)?;
        o.refs = num("refs", 0.0)? as usize;
        if let Some(s) = opt.get("size") {
            let v: Vec<u32> = s.split('x').filter_map(|x| x.parse().ok()).collect();
            o.size = match v[..] {
                [w, h] => (w, h),
                _ => return Err(format!("--size {s}: expected WxH")),
            };
        }
        if let Some(s) = opt.get("times") {
            o.times = s.split(',').filter(|x| !x.is_empty()).map(|x| x.parse().map_err(|_| format!("--times {x}"))).collect::<Result<_, _>>()?;
        }
        if let Some(c) = opt.get("cache") {
            o.cache = PathBuf::from(c);
        }
        o.fonts = opt.get("fonts").map(PathBuf::from);
        if let Some(p) = opt.get("capture-page") {
            o.capture_page = Some(std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?);
        }
        o.control = opt.get("control").cloned();
        o.capture = opt.contains_key("capture");
        o.snap = opt.contains_key("snap");
        o.svg_fix = !opt.contains_key("no-svg-fix");
        o.probe = opt.get("probe").map(|p| (p.clone(), opt.get("probe-t").cloned()));
        o.page_times = opt.get("page-times").and_then(|v| serde_json::from_str(v).ok());
        o.facts = assembly_html::FACTS.iter().filter_map(|k| Some((k.to_string(), assembly_html::parse_fact(opt.get(*k)?)?))).collect();
        Ok(o)
    })();
    let o = match parsed {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    match assembly_html::run(&o) {
        Ok(assembly_html::Outcome::Done(stats)) => {
            if !stats.is_null() {
                println!("{stats}");
            }
        }
        Ok(assembly_html::Outcome::Unsupported(why)) => {
            eprintln!("unsupported: {why}");
            std::process::exit(3);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
