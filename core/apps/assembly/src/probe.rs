//! `assembly probe`: media info as JSON, plus container details for MPEG TS / PS (program,
//! streams with their codecs, access units, picture types and timestamp ranges), MXF (operational
//! pattern, tracks, index, timecode), Ogg (logical streams, pre-skip, granules), Broadcast WAV
//! (time reference) and image sequences (frames, missing numbers).

use std::sync::Arc;

use serde_json::{Value, json};

fn rate(r: assembly_mxf::Rational) -> String {
    format!("{}/{}", r.num, r.den)
}

fn mxf_details(src: &assembly_codecs::MxfSource) -> Value {
    let f = src.file();
    let tracks: Vec<Value> = f
        .tracks
        .iter()
        .map(|t| {
            let mut v = json!({
                "trackId": t.track_id,
                "trackNumber": format!("{:08x}", t.track_number),
                "kind": format!("{:?}", t.kind),
                "codec": t.codec.name(),
                "wrapping": format!("{:?}", t.wrapping),
                "editRate": rate(t.edit_rate),
                "origin": t.origin,
                "startPosition": t.start_position,
                "duration": t.duration,
            });
            if t.kind == assembly_mxf::TrackKind::Picture {
                v["pictures"] = json!(t.samples.len());
                v["keyFrames"] = json!(t.samples.iter().filter(|s| s.key).count());
                v["indexed"] = json!(t.indexed);
                v["temporalOffsets"] = json!(t.temporal_offsets);
                v["reorderedFromBitstream"] = json!(t.needs_reorder);
            }
            if let Some(s) = &t.sound {
                v["sampleRate"] = json!(rate(s.sample_rate));
                v["channels"] = json!(s.channels);
                v["bits"] = json!(s.bits);
                v["sampleFrames"] = json!(t.stored_sample_frames());
            }
            v
        })
        .collect();
    json!({
        "operationalPattern": f.operational_pattern.name(),
        "timecode": f.timecode.map(|t| json!({"start": t.start, "roundedBase": t.rounded_base, "dropFrame": t.drop_frame, "text": t.format()})),
        "materialPackage": f.material_package_name,
        "product": f.product_name,
        "company": f.company_name,
        "partitions": f.partitions.len(),
        "indexSegments": f.index_segments.len(),
        "runIn": f.run_in,
        "tracks": tracks,
        "warnings": f.warnings,
    })
}

fn ogg_details(src: &assembly_codecs::OggSource) -> Value {
    let f = src.file();
    let streams: Vec<Value> = f
        .streams
        .iter()
        .map(|s| {
            let mut v = json!({"serial": s.serial, "codec": s.codec.name(), "packets": s.packets.len(), "pages": s.pages, "lastGranule": s.last_granule, "endOfStream": s.saw_eos});
            if s.codec == assembly_ogg::Codec::Opus
                && let Some(h) = s.headers.first()
                && h.len() >= 12
            {
                let pre_skip = u16::from_le_bytes([h[10], h[11]]);
                let t = assembly_ogg::OpusTiming::of(s, pre_skip as u32);
                v["preSkip"] = json!(pre_skip);
                v["samples48k"] = json!(t.total);
            }
            v
        })
        .collect();
    json!({"streams": streams, "warnings": f.warnings})
}

