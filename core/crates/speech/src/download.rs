//! What transcription downloads on first use, and the downloader.
//!
//! - The model: NVIDIA Parakeet TDT 0.6B v3 (CC-BY-4.0), int8 ONNX export by istupakov. Two
//!   addresses serve the same bytes: our own copy ([`OURS`], a GitHub release of this project), then
//!   istupakov/parakeet-tdt-0.6b-v3-onnx on Hugging Face, pinned to one revision. The upstream
//!   revision 0.3.0 pinned (8f23f0c0) stopped resolving in 2026-12, and newer ones carry different
//!   files, so an address of ours comes first.
//! - ONNX Runtime 1.23.2 (MIT), the one platform library out of Microsoft's official NuGet
//!   package `Microsoft.ML.OnnxRuntime`. Only that file's bytes are fetched (an HTTP range
//!   request), then inflated. 1.23.2 is the newest release that still ships an Intel Mac build.
//!
//! Every file is checked against a pinned SHA-256 before it is moved into place, whichever address
//! it came from; a partial or wrong download never replaces a good file. A download that stops or
//! runs past the time one request may take goes on from where it was.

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

/// Our copy of the model files (a release of its own, so engine releases never move it).
pub const OURS: &str = "https://github.com/Assembly-Pro/engine/releases/download/speech-parakeet-v3-int8";
/// Another folder address to use instead of [`OURS`] (a company mirror, a test server). The
/// checksums stay the same.
const MIRROR_ENV: &str = "ASSEMBLY_SPEECH_MIRROR";

#[cfg(test)]
const HF: &str = "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/96a516af41686ac16739edcdf3f3292d8cab5789";
const NUGET: &str = "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.23.2/microsoft.ml.onnxruntime.1.23.2.nupkg";

/// One file to fetch.
#[derive(Clone, Copy, Debug)]
pub struct Asset {
    /// File name on disk.
    pub name: &'static str,
    /// Where its author publishes it (the model files are tried at our own copy first).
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
        url: concat!("https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/96a516af41686ac16739edcdf3f3292d8cab5789", "/encoder-model.int8.onnx"),
        size: 652_183_999,
        sha256: "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
        zipped: None,
    },
    Asset {
        name: "decoder_joint-model.int8.onnx",
        url: concat!(
            "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/96a516af41686ac16739edcdf3f3292d8cab5789",
            "/decoder_joint-model.int8.onnx"
        ),
        size: 18_202_004,
        sha256: "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
        zipped: None,
    },
    Asset {
        name: "nemo128.onnx",
        url: concat!("https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/96a516af41686ac16739edcdf3f3292d8cab5789", "/nemo128.onnx"),
        size: 139_764,
        sha256: "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
        zipped: None,
    },
    Asset {
        name: "vocab.txt",
        url: concat!("https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/96a516af41686ac16739edcdf3f3292d8cab5789", "/vocab.txt"),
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

/// The most one request may spend on its body (all of it: ureq does not restart this per read). A file
/// that needs longer is resumed ([`fetch_plain`]); a connection that went quiet is given up after it.
const BODY_SECONDS: u64 = 120;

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
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_recv_body(Some(Duration::from_secs(BODY_SECONDS)))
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
    let ours = std::env::var(MIRROR_ENV).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| OURS.into());
    let mut done = 0u64;
    // the address that worked last is asked first for the next file
    let mut first = 0;
    for (asset, dest) in &todo {
        let dir = dest.parent().ok_or_else(|| SpeechError::Download("bad model folder".into()))?;
        std::fs::create_dir_all(dir).map_err(|e| storage(dir, &e))?;
        let part = dest.with_extension("part");
        let r = fetch(&agent, asset, &sources(asset, &ours), &mut first, &part, &mut |n| progress(done + n, total));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        std::fs::rename(&part, dest).map_err(|e| storage(dest, &e))?;
        done += asset.zipped.map_or(asset.size, |(_, c)| c);
    }
    Ok(total)
}

fn storage(at: &Path, e: &std::io::Error) -> SpeechError {
    SpeechError::Storage(format!("{}: {e}", at.display()))
}

/// The addresses of `a`, in the order they are tried.
fn sources(a: &Asset, ours: &str) -> Vec<String> {
    if a.zipped.is_some() { vec![a.url.into()] } else { vec![format!("{}/{}", ours.trim().trim_end_matches('/'), a.name), a.url.into()] }
}

