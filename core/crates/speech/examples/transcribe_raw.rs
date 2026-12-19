//! Developer check: transcribe raw 16 kHz mono f32 little-endian samples.
//! `cargo run -p assembly-speech --example transcribe_raw -- <models root> <audio.f32>`
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let (Some(root), Some(audio)) = (args.get(1), args.get(2)) else {
        return Err("usage: transcribe_raw <models root> <audio.f32>".into());
    };
    let root = std::path::Path::new(root);
    let bytes = std::fs::read(audio)?;
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let todo = assembly_speech::download::missing(root);
    if !todo.is_empty() {
        let mb = assembly_speech::download::download_size(&todo) / 1_000_000;
        eprintln!("downloading {mb} MB once");
        let t = std::time::Instant::now();
        assembly_speech::download::ensure(root, &mut |_, _| true)?;
        eprintln!("downloaded in {:.0}s", t.elapsed().as_secs_f64());
    }
    let p = assembly_speech::download::paths(root)?;
    let t = std::time::Instant::now();
    let words = assembly_speech::parakeet::with_model(&p.model_dir, &p.runtime_lib, |m| m.transcribe(&samples))?;
    eprintln!("{} words in {:.2}s", words.len(), t.elapsed().as_secs_f64());
    let out: Vec<String> =
        words.iter().map(|w| format!("{{\"word\":{:?},\"start\":{:.3},\"end\":{:.3},\"confidence\":{:.3}}}", w.text, w.start, w.end, w.confidence)).collect();
    println!("[{}]", out.join(",\n"));
    Ok(())
}
