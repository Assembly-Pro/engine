//! Built-in speech-to-text for the engine: NVIDIA Parakeet TDT 0.6B v3 (int8 ONNX export by
//! istupakov, CC-BY-4.0) on the CPU through ONNX Runtime.
//!
//! Nothing heavy ships inside the engine: the model (~640 MB) and the ONNX Runtime library
//! (~10 MB compressed, Microsoft's official build) download once, on first use, into the
//! engine's data folder ([`download`]), each checked against a pinned SHA-256. No Python.
//!
//! - [`decode`]: the TDT greedy search and token → word grouping (pure; unit-tested with a fake joint).
//! - [`chunks`]: how long audio is cut into overlapping windows and merged back (pure).
//! - [`resample`]: band-limited conversion to 16 kHz (pure).
//! - [`parakeet`]: the ONNX sessions (preprocessor, encoder, decoder+joint) and the full pipeline.
//! - [`download`]: the pinned file list, sizes, hashes and the downloader.

pub mod chunks;
pub mod decode;
#[cfg(not(target_arch = "wasm32"))]
pub mod download;
#[cfg(not(target_arch = "wasm32"))]
pub mod parakeet;
pub mod resample;

/// The model's input sample rate (mono).
pub const SAMPLE_RATE: u32 = 16_000;

/// One recognised word, times in seconds from the start of the audio passed in.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    /// The word as written, with attached punctuation (`"Hello,"`).
    pub text: String,
    pub start: f64,
    /// Just after the word (exclusive).
    pub end: f64,
    /// The lowest token probability in the word, 0..1.
    pub confidence: f32,
}

/// The id recorded as a transcript's `source`.
pub const MODEL_ID: &str = "parakeet-tdt-0.6b-v3-int8";

#[derive(Debug, thiserror::Error)]
pub enum SpeechError {
    #[error("the speech model is not downloaded yet ({0})")]
    NotInstalled(String),
    #[error("speech-to-text download failed: {0}")]
    Download(String),
    #[error("cannot save the speech model in {0} (it needs about 700 MB; ASSEMBLY_SPEECH_MODELS=<folder> keeps it elsewhere)")]
    Storage(String),
    #[error("speech-to-text failed: {0}")]
    Model(String),
    #[error("cancelled")]
    Cancelled,
}

/// Average the channels into one (the model hears mono).
pub fn downmix(channels: &[Vec<f32>]) -> Vec<f32> {
    match channels {
        [] => Vec::new(),
        [one] => one.clone(),
        _ => {
            let n = channels.iter().map(Vec::len).min().unwrap_or(0);
            let k = 1.0 / channels.len() as f32;
            (0..n).map(|i| channels.iter().map(|c| c[i]).sum::<f32>() * k).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn downmix_averages_channels() {
        assert_eq!(super::downmix(&[vec![1.0, 0.0], vec![0.0, 1.0, 5.0]]), vec![0.5, 0.5]);
        assert_eq!(super::downmix(&[vec![0.25]]), vec![0.25]);
        assert!(super::downmix(&[]).is_empty());
    }
}