fn mpeg_details(src: &assembly_codecs::MpegSource) -> Value {
    let Some(f) = src.file() else {
        return json!({"format": "MPEG video elementary stream"});
    };
    let (vi, ai) = src.stream_indices();
    let streams: Vec<Value> = f
        .streams
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let id = match s.id {
                assembly_mpegts::StreamId::Pid(pid) => json!({"pid": pid}),
                assembly_mpegts::StreamId::Ps { stream_id, sub_id } => {
                    json!({"streamId": format!("0x{stream_id:02x}"), "subStreamId": sub_id.map(|x| format!("0x{x:02x}"))})
                }
            };
            let mut v = json!({
                "id": id,
                "streamType": format!("0x{:02x}", s.stream_type),
                "codec": s.codec.name(),
                "kind": format!("{:?}", s.kind()),
                "units": s.units.len(),
                "keyUnits": s.units.iter().filter(|u| u.key).count(),
                "pesPackets": s.pes_packets,
                "ptsRange": s.pts_range().map(|(a, b)| json!([a, b])),
                "used": Some(i) == vi || Some(i) == ai,
            });
            if let Some(l) = &s.language {
                v["language"] = json!(l);
            }
            if let Some(l) = s.lpcm {
                v["lpcm"] = json!({"sampleRate": l.sample_rate, "channels": l.channels, "bits": l.bits});
            }
            if s.units.iter().any(|u| u.picture.is_some()) {
                let p = |t: u8| s.units.iter().filter(|u| u.picture.is_some_and(|p| p.coding_type == t)).count();
                v["pictures"] =
                    json!({"I": p(1), "P": p(2), "B": p(3), "fieldPairs": s.units.iter().filter(|u| u.picture.is_some_and(|p| p.structure != 3)).count()});
            }
            v
        })
        .collect();
    json!({
        "format": f.format.name(),
        "program": f.program,
        "pcrRange": f.pcr_range.map(|(a, b)| json!([a, b])),
        "streams": streams,
        "warnings": f.warnings,
    })
}

/// One short line for a probe answer: `name  1080x1920  29.97fps  5.13s  HEVC Hlg  audio AAC 2ch 48000`.
pub fn line(name: &str, v: &Value) -> String {
    let mut out = vec![name.to_string()];
    let vid = &v["video"];
    if let (Some(w), Some(h)) = (vid["width"].as_u64(), vid["height"].as_u64()) {
        out.push(format!("{w}x{h}"));
    }
    if v["kind"].as_str() == Some("Still") {
        out.push("still".into());
    } else {
        if let (Some(n), Some(d)) = (vid["frame_rate"]["num"].as_f64(), vid["frame_rate"]["den"].as_f64())
            && d > 0.0
        {
            out.push(format!("{}fps", (n / d * 100.0).round() / 100.0));
        }
        if let Some(t) = v["duration"].as_f64() {
            out.push(format!("{:.2}s", t / assembly_time::TICKS_PER_SECOND as f64));
        }
    }
    if let Some(c) = vid["codec"].as_str() {
        let tr = vid["color"]["transfer"].as_str().filter(|t| !matches!(*t, "Bt709" | "Srgb" | "Unspecified" | ""));
        out.push(tr.map_or(c.to_string(), |t| format!("{c} {t}")));
    }
    let a = &v["audio"];
    if let Some(c) = a["codec"].as_str() {
        out.push(format!("audio {c} {}ch {}", a["channels"].as_u64().unwrap_or(0), a["sample_rate"].as_u64().unwrap_or(0)));
    } else if !a.is_null() || v["kind"].as_str() != Some("Still") {
        out.push("no audio".into());
    }
    if let Some(t) = v["source"].as_str().and_then(|s| s.rsplit_once(" · ")) {
        out.push(t.1.to_string());
    }
    out.join("  ")
}

/// `probe` of several files or a folder: one line per media file (files that are not media are counted).
pub fn lines(paths: &[String]) -> String {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    for p in paths {
        let path = std::path::Path::new(p);
        if path.is_dir() {
            let mut v: Vec<_> = std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).filter(|f| f.is_file()).collect();
            v.sort();
            files.extend(v.into_iter().filter(|f| !f.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))));
        } else {
            files.push(path.to_path_buf());
        }
    }
    let mut out = Vec::new();
    let mut skipped = 0;
    for f in &files {
        let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        match probe(&f.to_string_lossy(), false) {
            Ok(v) => out.push(line(&name, &v)),
            Err(_) => skipped += 1,
        }
    }
    if skipped > 0 {
        out.push(format!("({skipped} other file(s) are not media)"));
    }
    out.join("\n")
}

