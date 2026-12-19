//! What transcription downloads on first use, and the downloader.
//!
//! - The model: istupakov/parakeet-tdt-0.6b-v3-onnx (int8) on Hugging Face, pinned to one
//!   revision. NVIDIA Parakeet TDT 0.6B v3, CC-BY-4.0.
//! - ONNX Runtime 1.23.2 (MIT), the one platform library out of Microsoft's official NuGet
//!   package `Microsoft.ML.OnnxRuntime`. Only that file's bytes are fetched (an HTTP range
//!   request), then inflated. 1.23.2 is the newest release that still ships an Intel Mac build.
//!
//! Every file is checked against a pinned SHA-256 before it is moved into place; a partial or
//! wrong download never replaces a good file.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::SpeechError;

/// The model folder under the models root.
pub const MODEL_DIR: &str = "parakeet-tdt-0.6b-v3-int8";
/// The runtime folder under the models root.
pub const RUNTIME_DIR: &str = "onnxruntime-1.23.2";

#[cfg(test)]
const HF: &str = "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce";
const NUGET: &str = "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.23.2/microsoft.ml.onnxruntime.1.23.2.nupkg";

/// One file to fetch.
#[derive(Clone, Copy, Debug)]
pub struct Asset {
    /// File name on disk.
    pub name: &'static str,
    pub url: &'static str,
    /// Bytes on disk.
    pub size: u64,
    pub sha256: &'static str,
    /// For a file inside a zip: (local header offset, compressed size). Deflate only.
    pub zipped: Option<(u64, u64)>,
}

/// The model files.
pub const MODEL: [Asset; 4] = [
    Asset {
        name: "encoder-model.int8.onnx",
        url: concat!("https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce", "/encoder-model.int8.onnx"),
        size: 652_183_999,
        sha256: "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
        zipped: None,
    },
    Asset {
        name: "decoder_joint-model.int8.onnx",
        url: concat!(
            "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce",
            "/decoder_joint-model.int8.onnx"
        ),
        size: 18_202_004,
        sha256: "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
        zipped: None,
    },
    Asset {
        name: "nemo128.onnx",
        url: concat!("https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce", "/nemo128.onnx"),
        size: 139_764,
        sha256: "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
        zipped: None,
    },
    Asset {
        name: "vocab.txt",
        url: concat!("https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce", "/vocab.txt"),
        size: 93_939,
        sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
        zipped: None,
    },
];

/// The ONNX Runtime library for this platform (None: no official build for it).
pub fn runtime() -> Option<Asset> {
    let rt = |name, size, sha256, offset, compressed| Some(Asset { name, url: NUGET, size, sha256, zipped: Some((offset, compressed)) });
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => {
            rt("libonnxruntime.dylib", 35_138_784, "d306d2bc768540766c7ed8a1e0ff05d2870c77a934ebeee4a7bafa1b732ef299", 90_930_931, 9_821_051)
        }
        ("macos", "x86_64") => {
            rt("libonnxruntime.dylib", 39_742_608, "8c9c78de65ea3786f987c0d980e9c1b13a3a5fbc6b3e2965ba05b450e6e4c054", 100_752_058, 11_498_106)
        }
        ("linux", "x86_64") => rt("libonnxruntime.so", 22_326_072, "13ab8084954fa4a47c777880180b90810d6020f021441395712b48a75b74c68b", 82_801_600, 8_127_488),
        ("linux", "aarch64") => rt("libonnxruntime.so", 18_693_384, "648ffa64fbe027ae27139109410900cf776a030dec2dbbac51053318cc44c286", 75_727_653, 7_071_758),
        ("windows", "x86_64") => rt("onnxruntime.dll", 14_186_016, "dec964ab1ee36cc9b0ae247d13b376627992fc57dec0454354017ab8fd84f1ea", 117_650_242, 5_378_414),
        ("windows", "aarch64") => rt("onnxruntime.dll", 14_868_512, "99a11bb077f723a81d100fd98099f332e4178bbb7025ac10fd40699a0b82c2f0", 112_250_238, 5_387_260),
        _ => None,
    }
}

