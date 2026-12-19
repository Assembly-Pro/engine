//! `perf.stats`: performance counters an agent can read (headless engine part). The desktop UI
//! extends the same query with playback, frame-worker and UI timings (`ui-egui` `perf.rs`).

use serde_json::{Value, json};

use crate::Session;

/// Decoder / GOP-cache counters since the process started (they only grow: diff two readings to
/// measure an interval).
pub fn decode_json() -> Value {
    let g = assembly_codecs::gop_stats();
    let hw = assembly_codecs::hw::hw_stats();
    json!({
        "requests": g.hits + g.misses,
        "cacheHits": g.hits,
        "cacheMisses": g.misses,
        "cacheHitRate": g.hit_rate(),
        "seeks": g.seeks,
        "samplesDecoded": g.decoded,
        "samplesSkipped": g.skipped,
        "draftFrames": g.draft,
        "h264Threads": assembly_codecs::video::h264_threads(),
        "evicted": g.evicted,
        "decodeMs": g.decode_ns as f64 / 1e6,
        "decodeMsPerSample": g.decode_ms_per_sample(),
        "framesDecoded": g.frames,
        // thumbnails of a clip being played, decoded on its background decoder, and that
        // decoder's restarts at a keyframe (docs/perf-lanes/thumbdec.md)
        "background": g.background,
        "backgroundSeeks": g.background_seeks,
        // Settings ▸ Playback ▸ Hardware decoding: pictures from OS hardware decoders vs ours,
        // hardware decoders created, streams handed to software up front, mid-stream fallbacks.
        "hardware": {
            "enabled": assembly_codecs::hw::hardware_decoding(),
            "frames": hw.frames,
            "softwareFrames": g.frames.saturating_sub(hw.frames),
            "sessions": hw.sessions,
            "declined": hw.declined,
            "fallbacks": hw.fallbacks,
        },
    })
}

/// What the media side holds in memory right now (`perf.stats` `media`): sources and embedded graphics opened, their
/// processed-layer cache, the decoded-frame caches and decoders, idle recycled buffers, the LARP outline caches.
pub fn media_json(m: &crate::MediaPool) -> Value {
    let mb = |b: usize| b as f64 / 1e6;
    let layers = m.graphic_cache.stats();
    let pool = assembly_frame::pool::stats();
    json!({
        "openSources": m.open_sources(),
        "openGraphics": m.open_graphics(),
        "graphicLayerCache": {"entries": layers.entries, "MB": mb(layers.bytes)},
        "decodedFramesMB": mb(assembly_codecs::gop::cached_bytes()),
        "liveDecoders": assembly_codecs::gop::live_decoders(),
        "idleBuffersMB": mb(pool.idle_bytes),
        "outlineCacheEntries": crate::graphic_outline::cached_entries(),
    })
}

/// The engine's `perf.stats`.
pub fn stats(s: &Session) -> Value {
    let running = s.jobs.iter().filter(|j| j.result.lock().map(|r| r.is_none()).unwrap_or(false)).count();
    json!({
        "decode": decode_json(),
        "media": media_json(&s.media),
        "jobs": {"total": s.jobs.len(), "running": running},
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::Session;

    #[test]
    fn perf_stats_query_reports_decode_counters() {
        let mut s = Session::default();
        assert!(s.execute("perf.stats", json!({})).is_ok(), "available without a project");
        s.open_test_fixture().unwrap();
        let undo = s.history.undo.len();
        let v = s.execute("perf.stats", json!({})).unwrap();
        for k in [
            "requests",
            "cacheHitRate",
            "seeks",
            "samplesDecoded",
            "samplesSkipped",
            "draftFrames",
            "h264Threads",
            "decodeMs",
            "decodeMsPerSample",
            "framesDecoded",
            "background",
            "backgroundSeeks",
        ] {
            assert!(v["decode"][k].is_number(), "decode.{k} in {v}");
        }
        for k in ["frames", "softwareFrames", "sessions", "declined", "fallbacks"] {
            assert!(v["decode"]["hardware"][k].is_number(), "decode.hardware.{k} in {v}");
        }
        assert!(v["decode"]["hardware"]["enabled"].is_boolean());
        for k in ["openSources", "openGraphics", "decodedFramesMB", "liveDecoders", "idleBuffersMB", "outlineCacheEntries"] {
            assert!(v["media"][k].is_number(), "media.{k} in {v}");
        }
        assert!(v["media"]["graphicLayerCache"]["MB"].is_number());
        assert_eq!(v["jobs"]["running"], json!(0));
        assert_eq!(s.history.undo.len(), undo, "a query adds no undo step");
    }
}