/// Fetch `a` into `part` from the first of `urls` that serves the right bytes, starting with number
/// `first` (left at the one that worked). `progress` gets the bytes of this file so far.
fn fetch(agent: &ureq::Agent, a: &Asset, urls: &[String], first: &mut usize, part: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), SpeechError> {
    let mut failed = Vec::new();
    for k in 0..urls.len() {
        let at = (*first + k) % urls.len();
        let Some(url) = urls.get(at) else { continue };
        let r = match a.zipped {
            None => fetch_plain(agent, a, url, part, progress),
            Some(z) => fetch_zipped(agent, a, url, z, part, progress),
        };
        match r {
            Ok(()) => {
                if urls.len() > 1 {
                    *first = at;
                }
                return Ok(());
            }
            Err(SpeechError::Download(e)) => failed.push(format!("{url}: {e}")),
            // cancelled, or nowhere to save it: another address does not help
            Err(e) => return Err(e),
        }
    }
    Err(SpeechError::Download(format!(
        "{} could not be fetched ({}). What to do: check the internet connection (a VPN, proxy or firewall can block these addresses) and run the \
         same command again; files already fetched are kept. Still failing: install the newest engine \
         (https://github.com/Assembly-Pro/engine/releases/latest), or bring your own transcript: `add <file> transcript=<captions.srt or words.json>`",
        a.name,
        failed.join("; ")
    )))
}

fn get(agent: &ureq::Agent, url: &str, range: Option<(u64, u64)>) -> Result<ureq::http::Response<ureq::Body>, SpeechError> {
    let mut req = agent.get(url);
    if let Some((a, b)) = range {
        req = req.header("Range", format!("bytes={a}-{b}"));
    }
    req.call().map_err(|e| SpeechError::Download(e.to_string()))
}

/// A request that brought less than this before it stopped is not worth going on with.
const WORTH_RESUMING: u64 = 1 << 20;

/// Fetch a whole file. One request may take [`BODY_SECONDS`]; a slow or dropped download goes on from
/// the bytes it has with a range request, as long as each one brings [`WORTH_RESUMING`] more.
fn fetch_plain(agent: &ureq::Agent, a: &Asset, url: &str, part: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), SpeechError> {
    let mut out = std::fs::File::create(part).map_err(|e| storage(part, &e))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = 0u64;
    loop {
        let from = got;
        let mut resp = get(agent, url, (from > 0).then(|| (from, a.size.saturating_sub(1))))?;
        if from > 0 && resp.status().as_u16() != 206 {
            return Err(SpeechError::Download(format!("stopped after {from} of {} bytes, and the server cannot resume", a.size)));
        }
        let mut body = resp.body_mut().with_config().limit((a.size - from).saturating_add(1)).reader();
        let stopped = loop {
            match body.read(&mut buf) {
                Ok(0) => break None,
                Ok(n) => {
                    let chunk = buf.get(..n).unwrap_or_default();
                    hash.update(chunk);
                    out.write_all(chunk).map_err(|e| storage(part, &e))?;
                    got += n as u64;
                    if !progress(got) {
                        return Err(SpeechError::Cancelled);
                    }
                    if got > a.size {
                        break None;
                    }
                }
                Err(e) => break Some(e.to_string()),
            }
        };
        if got >= a.size {
            break;
        }
        if got - from < WORTH_RESUMING {
            let why = stopped.map_or(String::new(), |e| format!(" ({e})"));
            return Err(SpeechError::Download(format!("stopped after {got} of {} bytes{why}", a.size)));
        }
    }
    out.flush().map_err(|e| storage(part, &e))?;
    check(a, got, &hash.finalize())
}

fn check(a: &Asset, got: u64, digest: &[u8]) -> Result<(), SpeechError> {
    if got != a.size {
        return Err(SpeechError::Download(format!("got {got} bytes, expected {}", a.size)));
    }
    if hex(digest) != a.sha256 {
        return Err(SpeechError::Download("checksum mismatch (the download was damaged or changed)".into()));
    }
    Ok(())
}

