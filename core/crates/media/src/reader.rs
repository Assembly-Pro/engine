//! Random-access byte readers: open media without loading the whole file.
//!
//! A [`ByteReader`] serves reads at any offset (a native file, a web `Blob` read in chunks, an
//! in-memory buffer). Container openers that only need the index and then single samples (MP4/MOV,
//! Matroska) open from a reader ([`ReaderOpener`]); WAV reads sample ranges on demand.
//! Formats decoded in one go (stills,
//! standalone compressed audio) fall back to reading the whole file through it.

use std::io;
use std::sync::Arc;

use crate::{MediaError, Opener, Result, SharedSource};

/// Random-access, read-only bytes.
pub trait ByteReader: Send + Sync {
    /// Total length in bytes.
    fn len(&self) -> u64;
    /// Fill `buf` entirely from `offset`; `UnexpectedEof` past the end. Asynchronous readers fail
    /// with `WouldBlock` (and set [`crate::pending`]) while the range is being fetched.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub type SharedReader = Arc<dyn ByteReader>;

fn eof() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "read past end of byte source")
}

/// An in-memory reader.
pub struct MemReader(pub Arc<[u8]>);

impl ByteReader for MemReader {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let a = usize::try_from(offset).map_err(|_| eof())?;
        let src = self.0.get(a..a.checked_add(buf.len()).ok_or_else(eof)?).ok_or_else(eof)?;
        buf.copy_from_slice(src);
        Ok(())
    }
}

/// Files [`FileReader`]s keep open at most, together (#67). Each open media source used to hold
/// its own descriptor, so a project with hundreds of sources hit the soft descriptor limit (256 on
/// macOS, 1024 on Linux) and the rest showed as failed or offline. Past this many, the least
/// recently read file is closed and its reader reopens it on demand.
#[cfg(any(unix, windows))]
pub const MAX_OPEN_FILES: usize = 128;

/// The open files of a set of [`FileReader`]s, least recently used first.
#[cfg(any(unix, windows))]
#[derive(Debug)]
pub(crate) struct FilePool {
    cap: usize,
    state: std::sync::Mutex<PoolState>,
}

#[cfg(any(unix, windows))]
#[derive(Debug, Default)]
struct PoolState {
    next_id: u64,
    open: std::collections::VecDeque<(u64, Arc<std::fs::File>)>,
}

#[cfg(any(unix, windows))]
impl FilePool {
    pub(crate) fn new(cap: usize) -> Self {
        Self { cap: cap.max(1), state: Default::default() }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn next_id(&self) -> u64 {
        let mut s = self.state();
        s.next_id = s.next_id.wrapping_add(1);
        s.next_id
    }

    /// The open file of reader `id`, now the most recently used.
    fn get(&self, id: u64) -> Option<Arc<std::fs::File>> {
        let mut s = self.state();
        let at = s.open.iter().position(|(i, _)| *i == id)?;
        let entry = s.open.remove(at)?;
        let file = entry.1.clone();
        s.open.push_back(entry);
        Some(file)
    }

    /// Keep `file` open for reader `id`, closing the least recently used files past the cap. A
    /// file another thread is reading from stays open until that read ends.
    fn insert(&self, id: u64, file: std::fs::File) -> Arc<std::fs::File> {
        let mut s = self.state();
        if let Some((_, open)) = s.open.iter().find(|(i, _)| *i == id) {
            return open.clone(); // another thread reopened it first
        }
        let file = Arc::new(file);
        s.open.push_back((id, file.clone()));
        while s.open.len() > self.cap {
            s.open.pop_front();
        }
        file
    }

    fn remove(&self, id: u64) {
        self.state().open.retain(|(i, _)| *i != id);
    }

    #[cfg(test)]
    fn open_count(&self) -> usize {
        self.state().open.len()
    }
}

#[cfg(any(unix, windows))]
static FILE_POOL: std::sync::LazyLock<Arc<FilePool>> = std::sync::LazyLock::new(|| Arc::new(FilePool::new(MAX_OPEN_FILES)));

/// A file on disk, read in place: only the requested ranges are read, so opening a clip costs its
/// index rather than its size. The file is kept open in a shared pool of at most
/// [`MAX_OPEN_FILES`] and reopened by path when the pool closed it.
#[cfg(any(unix, windows))]
#[derive(Debug)]
pub struct FileReader {
    path: std::path::PathBuf,
    len: u64,
    #[cfg(unix)]
    identity: (u64, u64),
    id: u64,
    pool: Arc<FilePool>,
}

#[cfg(any(unix, windows))]
impl FileReader {
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        Self::open_in(path, &FILE_POOL)
    }

