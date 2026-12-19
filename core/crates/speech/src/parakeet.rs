//! The Parakeet ONNX pipeline: `nemo128.onnx` (128-band log-mel features) → encoder →
//! decoder+joint, one frame at a time ([`crate::decode::greedy`]).
//!
//! ONNX Runtime is not linked into the engine: it is a shared library downloaded next to the
//! model ([`crate::download`]) and loaded the first time a transcription runs. One runtime per
//! process; the sessions run on the CPU.

use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{DynValue, Tensor, TensorElementType, ValueType};

use crate::decode::{self, Vocab};
use crate::{SAMPLE_RATE, SpeechError, Word};

fn err(e: impl std::fmt::Display) -> SpeechError {
    SpeechError::Model(e.to_string())
}

static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

/// The process's ONNX Runtime, loaded from `lib` the first time.
fn environment(lib: &Path) -> Result<&'static Environment, SpeechError> {
    let env = ENV.get_or_init(|| {
        let b = ort::init_from(lib).map_err(|e| format!("cannot load ONNX Runtime from {}: {e}", lib.display()))?;
        b.with_name("assembly-speech").build().map_err(|e| e.to_string())
    });
    env.as_ref().map_err(|e| SpeechError::Model(e.clone()))
}

/// A loaded Parakeet model (about 1 GB of memory while alive).
pub struct Parakeet {
    pre: Session,
    encoder: Session,
    joint: Session,
    vocab: Vocab,
    /// Decoder state shapes (`input_states_1/2`), batch 1.
    state_shapes: [Vec<i64>; 2],
    /// Integer type the joint takes for `targets` / `target_length`.
    targets_i32: bool,
}

/// The model files inside the model folder.
pub const ENCODER: &str = "encoder-model.int8.onnx";
pub const JOINT: &str = "decoder_joint-model.int8.onnx";
pub const PREPROCESSOR: &str = "nemo128.onnx";
pub const VOCAB: &str = "vocab.txt";

fn session(env: &Environment, path: &Path) -> Result<Session, SpeechError> {
    Session::builder(env)
        .map_err(err)?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(err)?
        .commit_from_file(path)
        .map_err(|e| SpeechError::Model(format!("{}: {e}", path.display())))
}

fn input_type<'a>(s: &'a Session, name: &str) -> Option<&'a ValueType> {
    s.inputs().iter().find(|o| o.name() == name).map(|o| o.dtype())
}

impl Parakeet {
    /// Load from the model folder, with ONNX Runtime at `runtime_lib`.
    pub fn load(model_dir: &Path, runtime_lib: &Path) -> Result<Self, SpeechError> {
        for f in [ENCODER, JOINT, PREPROCESSOR, VOCAB] {
            if !model_dir.join(f).is_file() {
                return Err(SpeechError::NotInstalled(model_dir.join(f).display().to_string()));
            }
        }
        if !runtime_lib.is_file() {
            return Err(SpeechError::NotInstalled(runtime_lib.display().to_string()));
        }
        let env = environment(runtime_lib)?;
        let vocab_text = std::fs::read_to_string(model_dir.join(VOCAB)).map_err(err)?;
        let vocab = Vocab::parse(&vocab_text).map_err(SpeechError::Model)?;
        let pre = session(env, &model_dir.join(PREPROCESSOR))?;
        let encoder = session(env, &model_dir.join(ENCODER))?;
        let joint = session(env, &model_dir.join(JOINT))?;
        let shape = |name: &str| -> Result<Vec<i64>, SpeechError> {
            let Some(ValueType::Tensor { shape, .. }) = input_type(&joint, name) else {
                return Err(SpeechError::Model(format!("the decoder has no tensor input {name}")));
            };
            // [layers, batch, hidden]: batch is dynamic (-1); every other size must be known
            let dims: Vec<i64> = shape.iter().enumerate().map(|(i, d)| if i == 1 { 1 } else { *d }).collect();
            if dims.len() != 3 || dims.iter().any(|d| *d <= 0 || *d > 65_536) {
                return Err(SpeechError::Model(format!("unexpected decoder state shape {dims:?}")));
            }
            Ok(dims)
        };
        let state_shapes = [shape("input_states_1")?, shape("input_states_2")?];
        let targets_i32 = matches!(input_type(&joint, "targets"), Some(ValueType::Tensor { ty: TensorElementType::Int32, .. }));
        Ok(Self { pre, encoder, joint, vocab, state_shapes, targets_i32 })
    }