/// The `source:` line of a footage file (face, `screen` = the green screen token `probe` measured, object in front,
/// clear bands); None without a picture.
pub fn source_line(path: &str, screen: Option<String>) -> Option<String> {
    let name = std::path::Path::new(path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
    // through a reader: containers read their index, not the whole file
    let open = || {
        let reader: assembly_media::SharedReader = Arc::new(assembly_media::reader::FileReader::open(std::path::Path::new(path)).ok()?);
        assembly_media::reader::open_reader(path, reader, &assembly_codecs::reader_openers(), &assembly_codecs::openers()).ok()
    };
    let tokens = assembly_engine::source_facts::cached_tokens(Some(path), None, open);
    assembly_engine::source_facts::line(&name, &assembly_engine::source_facts::with_tokens(tokens, screen))
}

/// Probe `path`; with `image_sequence`, `path` is the first frame of a numbered still sequence.
pub fn probe(path: &str, image_sequence: bool) -> Result<Value, String> {
    if image_sequence {
        use assembly_media::sequence::{ImageSequenceSource, Numbered, sequence_frames};
        let n = Numbered::parse(path).ok_or_else(|| format!("{path}: not a numbered still image"))?;
        let dir = if n.dir.is_empty() { ".".to_string() } else { n.dir.clone() };
        let names: Vec<String> =
            std::fs::read_dir(&dir).map_err(|e| format!("{dir}: {e}"))?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        let frames = sequence_frames(&n, &names);
        let name = std::path::Path::new(path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let loader: assembly_media::sequence::FrameLoader = Arc::new(|p: &str| std::fs::read(p));
        // the timebase of a fresh install (Settings ▸ Media ▸ Indeterminate Media Timebase)
        let src = ImageSequenceSource::new(&name, frames, assembly_time::FrameRate::FPS_29_97, loader).map_err(|e| format!("{path}: {e}"))?;
        let mut v = serde_json::to_value(assembly_media::MediaSource::info(&src)).unwrap_or_default();
        v["imageSequence"] = json!({
            "first": src.frame_path(0),
            "firstNumber": n.number,
            "lastNumber": n.number + src.frame_count() as u64 - 1,
            "frames": src.frame_count(),
            "missing": src.missing_frames().iter().map(|i| n.number + *i as u64).collect::<Vec<_>>(),
        });
        return Ok(v);
    }
    // read in place (never the whole file): a FIFO or device is refused, a multi-GB file costs its index
    let reader: assembly_media::SharedReader =
        Arc::new(assembly_media::reader::FileReader::open(std::path::Path::new(path)).map_err(|e| format!("{path}: {e}"))?);
    let name = std::path::Path::new(path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
    let head = &assembly_media::reader::read_range(&*reader, 0, 70_000).map_err(|e| format!("{path}: {e}"))?;
    if assembly_mxf::sniff(head) {
        let src = assembly_codecs::MxfSource::open_reader(&name, reader).map_err(|e| format!("{path}: {e}"))?;
        let mut v = serde_json::to_value(assembly_media::MediaSource::info(&src)).unwrap_or_default();
        v["mxf"] = mxf_details(&src);
        return Ok(v);
    }
    if assembly_codecs::mpeg::sniff(head) {
        let src = assembly_codecs::MpegSource::open_reader(&name, reader).map_err(|e| format!("{path}: {e}"))?;
        let mut v = serde_json::to_value(assembly_media::MediaSource::info(&src)).unwrap_or_default();
        v["mpeg"] = mpeg_details(&src);
        return Ok(v);
    }
    if assembly_ogg::sniff(head)
        && let Ok(src) = assembly_codecs::OggSource::open_reader(&name, reader.clone())
    {
        let mut v = serde_json::to_value(assembly_media::MediaSource::info(&src)).unwrap_or_default();
        v["ogg"] = ogg_details(&src);
        return Ok(v);
    }
    // the engine's openers, as import opens them: the reader openers (with the platform's photo
    // readers: HEIC, JPEG XL), then containers and codecs, then design files (SVG, PDF, PSD)
    let src = assembly_media::reader::open_reader(&name, reader.clone(), &assembly_codecs::reader_openers(), &assembly_engine::media_pool::default_openers())
        .map_err(|e| format!("{path}: {e}"))?;
    let mut v = serde_json::to_value(src.info()).unwrap_or_default();
    if let Some(t) = assembly_engine::green_screen::green_screen_token(assembly_engine::green_screen::measure(&*src).as_ref()) {
        v["source"] = json!(format!("source: {name} · {t}"));
    }
    if assembly_media::wav::sniff(head)
        && let Ok(w) = assembly_media::wav::WavSource::open(&name, reader)
        && let Some(tr) = w.time_reference()
    {
        v["bwf"] = json!({"timeReference": tr});
    }
    Ok(v)
}
