//! Write a picture as a lossless JPEG XL file (a test-file maker: macOS has no JPEG XL encoder).
//! Used by the Windows PC test kit (`packaging/windows/build-engine-from-mac.sh`).
//!
//! `cargo run -p assembly-platform --example write_jxl -- <in.png> <out.jxl>`

use assembly_media::MediaSource;
use zune_core::bit_depth::BitDepth;
use zune_core::colorspace::ColorSpace;
use zune_core::options::EncoderOptions;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let [_, input, output] = args.as_slice() else {
        return Err("usage: write_jxl <in.png> <out.jxl>".into());
    };
    let bytes = std::fs::read(input).map_err(|e| format!("{input}: {e}"))?;
    let src = assembly_media::still::StillSource::decode(input, &bytes).map_err(|e| e.to_string())?;
    let frame = src.video_frame(assembly_media::FrameRequest { time: assembly_time::Tick::ZERO, scale: 1.0 }).map_err(|e| e.to_string())?;
    let rgb: Vec<u8> = frame.to_rgba8().chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let options = EncoderOptions::new(frame.width as usize, frame.height as usize, ColorSpace::RGB, BitDepth::Eight);
    let mut out = Vec::new();
    zune_jpegxl::JxlSimpleEncoder::new(&rgb, options).encode(&mut out).map_err(|e| format!("{e:?}"))?;
    std::fs::write(output, out).map_err(|e| format!("{output}: {e}"))?;
    println!("{output}: {}x{} lossless JPEG XL", frame.width, frame.height);
    Ok(())
}