/// Fetch one deflated entry of a remote zip by its local header offset.
fn fetch_zipped(
    agent: &ureq::Agent,
    a: &Asset,
    url: &str,
    (offset, compressed): (u64, u64),
    part: &Path,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(), SpeechError> {
    let bad = |m: &str| SpeechError::Download(m.into());
    // local header (30 bytes) + name + extra field (each < 64 KiB) + the data
    let want = 30 + 2 * 65_535 + compressed;
    let mut resp = get(agent, url, Some((offset, offset + want - 1)))?;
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
    std::fs::write(part, &lib).map_err(|e| storage(part, &e))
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

    /// A server on this machine: `reply(path, range start)` gives (status, body, bytes really sent).
    fn serve(reply: impl Fn(&str, Option<usize>) -> (u16, Vec<u8>, usize) + Send + 'static) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut line, mut path, mut from) = (String::new(), String::new(), None);
                while r.read_line(&mut line).unwrap_or(0) > 2 {
                    if let Some(p) = line.strip_prefix("GET ") {
                        path = p.split(' ').next().unwrap().to_string();
                    }
                    if let Some(x) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        from = x.split('-').next().unwrap().parse().ok();
                    }
                    line.clear();
                }
                log.lock().unwrap().push(format!("{path} {from:?}"));
                let (status, body, sent) = reply(&path, from);
                let _ = write!(c, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = c.write_all(&body[..sent.min(body.len())]);
            }
        });
        (base, seen)
    }

    fn asset(body: &[u8]) -> Asset {
        let sha: &'static str = Box::leak(hex(&Sha256::digest(body)).into_boxed_str());
        Asset { name: "m.onnx", url: "", size: body.len() as u64, sha256: sha, zipped: None }
    }

    fn part(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("assembly-speech-{name}-{}.part", std::process::id()))
    }

    #[test]
    fn the_model_is_asked_of_our_copy_first_then_upstream() {
        for a in &MODEL {
            assert_eq!(sources(a, OURS), [format!("{OURS}/{}", a.name), a.url.to_string()]);
            assert_eq!(sources(a, "http://mirror.local/m/")[0], format!("http://mirror.local/m/{}", a.name));
        }
        assert!(runtime().is_none_or(|r| sources(&r, OURS) == [NUGET]));
    }

    #[test]
    fn a_missing_or_wrong_first_address_falls_back_and_the_checksum_holds_for_both() {
        let good = vec![7u8; 5000];
        let a = asset(&good);
        let p = part("fallback");
        for (status, body) in [(404, b"gone".to_vec()), (200, vec![8u8; 5000]), (200, vec![7u8; 4000]), (200, vec![8u8; 6000])] {
            let (ours, _) = serve(move |_, _| (status, body.clone(), usize::MAX));
            let g = good.clone();
            let (up, _) = serve(move |_, _| (200, g.clone(), usize::MAX));
            let mut first = 0;
            let mut last = 0;
            fetch(&agent(), &a, &[ours, up], &mut first, &p, &mut |n| {
                last = n;
                true
            })
            .unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), good);
            assert_eq!((first, last), (1, 5000), "the next file starts at the address that worked");
        }
        // the first address works: the second is never asked
        let g = good.clone();
        let (ours, _) = serve(move |_, _| (200, g.clone(), usize::MAX));
        let (up, seen) = serve(|_, _| (404, vec![], 0));
        fetch(&agent(), &a, &[ours, up], &mut 0, &p, &mut |_| true).unwrap();
        assert!(seen.lock().unwrap().is_empty());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn no_address_works_names_both_and_says_what_to_do() {
        let a = asset(&[7u8; 5000]);
        let p = part("none");
        let (ours, _) = serve(|_, _| (404, vec![], 0));
        let (up, _) = serve(|_, _| (200, vec![9u8; 5000], usize::MAX));
        let e = fetch(&agent(), &a, &[ours.clone(), up.clone()], &mut 0, &p, &mut |_| true).unwrap_err().to_string();
        for want in ["m.onnx", ours.as_str(), up.as_str(), "404", "checksum mismatch", "internet connection", "releases/latest", "transcript="] {
            assert!(e.contains(want), "{want}: {e}");
        }
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_dropped_download_goes_on_where_it_stopped() {
        let good: Vec<u8> = (0..3_500_000u32).map(|i| (i % 251) as u8).collect();
        let a = asset(&good);
        let p = part("resume");
        let g = good.clone();
        // every answer stops after 1.5 MB
        let (ours, seen) = serve(move |_, from| (if from.is_some() { 206 } else { 200 }, g[from.unwrap_or(0)..].to_vec(), 1_500_000));
        fetch(&agent(), &a, &[ours], &mut 0, &p, &mut |_| true).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), good);
        assert_eq!(*seen.lock().unwrap(), ["/ None", "/ Some(1500000)", "/ Some(3000000)"]);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn cancel_and_a_folder_that_cannot_be_written_do_not_try_the_next_address() {
        let a = asset(&[7u8; 5000]);
        let (ours, _) = serve(|_, _| (200, vec![7u8; 5000], usize::MAX));
        let (up, seen) = serve(|_, _| (200, vec![7u8; 5000], usize::MAX));
        let urls = [ours, up];
        let p = part("cancel");
        assert!(matches!(fetch(&agent(), &a, &urls, &mut 0, &p, &mut |_| false), Err(SpeechError::Cancelled)));
        let _ = std::fs::remove_file(&p);
        let e = fetch(&agent(), &a, &urls, &mut 0, &p.join("no-such-folder"), &mut |_| true).unwrap_err();
        assert!(matches!(e, SpeechError::Storage(_)), "{e}");
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn urls_are_pinned() {
        assert!(MODEL.iter().all(|a| a.url.starts_with(HF)));
        assert!(runtime().is_none_or(|r| r.url == NUGET));
    }
}
