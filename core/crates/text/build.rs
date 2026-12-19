//! Deflates the bundled font library + emoji face (`src/library_files.rs`) into OUT_DIR: `library.deflate` (the
//! files back to back) and `library_index.rs` ((start, end) per file). `src/library.rs` inflates them once at run
//! time: about half their size in the binary, the same font bytes.

fn main() {
    let files: &[&str] = &include!("src/library_files.rs");
    println!("cargo:rerun-if-changed=src/library_files.rs");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
    // one thread per file: build scripts run unoptimised, and a single thread takes a minute
    let packed: Vec<Vec<u8>> = std::thread::scope(|s| {
        let jobs: Vec<_> = files
            .iter()
            .map(|f| {
                let p = dir.join(f);
                println!("cargo:rerun-if-changed={}", p.display());
                s.spawn(move || miniz_oxide::deflate::compress_to_vec(&std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())), 9))
            })
            .collect();
        jobs.into_iter().map(|j| j.join().expect("deflate")).collect()
    });
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let (mut blob, mut index) = (Vec::new(), String::from("["));
    for p in &packed {
        index.push_str(&format!("({}, {}),", blob.len(), blob.len() + p.len()));
        blob.extend_from_slice(p);
    }
    index.push(']');
    std::fs::write(out.join("library.deflate"), blob).expect("write library.deflate");
    std::fs::write(out.join("library_index.rs"), index).expect("write library_index.rs");
}