    pub(crate) fn open_in(path: &std::path::Path, pool: &Arc<FilePool>) -> io::Result<Self> {
        // before opening: opening a FIFO waits for a writer, and a device never ends
        if !std::fs::metadata(path)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} is not a file", path.display())));
        }
        let file = std::fs::File::open(path)?;
        let m = file.metadata()?;
        if !m.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} is not a file", path.display())));
        }
        let id = pool.next_id();
        pool.insert(id, file);
        Ok(Self {
            path: path.to_path_buf(),
            len: m.len(),
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (m.dev(), m.ino())
            },
            id,
            pool: pool.clone(),
        })
    }

    /// The open file, reopened when the pool closed it. A file now shorter than when it was opened
    /// (replaced or truncated) is refused rather than read as the old one; a longer one (still
    /// being written) is read up to the opened length, as before. On Unix, a replacement file
    /// is also refused even when its length matches; its bytes do not belong to the parsed index.
    fn file(&self) -> io::Result<Arc<std::fs::File>> {
        if let Some(file) = self.pool.get(self.id) {
            return Ok(file);
        }
        let file = std::fs::File::open(&self.path)?;
        let m = file.metadata()?;
        if !m.is_file() || m.len() < self.len {
            return Err(io::Error::other(format!("{} changed since it was opened", self.path.display())));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (m.dev(), m.ino()) != self.identity {
                return Err(io::Error::other(format!("{} changed since it was opened", self.path.display())));
            }
        }
        Ok(self.pool.insert(self.id, file))
    }
}

#[cfg(any(unix, windows))]
impl Drop for FileReader {
    fn drop(&mut self) {
        self.pool.remove(self.id);
    }
}

