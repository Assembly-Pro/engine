//! Synthetic variable-frame-rate recordings for A/V sync tests (screen recorders, phones,
//! browser captures). ffmpeg writes frames at irregular times: jittered by -1..+1 ms, with
//! long static stretches where one frame is held for 3 s (a screen recorder writes nothing while
//! the screen doesn't change). Every frame carries its own presentation time in milliseconds as
//! 24 burned-in bits, so any decoded picture says exactly which frame it is. A 50 ms 1 kHz beep
//! and a white flash start every [`PERIOD`] seconds (file time), so A/V sync is measured
//! numerically: beep onset vs first flash frame.

/// Picture size of the fixtures.
pub const W: usize = 288;
pub const H: usize = 32;
/// A beep + flash starts every `PERIOD` seconds of file time.
pub const PERIOD: f64 = 5.0;

pub const H264_AAC: &[&str] = &["-c:v", "libx264", "-crf", "10", "-c:a", "aac", "-b:a", "128k"];
pub const VP9_OPUS: &[&str] = &["-c:v", "libvpx-vp9", "-crf", "20", "-b:v", "0", "-deadline", "realtime", "-cpu-used", "8", "-c:a", "libopus"];

/// One fixture recording.
#[derive(Clone, Debug)]
pub struct Recording<'a> {
    /// Seconds of video and of audio (each stream, before its delay).
    pub secs: u32,
    pub audio_rate: u32,
    /// Encoder and muxer arguments (`-c:v …`, `-movflags …`).
    pub codec: &'a [&'a str],
    /// The video / audio stream starts this many seconds into the file.
    pub video_delay: f64,
    pub audio_delay: f64,
    /// Where the burned-in clock starts (seconds): chapters of one recording continue it.
    pub clock_start: f64,
}

impl<'a> Recording<'a> {
    pub fn new(secs: u32, codec: &'a [&'a str]) -> Self {
        Self { secs, audio_rate: 48_000, codec, video_delay: 0.0, audio_delay: 0.0, clock_start: 0.0 }
    }
    /// The file's length: the later stream's end.
    pub fn duration(&self) -> f64 {
        self.secs as f64 + self.video_delay.max(self.audio_delay)
    }
    /// ffmpeg arguments, before the output path.
    pub fn args(&self) -> Vec<String> {
        let (s, c) = (self.secs, self.clock_start);
        // t / T: file time; c shifts the burned-in clock, flashes and beeps (they follow the clock).
        // Frames of a 120 fps grid: every one in the 100 ms flashes, one every 3 s in static
        // stretches (9 s of each 23), ~30% at random elsewhere.
        let vf = format!(
            "select='lt(mod(t+{c}\\,5)\\,0.1)+if(lt(mod(t+{c}\\,23)\\,9)\\,lt(mod(t+{c}\\,3)\\,0.004)\\,lt(random(0)\\,0.3))',settb=1/1000,\
setpts='PTS+if(gt(N\\,0)\\,floor(random(1)*3)-1\\,0)',\
geq=lum='if(lt(Y\\,16)\\,255*mod(floor(floor((T+{c})*1000+0.5)/pow(2\\,floor(X/12)))\\,2)\\,if(lt(mod(T+{c}\\,5)\\,0.1)\\,235\\,16))':cb=128:cr=128,format=yuv420p"
        );
        let a = self.audio_delay + c;
        let mut v: Vec<String> = vec![
            "-itsoffset".into(),
            format!("{}", self.video_delay),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("color=c=black:s={W}x{H}:r=120:d={s},format=gray"),
            "-itsoffset".into(),
            format!("{}", self.audio_delay),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("aevalsrc='if(lt(mod(t+{a}\\,5)\\,0.05)\\,0.5*sin(2*PI*1000*t)\\,0)':s={}:d={s}", self.audio_rate),
            "-vf".into(),
            vf,
            "-fps_mode".into(),
            "vfr".into(),
            "-enc_time_base:v".into(),
            "1/1000".into(),
            "-g".into(),
            "120".into(),
        ];
        v.extend(self.codec.iter().map(|s| s.to_string()));
        v
    }
}

/// (burned-in ms, flash) of a luma plane [`W`] wide.
pub fn read_luma(y: &[u8]) -> (i64, bool) {
    let ms = (0..24).filter(|b| y.get(8 * W + b * 12 + 6).is_some_and(|&v| v > 128)).map(|b| 1i64 << b).sum();
    (ms, y.get(24 * W + 5).is_some_and(|&v| v > 128))
}

/// (burned-in ms, flash) of an interleaved RGBA picture [`W`]×[`H`] (a rendered timeline frame).
pub fn read_rgba(rgba: &[u8], width: usize) -> (i64, bool) {
    let at = |x: usize, y: usize| rgba.get((y * width + x) * 4 + 1).is_some_and(|&g| g > 128);
    let ms = (0..24).filter(|b| at(b * 12 + 6, 8)).map(|b| 1i64 << b).sum();
    (ms, at(5, 24))
}

/// Onset (seconds) of each beep in `mono` at `rate`: the first sample above 0.05 within ±0.5 s
/// of each mark `first, first + PERIOD, …` before `secs`.
pub fn beep_onsets(mono: &[f32], rate: u32, first: f64, secs: f64) -> Vec<(f64, Option<f64>)> {
    let mut out = Vec::new();
    let mut mark = first;
    while mark + 0.2 < secs {
        let lo = ((mark - 0.5).max(0.0) * rate as f64) as usize;
        let hi = (((mark + 0.5) * rate as f64) as usize).min(mono.len());
        let at = mono.get(lo..hi).and_then(|w| w.iter().position(|v| v.abs() > 0.05)).map(|i| (lo + i) as f64 / rate as f64);
        out.push((mark, at));
        mark += PERIOD;
    }
    out
}

/// Presentation time (ms) of every video frame as ffprobe reads `file` (presentation order).
pub fn ffprobe_frame_ms(ffprobe: &std::path::Path, file: &std::path::Path) -> Vec<f64> {
    let o = std::process::Command::new(ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time", "-of", "csv=p=0"])
        .arg(file)
        .output()
        .expect("run ffprobe");
    assert!(o.status.success(), "ffprobe {}: {}", file.display(), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| l.trim().trim_end_matches(',').parse::<f64>().ok()).map(|s| s * 1000.0).collect()
}