/// Where everything lives under `root` (the engine's `<data dir>/models`).
pub struct Paths {
    pub model_dir: PathBuf,
    pub runtime_lib: PathBuf,
}

pub fn paths(root: &Path) -> Result<Paths, SpeechError> {
    let rt = runtime().ok_or_else(|| {
        SpeechError::Download(format!("no ONNX Runtime build for {} {}; import a transcript instead", std::env::consts::OS, std::env::consts::ARCH))
    })?;
    Ok(Paths { model_dir: root.join(MODEL_DIR), runtime_lib: root.join(RUNTIME_DIR).join(rt.name) })
}

/// The files still missing under `root`, with where each goes. A file of the right size counts
/// as present (hashes are checked when it is downloaded).
pub fn missing(root: &Path) -> Vec<(Asset, PathBuf)> {
    let mut all: Vec<(Asset, PathBuf)> = MODEL.iter().map(|a| (*a, root.join(MODEL_DIR).join(a.name))).collect();
    if let Some(rt) = runtime() {
        all.push((rt, root.join(RUNTIME_DIR).join(rt.name)));
    }
    all.into_iter().filter(|(a, p)| std::fs::metadata(p).map(|m| m.len()).ok() != Some(a.size)).collect()
}

/// Bytes [`missing`] would download (compressed size for the runtime).
pub fn download_size(missing: &[(Asset, PathBuf)]) -> u64 {
    missing.iter().map(|(a, _)| a.zipped.map_or(a.size, |(_, c)| c)).sum()
}