#[cfg(any(unix, windows))]
impl ByteReader for FileReader {
    fn len(&self) -> u64 {
        self.len
    }
    /// Positional reads: threads decoding different parts of the file do not share a cursor.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset.checked_add(buf.len() as u64).is_none_or(|end| end > self.len) {
            return Err(eof());
        }
        let file = self.file()?;
        #[cfg(unix)]
        {
            std::os::unix::fs::FileExt::read_exact_at(&*file, buf, offset)
        }
        #[cfg(windows)]
        {
            let (mut done, mut at) = (0usize, offset);
            while let Some(rest) = buf.get_mut(done..).filter(|r| !r.is_empty()) {
                match std::os::windows::fs::FileExt::seek_read(&*file, rest, at) {
                    Ok(0) => return Err(eof()),
                    Ok(n) => {
                        done = done.saturating_add(n);
                        at = at.saturating_add(n as u64);
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }
    }
}

/// Read `len` bytes at `offset` (fewer at the end of the reader).
pub fn read_range(r: &dyn ByteReader, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    let n = (r.len().saturating_sub(offset)).min(len as u64) as usize;
    let mut v = vec![0u8; n];
    r.read_at(offset, &mut v)?;
    Ok(v)
}

/// Opens a container from a reader: `head` is the first bytes of the file (for sniffing).
/// Returns `None` when the format is not this opener's.
pub type ReaderOpener = fn(name: &str, head: &[u8], reader: &SharedReader) -> Option<Result<SharedSource>>;

/// Bytes sniffed by [`open_reader`].
pub const HEAD_LEN: usize = 64 * 1024;

/// Largest file [`open_reader`] reads whole (stills, design files and compressed audio files).
pub const MAX_WHOLE_READ: u64 = 4 << 30;
/// Largest file of no recognised format [`open_reader`] reads whole for the byte openers to try.
const MAX_UNKNOWN_READ: u64 = 256 << 20;

/// Open media from a reader: reader openers first; otherwise read the whole file and use the
/// byte openers (`extra`, then stills / WAV). Without reading the rest, a file over
/// [`MAX_WHOLE_READ`] is refused, and one over 256 MB that is neither sniffed as a still nor named
/// as a still or sound file (extension).
pub fn open_reader(name: &str, reader: SharedReader, reader_openers: &[ReaderOpener], extra: &[Opener]) -> Result<SharedSource> {
    let head = read_range(&*reader, 0, HEAD_LEN).map_err(|e| MediaError::Io(format!("{name}: {e}")))?;
    for o in reader_openers {
        if let Some(r) = o(name, &head, &reader) {
            return r;
        }
    }
    if crate::wav::sniff(&head) {
        return Ok(Arc::new(crate::wav::WavSource::open(name, reader)?));
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let known = crate::still::sniff(&head) || crate::STILL_EXTENSIONS.contains(&ext.as_str()) || crate::AUDIO_EXTENSIONS.contains(&ext.as_str());
    if !known && reader.len() > MAX_UNKNOWN_READ {
        return Err(MediaError::Unsupported(format!("{name}: unrecognised format")));
    }
    if reader.len() > MAX_WHOLE_READ {
        return Err(MediaError::Unsupported(format!(
            "{name}: file too large to open ({} MB; at most {} MB for this format)",
            reader.len() >> 20,
            MAX_WHOLE_READ >> 20
        )));
    }
    let all = read_range(&*reader, 0, usize::try_from(reader.len()).unwrap_or(usize::MAX)).map_err(|e| MediaError::Io(format!("{name}: {e}")))?;
    crate::open_bytes(name, all.into(), extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A multi-GB file of no known format was read whole into memory before it was refused.
    #[test]
    fn unknown_and_oversized_files_are_refused_without_reading_them() {
        struct Zeros(u64);
        impl ByteReader for Zeros {
            fn len(&self) -> u64 {
                self.0
            }
            fn read_at(&self, _offset: u64, buf: &mut [u8]) -> io::Result<()> {
                assert!(buf.len() <= HEAD_LEN, "read {} bytes at once", buf.len());
                buf.fill(0);
                Ok(())
            }
        }
        let open = |name: &str, len: u64| open_reader(name, Arc::new(Zeros(len)), &[], &[]).err().map(|e| e.to_string()).unwrap_or_default();
        for name in ["blob.bin", "clip.mp4"] {
            assert!(open(name, 3 << 30).contains("unrecognised format"), "{}", open(name, 3 << 30));
        }
        assert!(open("photo.png", 64 << 30).contains("too large"), "{}", open("photo.png", 64 << 30));
    }

    /// Opening a FIFO waited forever for a writer.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_not_a_media_file() {
        let dir = std::env::temp_dir().join(format!("assembly-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe.mp4");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        assert!(FileReader::open(&fifo).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mem_reader_reads_ranges_and_reports_eof() {
        let r = MemReader(Arc::from(&b"0123456789"[..]));
        let mut b = [0u8; 3];
        r.read_at(4, &mut b).unwrap();
        assert_eq!(&b, b"456");
        assert_eq!(r.read_at(8, &mut b).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(read_range(&r, 8, 100).unwrap(), b"89");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn file_reader_reads_ranges_in_place() {
        let dir = std::env::temp_dir().join(format!("assembly-file-reader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bytes.bin");
        std::fs::write(&path, b"0123456789").unwrap();
        let r = FileReader::open(&path).unwrap();
        assert_eq!(r.len(), 10);
        let mut b = [0u8; 3];
        r.read_at(4, &mut b).unwrap();
        assert_eq!(&b, b"456");
        // reads are positional: an earlier offset after a later one
        r.read_at(0, &mut b).unwrap();
        assert_eq!(&b, b"012");
        assert_eq!(r.read_at(8, &mut b).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(read_range(&r, 8, 100).unwrap(), b"89");
        std::fs::write(&path, b"0123456789extra").unwrap();
        assert_eq!(r.read_at(10, &mut b).unwrap_err().kind(), io::ErrorKind::UnexpectedEof, "growing files stay bounded by their opened length");
        assert!(FileReader::open(&dir).is_err(), "a directory is not a media file");
        assert_eq!(FileReader::open(&dir.join("missing")).unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// #67: more readers than the pool keeps open stay readable; past the cap the least recently
    /// read file is closed and reopened on demand, and a file truncated meanwhile is refused.
    #[cfg(any(unix, windows))]
    #[test]
    fn more_file_readers_than_the_pool_holds_stay_readable() {
        let dir = std::env::temp_dir().join(format!("assembly-file-pool-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pool = Arc::new(FilePool::new(2));
        let paths: Vec<_> = (0..5).map(|i| dir.join(format!("{i}.bin"))).collect();
        for (i, p) in paths.iter().enumerate() {
            std::fs::write(p, format!("file{i}-0123456789")).unwrap();
        }
        let readers: Vec<_> = paths.iter().map(|p| FileReader::open_in(p, &pool).unwrap()).collect();
        assert_eq!(pool.open_count(), 2);
        for _ in 0..2 {
            for (i, r) in readers.iter().enumerate() {
                let mut b = [0u8; 5];
                r.read_at(0, &mut b).unwrap();
                assert_eq!(b, *format!("file{i}").as_bytes());
                assert!(pool.open_count() <= 2);
            }
        }
        // reader 0 was closed by the later reads; its file is now shorter than when opened
        std::fs::write(&paths[0], b"short").unwrap();
        let mut b = [0u8; 5];
        assert!(readers[0].read_at(0, &mut b).is_err());
        drop(readers);
        assert_eq!(pool.open_count(), 0, "dropped readers close their files");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn evicted_reader_refuses_replaced_media() {
        let dir = std::env::temp_dir().join(format!("assembly-replaced-reader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.bin");
        let other = dir.join("other.bin");
        let replacement = dir.join("replacement.bin");
        std::fs::write(&other, b"other").unwrap();
        for contents in [b"NEW!".as_slice(), b"NEW!longer".as_slice()] {
            std::fs::write(&path, b"OLD!").unwrap();
            let pool = Arc::new(FilePool::new(1));
            let original = FileReader::open_in(&path, &pool).unwrap();
            let _other = FileReader::open_in(&other, &pool).unwrap();
            std::fs::write(&replacement, contents).unwrap();
            std::fs::rename(&replacement, &path).unwrap();
            let mut buf = [0; 4];
            let err = original.read_at(0, &mut buf).expect_err("replacement must not be read with the old media index");
            assert!(err.to_string().contains("changed since it was opened"));
            assert_eq!(buf, [0; 4]);
            let fresh = FileReader::open_in(&path, &pool).unwrap();
            fresh.read_at(0, &mut buf).unwrap();
            assert_eq!(&buf, b"NEW!");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn evicted_reader_preserves_same_file_growth_and_bounds() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("assembly-growing-reader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.bin");
        let other = dir.join("other.bin");
        std::fs::write(&path, b"OLD!").unwrap();
        std::fs::write(&other, b"other").unwrap();
        let pool = Arc::new(FilePool::new(1));
        let original = FileReader::open_in(&path, &pool).unwrap();
        let evictor = FileReader::open_in(&other, &pool).unwrap();
        let mut buf = [0; 4];
        original.read_at(0, &mut buf).unwrap();
        assert_eq!(&buf, b"OLD!");
        evictor.read_at(0, &mut buf).unwrap();
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"more").unwrap();
        original.read_at(0, &mut buf).unwrap();
        assert_eq!(&buf, b"OLD!");
        assert_eq!(original.len(), 4);
        assert_eq!(original.read_at(4, &mut [0]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Opening a long recording must not fetch its sample payload.
    #[test]
    fn wav_reads_only_requested_sample_ranges() {
        struct Counting(MemReader, std::sync::atomic::AtomicU64);
        impl ByteReader for Counting {
            fn len(&self) -> u64 {
                self.0.len()
            }
            fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
                self.1.fetch_add(buf.len() as u64, std::sync::atomic::Ordering::Relaxed);
                self.0.read_at(offset, buf)
            }
        }
        let samples: Vec<f32> = (0..480_000).map(|i| (i % 100) as f32 / 200.0).collect();
        let wav = crate::wav::write_wav16(&samples, 2, 48_000);
        let r = Arc::new(Counting(MemReader(wav.into()), Default::default()));
        let src = open_reader("stream.wav", r.clone(), &[], &[]).unwrap();
        let read = || r.1.load(std::sync::atomic::Ordering::Relaxed);
        let opened = read();
        assert!(opened <= HEAD_LEN as u64 + 64);
        let a = src.audio(48_007, 480, 48_000).unwrap();
        assert!(read() - opened <= 481 * 4);
        assert!((a.channels[0][3] - samples[(48_007 + 3) * 2]).abs() < 1e-4);
        let before = read();
        let a = src.audio(480_000, 16, 48_000).unwrap();
        assert!(a.channels[0].iter().all(|s| *s == 0.0));
        assert_eq!(read(), before);
        let zero = src.audio(0, 16, 0).unwrap();
        assert!(zero.channels[0].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn falls_back_to_byte_openers() {
        // a WAV is opened through the streaming path
        let wav = crate::wav::write_wav16(&[0.0, 0.5, -0.5, 0.25], 2, 48_000);
        let r: SharedReader = Arc::new(MemReader(wav.into()));
        let s = open_reader("a.wav", r, &[], &[]).unwrap();
        assert!(s.info().has_audio());
    }
}