    /// Transcribe 16 kHz mono samples. Times are seconds from the first sample.
    pub fn transcribe(&mut self, audio: &[f32]) -> Result<Vec<Word>, SpeechError> {
        // under 0.1 s the encoder has no frame to work with
        if audio.len() < (SAMPLE_RATE / 10) as usize {
            return Ok(Vec::new());
        }
        // features
        let n = audio.len() as i64;
        let wav = Tensor::from_array(([1i64, n], audio.to_vec())).map_err(err)?;
        let wav_len = Tensor::from_array(([1i64], vec![n])).map_err(err)?;
        let (feats, feat_shape, feat_len) = {
            let out = self.pre.run(ort::inputs!["waveforms" => wav, "waveforms_lens" => wav_len]).map_err(err)?;
            let (shape, data) = out["features"].try_extract_tensor::<f32>().map_err(err)?;
            let (_, len) = out["features_lens"].try_extract_tensor::<i64>().map_err(err)?;
            (data.to_vec(), shape.to_vec(), len.first().copied().unwrap_or(0))
        };
        // encoder: outputs [1, dim, frames]
        let feats = Tensor::from_array((feat_shape, feats)).map_err(err)?;
        let feat_len = Tensor::from_array(([1i64], vec![feat_len])).map_err(err)?;
        let (enc, dim, frames) = {
            let out = self.encoder.run(ort::inputs!["audio_signal" => feats, "length" => feat_len]).map_err(err)?;
            let (shape, data) = out["outputs"].try_extract_tensor::<f32>().map_err(err)?;
            let (_, lens) = out["encoded_lengths"].try_extract_tensor::<i64>().map_err(err)?;
            let (dim, total) = match **shape {
                [_, d, t] => (usize::try_from(d).unwrap_or(0), usize::try_from(t).unwrap_or(0)),
                _ => return Err(SpeechError::Model(format!("unexpected encoder output shape {shape:?}"))),
            };
            let frames = lens.first().and_then(|l| usize::try_from(*l).ok()).unwrap_or(total).min(total);
            (data.to_vec(), dim, frames)
        };
        if dim == 0 || enc.len() < dim.saturating_mul(frames) {
            return Err(SpeechError::Model("the encoder returned too little data".into()));
        }
        let total = enc.len() / dim;
        let vocab = self.vocab.len();
        let blank = self.vocab.blank;
        let zeros = |s: &[i64]| vec![0.0f32; s.iter().product::<i64>().max(0) as usize];
        let mut state = (zeros(&self.state_shapes[0]), zeros(&self.state_shapes[1]));
        let mut pending = state.clone();
        let mut frame = vec![0.0f32; dim];
        let targets_i32 = self.targets_i32;
        let shapes = self.state_shapes.clone();
        let joint = &mut self.joint;
        let mut step = |t: usize, last: usize, commit: bool| -> Result<Vec<f32>, String> {
            if commit {
                std::mem::swap(&mut state, &mut pending);
            }
            for (d, slot) in frame.iter_mut().enumerate() {
                *slot = enc.get(d * total + t).copied().unwrap_or(0.0);
            }
            let e = Tensor::from_array(([1i64, dim as i64, 1], frame.clone())).map_err(|e| e.to_string())?;
            let (tg, tl): (DynValue, DynValue) = if targets_i32 {
                (
                    Tensor::from_array(([1i64, 1], vec![last as i32])).map_err(|e| e.to_string())?.into_dyn(),
                    Tensor::from_array(([1i64], vec![1i32])).map_err(|e| e.to_string())?.into_dyn(),
                )
            } else {
                (
                    Tensor::from_array(([1i64, 1], vec![last as i64])).map_err(|e| e.to_string())?.into_dyn(),
                    Tensor::from_array(([1i64], vec![1i64])).map_err(|e| e.to_string())?.into_dyn(),
                )
            };
            let s1 = Tensor::from_array((shapes[0].clone(), state.0.clone())).map_err(|e| e.to_string())?;
            let s2 = Tensor::from_array((shapes[1].clone(), state.1.clone())).map_err(|e| e.to_string())?;
            let out = joint
                .run(ort::inputs![
                    "encoder_outputs" => e,
                    "targets" => tg,
                    "target_length" => tl,
                    "input_states_1" => s1,
                    "input_states_2" => s2,
                ])
                .map_err(|e| e.to_string())?;
            let (_, logits) = out["outputs"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
            let (_, o1) = out["output_states_1"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
            let (_, o2) = out["output_states_2"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
            pending = (o1.to_vec(), o2.to_vec());
            Ok(logits.to_vec())
        };
        let tokens = decode::greedy(frames, vocab, blank, &mut step).map_err(SpeechError::Model)?;
        Ok(decode::words(&tokens, &self.vocab, 0.0))
    }
}

/// One loaded model shared by every transcription in the process (loading takes seconds).
static LOADED: Mutex<Option<(std::path::PathBuf, Parakeet)>> = Mutex::new(None);

/// Run `f` with the model from `model_dir` loaded (kept for the next call).
pub fn with_model<T>(model_dir: &Path, runtime_lib: &Path, f: impl FnOnce(&mut Parakeet) -> Result<T, SpeechError>) -> Result<T, SpeechError> {
    let mut g = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    if g.as_ref().is_none_or(|(d, _)| d != model_dir) {
        *g = None;
        *g = Some((model_dir.to_path_buf(), Parakeet::load(model_dir, runtime_lib)?));
    }
    match g.as_mut() {
        Some((_, m)) => f(m),
        None => Err(SpeechError::Model("the model did not load".into())),
    }
}