const USER_AGENT: &str = concat!("assembly-pro-engine/", env!("CARGO_PKG_VERSION"));

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(rustls_rustcrypto::provider()))
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .user_agent(USER_AGENT)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(120)))
        .build()
        .into()
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Download everything [`missing`] lists. `progress(done, total)` gets bytes over the whole
/// download; returning false cancels. Returns the bytes downloaded.
pub fn ensure(root: &Path, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<u64, SpeechError> {
    let todo = missing(root);
    let total = download_size(&todo);
    let agent = agent();
    let mut done = 0u64;
    for (asset, dest) in &todo {
        let dir = dest.parent().ok_or_else(|| SpeechError::Download("bad model folder".into()))?;
        std::fs::create_dir_all(dir).map_err(|e| SpeechError::Download(format!("{}: {e}", dir.display())))?;
        let part = dest.with_extension("part");
        let r = match asset.zipped {
            None => fetch_plain(&agent, asset, &part, &mut |n| {
                done += n;
                progress(done, total)
            }),
            Some(z) => fetch_zipped(&agent, asset, z, &part, &mut |n| {
                done += n;
                progress(done, total)
            }),
        };
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        std::fs::rename(&part, dest).map_err(|e| SpeechError::Download(format!("{}: {e}", dest.display())))?;
    }
    Ok(total)
}

fn get(agent: &ureq::Agent, url: &str, range: Option<(u64, u64)>) -> Result<ureq::http::Response<ureq::Body>, SpeechError> {
    let mut req = agent.get(url);
    if let Some((a, b)) = range {
        req = req.header("Range", format!("bytes={a}-{b}"));
    }
    req.call().map_err(|e| SpeechError::Download(format!("{url}: {e}")))
}

fn fetch_plain(agent: &ureq::Agent, a: &Asset, part: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), SpeechError> {
    let dl = |e: std::io::Error| SpeechError::Download(format!("{}: {e}", a.name));
    let mut resp = get(agent, a.url, None)?;
    let mut body = resp.body_mut().with_config().limit(a.size.saturating_add(1)).reader();
    let mut out = std::fs::File::create(part).map_err(dl)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = 0u64;
    loop {
        let n = body.read(&mut buf).map_err(dl)?;
        if n == 0 {
            break;
        }
        let chunk = buf.get(..n).unwrap_or_default();
        hash.update(chunk);
        out.write_all(chunk).map_err(dl)?;
        got += n as u64;
        if !progress(n as u64) {
            return Err(SpeechError::Cancelled);
        }
    }
    out.flush().map_err(dl)?;
    check(a, got, &hash.finalize())
}

fn check(a: &Asset, got: u64, digest: &[u8]) -> Result<(), SpeechError> {
    if got != a.size {
        return Err(SpeechError::Download(format!("{}: got {got} bytes, expected {}", a.name, a.size)));
    }
    if hex(digest) != a.sha256 {
        return Err(SpeechError::Download(format!("{}: checksum mismatch (the download was damaged or changed)", a.name)));
    }
    Ok(())
}

/// Fetch one deflated entry of a remote zip by its local header offset.
fn fetch_zipped(
    agent: &ureq::Agent,
    a: &Asset,
    (offset, compressed): (u64, u64),
    part: &Path,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(), SpeechError> {
    let bad = |m: &str| SpeechError::Download(format!("{}: {m}", a.name));
    // local header (30 bytes) + name + extra field (each < 64 KiB) + the data
    let want = 30 + 2 * 65_535 + compressed;
    let mut resp = get(agent, a.url, Some((offset, offset + want - 1)))?;
    if resp.status().as_u16() != 206 {
        return Err(bad("the server ignored the byte range"));
    }
    let mut raw = Vec::new();
    resp.body_mut().with_config().limit(want + 1).reader().read_to_end(&mut raw).map_err(|e| bad(&e.to_string()))?;
    let le16 = |i: usize| raw.get(i..i + 2).map(|b| u64::from(u16::from_le_bytes([b[0], b[1]])));
    if raw.get(..4) != Some(&[0x50, 0x4b, 0x03, 0x04][..]) || le16(8) != Some(8) {
        return Err(bad("not a deflated zip entry"));
    }
    let start = 30 + le16(26).unwrap_or(0) + le16(28).unwrap_or(0);
    let data = usize::try_from(start)
        .ok()
        .zip(usize::try_from(start + compressed).ok())
        .and_then(|(s, e)| raw.get(s..e))
        .ok_or_else(|| bad("the entry was cut short"))?;
    if !progress(compressed) {
        return Err(SpeechError::Cancelled);
    }
    let mut lib = Vec::with_capacity(usize::try_from(a.size).unwrap_or(0));
    flate2::read::DeflateDecoder::new(data).take(a.size + 1).read_to_end(&mut lib).map_err(|e| bad(&e.to_string()))?;
    check(a, lib.len() as u64, &Sha256::digest(&lib))?;
    std::fs::write(part, &lib).map_err(|e| bad(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_platform_has_a_runtime_and_sizes_add_up() {
        let rt = runtime();
        if cfg!(any(target_os = "macos", target_os = "windows", target_os = "linux")) {
            assert!(rt.is_some());
        }
        let dir = std::env::temp_dir().join(format!("assembly-speech-missing-{}", std::process::id()));
        let all = missing(&dir);
        assert_eq!(all.len(), 4 + usize::from(rt.is_some()));
        let mb = download_size(&all) / 1_000_000;
        assert!((660..700).contains(&mb), "about 670 MB the first time: {mb}");
        // a file of the right size counts as there
        let vocab = dir.join(MODEL_DIR).join("vocab.txt");
        std::fs::create_dir_all(vocab.parent().unwrap()).unwrap();
        std::fs::write(&vocab, vec![0u8; MODEL[3].size as usize]).unwrap();
        assert_eq!(missing(&dir).len(), all.len() - 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_rejects_wrong_size_and_hash() {
        let a = Asset { name: "x", url: "", size: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", zipped: None };
        assert!(check(&a, 3, &Sha256::digest(b"abc")).is_ok());
        assert!(check(&a, 3, &Sha256::digest(b"abd")).is_err());
        assert!(check(&a, 4, &Sha256::digest(b"abc")).is_err());
    }

    #[test]
    fn urls_are_pinned() {
        assert!(MODEL.iter().all(|a| a.url.starts_with(HF)));
        assert!(runtime().is_none_or(|r| r.url == NUGET));
    }
}
