//! The media pool: one shared [`MediaSource`] per project item, created lazily from its
//! [`MediaRef`], plus the registry of container/codec openers.
//!
//! - Sources are cached per item **and per reference** (the file path, the offline flag), so a
//!   relink, Make Offline or their undo picks up the right file on the next frame.
//! - Media that can't be opened (missing, unreadable) or was made offline renders the offline
//!   slate ([`assembly_render::offline`]) instead of failing; the reason is kept for the UI.
//! - With proxies enabled ([`MediaPool::set_use_proxies`]) items with an attached proxy are read
//!   from it. Proxy frames are smaller; the source still reports the full-resolution size, and the
//!   compositor derives its pixel scale from the frame it gets, so effects and Motion render the
//!   same picture at lower resolution. Export asks for [`MediaPool::full_res_provider`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_media::generators::GeneratorSource;
use assembly_media::{FrameRequest, MediaError, MediaInfo, MediaSource, Opener, SharedSource};
use assembly_project::{ItemId, ItemKind, MediaClip, MediaRef, Project};
use assembly_render::offline::OfflineReason;

use crate::Services;

/// Why an item renders the offline slate, as last seen by the pool.
#[derive(Clone, Debug, PartialEq)]
pub struct OfflineStatus {
    pub reason: OfflineReason,
    pub path: String,
    pub error: String,
}

pub struct MediaPool {
    /// item → (reference key, source)
    sources: RwLock<HashMap<ItemId, (String, SharedSource)>>,
    graphics: RwLock<HashMap<ItemId, (assembly_project::PodcastGraphic, SharedSource)>>,
    proxies: RwLock<HashMap<ItemId, (String, SharedSource)>>,
    offline: RwLock<HashMap<ItemId, OfflineStatus>>,
    /// path -> the file opened once for every item that references it (one index, one set of
    /// decoders): a project with the same episode imported as 174 items opened (and indexed) the
    /// 37 GB file 174 times for the timeline's nested-sequence thumbnails. Per path, the lock
    /// that makes workers wanting the same file at once open it once.
    files: RwLock<HashMap<String, SharedSource>>,
    opening: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    use_proxies: AtomicBool,
    /// Processed-layer pixels of embedded graphics, shared across frames and edits. Keys hash
    /// each layer's evaluated content, so an edit or undo misses only the layers it changed.
    pub graphic_cache: Arc<assembly_motion_engine::render::LayerCache>,
    /// Openers tried before the built-in ones (MP4/MOV + codecs register here).
    pub openers: RwLock<Vec<Opener>>,
    /// A private pool's ([`MediaPool::private_pool`]) view of the pool it was made from: the
    /// shared source of an item whose file this pool cannot open (same reference, or inserted
    /// by hand).
    fallback: HashMap<ItemId, (String, SharedSource)>,
    /// A lane pool's ([`MediaPool::lane_pool`]) parent: embedded graphics open there, once.
    graphics_of: Option<Arc<MediaPool>>,
}

impl Default for MediaPool {
    /// A pool with the built-in container/codec openers registered.
    fn default() -> Self {
        Self {
            sources: RwLock::new(HashMap::new()),
            graphics: RwLock::new(HashMap::new()),
            proxies: RwLock::new(HashMap::new()),
            offline: RwLock::new(HashMap::new()),
            files: RwLock::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            use_proxies: AtomicBool::new(false),
            // ponytail: 512 MB budget (LRU; an eighth of the engine's memory budget on smaller machines)
            graphic_cache: Arc::new(assembly_motion_engine::render::LayerCache::new(assembly_media::memory::cache_bytes(512 << 20, 0.125))),
            openers: RwLock::new(default_openers()),
            fallback: HashMap::new(),
            graphics_of: None,
        }
    }
}

/// The container/codec openers, then design files (SVG, PDF, PSD: [`crate::design_stills`]).
pub fn default_openers() -> Vec<Opener> {
    let mut o = assembly_codecs::openers();
    o.push(crate::design_stills::opener);
    o
}

/// Cache key of a media clip's full-resolution reference ("" matches anything: generators and
/// sources inserted without a key).
pub fn media_key(m: &MediaClip) -> String {
    match &m.media {
        MediaRef::File { path } if m.offline => format!("offline:{path}"),
        MediaRef::File { path } => format!("file:{path}"),
        MediaRef::Generator(_) => String::new(),
    }
}

/// Open the image sequence that `first` (a numbered still) starts: its frames from that number to
/// the highest present one, played at `rate`. Frames are listed with [`Services::list_dir`], or
/// found by probing consecutive numbers (stopping after 100 missing in a row) when the host cannot
/// list directories.
pub fn open_image_sequence(first: &str, services: &dyn Services, rate: assembly_time::FrameRate, name: &str) -> Result<SharedSource, MediaError> {
    let frames = image_sequence_frames(first, services)?;
    let loader = match services.file_loader() {
        Some(l) => l,
        None => {
            // no lasting file access: read the (encoded) frames now
            let mut files = HashMap::new();
            for p in frames.iter().flatten() {
                if let Ok(b) = services.read_file(p) {
                    files.insert(p.clone(), Arc::<[u8]>::from(b));
                }
            }
            Arc::new(move |p: &str| files.get(p).map(|b| b.to_vec()).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, p.to_string())))
        }
    };
    Ok(Arc::new(assembly_media::sequence::ImageSequenceSource::new(name, frames, rate, loader)?))
}

/// The frames of the image sequence starting at `first` (see [`open_image_sequence`]).
pub fn image_sequence_frames(first: &str, services: &dyn Services) -> Result<Vec<Option<String>>, MediaError> {
    use assembly_media::sequence::{Numbered, sequence_frames};
    let n = Numbered::parse(first).ok_or_else(|| MediaError::Unsupported(format!("{first}: not a numbered still image")))?;
    let io = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound { MediaError::Offline(format!("{first}: {e}")) } else { MediaError::Io(format!("{first}: {e}")) }
    };
    services.file_size(first).map_err(io)?;
    match services.list_dir(n.dir.trim_end_matches(['/', '\\'])) {
        Some(list) => Ok(sequence_frames(&n, &list.map_err(io)?)),
        None => {
            let mut names = vec![n.file_name(n.number)];
            let mut misses = 0;
            let mut k = n.number + 1;
            while misses < 100 && names.len() < 1_000_000 {
                if services.file_size(&n.path(k)).is_ok() {
                    names.push(n.file_name(k));
                    misses = 0;
                } else {
                    misses += 1;
                }
                k += 1;
            }
            Ok(sequence_frames(&n, &names))
        }
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

impl MediaPool {
    /// Isolate Assistant preview cache membership while preserving reference keys.
    pub(crate) fn fork_for_assistant(&self) -> Self {
        Self {
            sources: RwLock::new(self.sources.read().unwrap_or_else(|e| e.into_inner()).clone()),
            graphics: RwLock::new(self.graphics.read().unwrap_or_else(|e| e.into_inner()).clone()),
            proxies: RwLock::new(self.proxies.read().unwrap_or_else(|e| e.into_inner()).clone()),
            offline: RwLock::new(self.offline.read().unwrap_or_else(|e| e.into_inner()).clone()),
            files: RwLock::new(self.files.read().unwrap_or_else(|e| e.into_inner()).clone()),
            opening: Mutex::new(HashMap::new()),
            use_proxies: AtomicBool::new(self.use_proxies()),
            graphic_cache: self.graphic_cache.clone(),
            openers: RwLock::new(self.openers.read().unwrap_or_else(|e| e.into_inner()).clone()),
            fallback: self.fallback.clone(),
            graphics_of: self.graphics_of.clone(),
        }
    }

    /// A pool of its own for one background job (export, render previews, analysis, waveforms):
    /// it opens each item's media again, with its own decoders, frame caches and audio state, so
    /// the job never seeks the decoders the monitors and playback read (a shared decoder sent
    /// back and forth between two positions re-decodes from a keyframe on every request:
    /// docs/perf-lanes/decoders.md). Its sources live as long as the pool (the job's providers
    /// hold it), and their decoders and frames count against the process-wide caps like any
    /// other. Proxies follow this pool's toggle. An item whose file it cannot open (a source
    /// inserted by hand, bytes the host handed over) reads the shared source.
    pub fn private_pool(&self) -> Arc<MediaPool> {
        Arc::new(self.private())
    }

    fn private(&self) -> MediaPool {
        let shared = self.sources.read().unwrap_or_else(|e| e.into_inner()).clone();
        Self {
            sources: RwLock::new(HashMap::new()),
            graphics: RwLock::new(self.graphics.read().unwrap_or_else(|e| e.into_inner()).clone()),
            proxies: RwLock::new(HashMap::new()),
            offline: RwLock::new(HashMap::new()),
            files: RwLock::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            use_proxies: AtomicBool::new(self.use_proxies()),
            graphic_cache: self.graphic_cache.clone(),
            openers: RwLock::new(self.openers.read().unwrap_or_else(|e| e.into_inner()).clone()),
            fallback: shared,
            graphics_of: None,
        }
    }

    /// A [`MediaPool::private_pool`] for one decoder lane of a job split over several (the picture checks): its own
    /// decoders, but embedded graphics resolve through this pool, so the lanes share one opened graphic instead of
    /// each decoding its motion project again (a long page's JSON is hundreds of MB).
    pub(crate) fn lane_pool(self: &Arc<Self>) -> Arc<MediaPool> {
        Arc::new(MediaPool { graphics_of: Some(self.clone()), ..self.private() })
    }

    pub fn register_opener(&self, o: Opener) {
        self.openers.write().unwrap_or_else(|e| e.into_inner()).push(o);
    }

    /// Cache a source for an item, valid whatever the item's reference (generators).
    pub fn insert(&self, item: ItemId, src: SharedSource) {
        self.sources.write().unwrap_or_else(|e| e.into_inner()).insert(item, (String::new(), src));
    }

    /// Cache a source opened from `path` for an item.
    pub fn insert_file(&self, item: ItemId, path: &str, src: SharedSource) {
        let src = self.online(item, path, src);
        self.sources.write().unwrap_or_else(|e| e.into_inner()).insert(item, (format!("file:{path}"), src));
    }

    /// A file source that opened: online, or (video format with no decoder here) its sound with
    /// the "unsupported format" slate for a picture, instead of black.
    fn online(&self, item: ItemId, path: &str, src: SharedSource) -> SharedSource {
        let Some(why) = src.video_unsupported() else {
            self.offline.write().unwrap_or_else(|e| e.into_inner()).remove(&item);
            return src;
        };
        log::warn!("unsupported video: {path}: {why}");
        self.set_offline(item, OfflineReason::Unsupported, path, &why);
        let slate = SlateSource::new(src.info().clone(), &file_name(path), OfflineReason::Unsupported);
        Arc::new(UnsupportedVideoSource { inner: src, slate })
    }

    pub fn remove(&self, item: ItemId) {
        self.graphics.write().unwrap_or_else(|e| e.into_inner()).remove(&item);
        if let Some((key, _)) = self.sources.write().unwrap_or_else(|e| e.into_inner()).remove(&item)
            && let Some(path) = key.strip_prefix("file:")
        {
            // reopened on next use (a relinked or refreshed file), for every item reading it
            self.files.write().unwrap_or_else(|e| e.into_inner()).remove(path);
        }
        self.proxies.write().unwrap_or_else(|e| e.into_inner()).remove(&item);
        self.offline.write().unwrap_or_else(|e| e.into_inner()).remove(&item);
    }

    /// Forget every opened source (files are re-read on next use).
    pub fn clear(&self) {
        self.graphic_cache.clear();
        crate::podcast_composition::clear_still_images();
        self.graphics.write().unwrap_or_else(|e| e.into_inner()).clear();
        self.sources.write().unwrap_or_else(|e| e.into_inner()).clear();
        self.files.write().unwrap_or_else(|e| e.into_inner()).clear();
        self.proxies.write().unwrap_or_else(|e| e.into_inner()).clear();
        self.offline.write().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn cached(&self, item: ItemId) -> Option<SharedSource> {
        self.sources.read().unwrap_or_else(|e| e.into_inner()).get(&item).map(|(_, s)| s.clone())
    }

    /// Sources opened so far (originals and proxies; `perf.stats`).
    pub fn open_sources(&self) -> usize {
        self.sources.read().unwrap_or_else(|e| e.into_inner()).len() + self.proxies.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Embedded graphics opened so far (each holds its composition and decoded footage; `perf.stats`).
    pub fn open_graphics(&self) -> usize {
        self.graphics.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The items whose embedded graphic is open.
    pub fn open_graphic_items(&self) -> Vec<ItemId> {
        self.graphics.read().unwrap_or_else(|e| e.into_inner()).keys().copied().collect()
    }

    /// The items whose source (original or proxy) is open.
    pub fn open_source_items(&self) -> Vec<ItemId> {
        let mut v: Vec<ItemId> = self.sources.read().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
        v.extend(self.proxies.read().unwrap_or_else(|e| e.into_inner()).keys().copied());
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Forget the opened sources (originals and proxies) of `items`, with their decoders and decoded-frame caches (an
    /// image sequence keeps up to 256 MB of frames): a later render opens them again. A file another item still reads
    /// stays open. Returns how many were open.
    pub fn drop_sources(&self, items: &[ItemId]) -> usize {
        let mut gone = Vec::new();
        {
            let mut sources = self.sources.write().unwrap_or_else(|e| e.into_inner());
            for i in items {
                if let Some(entry) = sources.remove(i) {
                    gone.push(entry);
                }
            }
            let mut files = self.files.write().unwrap_or_else(|e| e.into_inner());
            for (key, _) in &gone {
                if let Some(path) = key.strip_prefix("file:")
                    && !sources.values().any(|(k, _)| k == key)
                {
                    files.remove(path);
                }
            }
        }
        let mut proxies = self.proxies.write().unwrap_or_else(|e| e.into_inner());
        let proxied: Vec<_> = items.iter().filter_map(|i| proxies.remove(i)).collect();
        drop(proxies);
        // freed after the locks: a big cache takes a moment
        let n = gone.len().max(proxied.len());
        drop((gone, proxied));
        n
    }

    /// How many of `items` have their embedded graphic open.
    pub fn graphics_open_of(&self, items: &[ItemId]) -> usize {
        let g = self.graphics.read().unwrap_or_else(|e| e.into_inner());
        items.iter().filter(|i| g.contains_key(i)).count()
    }

    /// Forget the opened graphics of `items` (a display-only copy's transient items: LARP mode); a later render opens
    /// them again. Returns how many were open.
    pub fn drop_graphics(&self, items: &[ItemId]) -> usize {
        let open = |g: &HashMap<ItemId, _>| items.iter().any(|i| g.contains_key(i));
        if !open(&self.graphics.read().unwrap_or_else(|e| e.into_inner())) {
            return 0;
        }
        let mut g = self.graphics.write().unwrap_or_else(|e| e.into_inner());
        // dropped after the lock: a big page's footage takes a moment to free
        let gone: Vec<_> = items.iter().filter_map(|i| g.remove(i)).collect();
        drop(g);
        gone.len()
    }

    pub fn use_proxies(&self) -> bool {
        self.use_proxies.load(Ordering::Relaxed)
    }

    pub fn set_use_proxies(&self, on: bool) {
        self.use_proxies.store(on, Ordering::Relaxed);
    }

    /// Why an item last rendered offline (None = online or not opened yet).
    pub fn offline_status(&self, item: ItemId) -> Option<OfflineStatus> {
        self.offline.read().unwrap_or_else(|e| e.into_inner()).get(&item).cloned()
    }

    /// Open a file through the registered openers.
    pub fn open_bytes(&self, name: &str, bytes: Arc<[u8]>) -> Result<SharedSource, MediaError> {
        let openers = self.openers.read().unwrap_or_else(|e| e.into_inner()).clone();
        assembly_media::open_bytes(name, bytes, &openers)
    }

    /// Read and open a file through `services` (through its random-access reader when the host
    /// has one: containers then read only their index now and samples on demand).
    pub fn open_file(&self, path: &str, services: &dyn Services) -> Result<SharedSource, MediaError> {
        let io = |e: std::io::Error| if e.kind() == std::io::ErrorKind::NotFound { MediaError::Offline(e.to_string()) } else { MediaError::Io(e.to_string()) };
        if let Some(r) = services.reader(path) {
            let openers = self.openers.read().unwrap_or_else(|e| e.into_inner()).clone();
            return assembly_media::reader::open_reader(&file_name(path), r.map_err(io)?, &assembly_codecs::reader_openers(), &openers);
        }
        let bytes = services.read_file(path).map_err(io)?;
        self.open_bytes(&file_name(path), bytes.into())
    }

    /// [`Self::open_file`] once per path for all items of this pool (see `files`).
    fn open_shared(&self, path: &str, services: &dyn Services) -> Result<SharedSource, MediaError> {
        let cached = || self.files.read().unwrap_or_else(|e| e.into_inner()).get(path).cloned();
        if let Some(s) = cached() {
            return Ok(s);
        }
        let gate = self.opening.lock().unwrap_or_else(|e| e.into_inner()).entry(path.to_string()).or_default().clone();
        let _opening = gate.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = cached() {
            return Ok(s);
        }
        let s = self.open_file(path, services)?;
        self.files.write().unwrap_or_else(|e| e.into_inner()).insert(path.to_string(), s.clone());
        Ok(s)
    }

    /// Resolve (and cache) the source for a project item, using proxies when they are enabled.
    pub fn source_for(&self, p: &Project, item: ItemId, services: &dyn Services) -> Option<SharedSource> {
        self.resolve(p, item, services, self.use_proxies())
    }

    /// Resolve the full-resolution source for an item (never a proxy).
    pub fn full_res_source(&self, p: &Project, item: ItemId, services: &dyn Services) -> Option<SharedSource> {
        self.resolve(p, item, services, false)
    }

    /// A full-resolution source of `item` opened for the caller alone: its own decoder and frame
    /// cache, not the one the monitors and playback read (not cached in the pool). Background
    /// jobs that read through a clip (smart import's playback check, proxy transcodes) use it, so
    /// they never seek the playback decoder away from the playhead (docs/perf-lanes/bimodal.md).
    pub fn private_full_res_source(&self, p: &Project, item: ItemId, services: &dyn Services) -> Option<SharedSource> {
        self.private_pool().full_res_source(p, item, services)
    }

    /// [`Self::source_for`] opened for the caller alone (proxies when enabled), like
    /// [`Self::private_full_res_source`]: waveforms, scene detection, mask tracking.
    pub fn private_source(&self, p: &Project, item: ItemId, services: &dyn Services) -> Option<SharedSource> {
        self.private_pool().source_for(p, item, services)
    }

    fn resolve(&self, p: &Project, item: ItemId, services: &dyn Services, proxies: bool) -> Option<SharedSource> {
        let src = self.resolve_file(p, item, services, proxies)?;
        // Interpret Footage ▸ Assume this frame rate (PRJ-026): the media clock of the clip itself
        // or of the subclip's parent
        let mut id = item;
        for _ in 0..256 {
            match p.item(id).map(|i| &i.kind) {
                Some(ItemKind::Subclip { parent, .. }) => id = *parent,
                Some(ItemKind::Media(m)) if !p.podcast_graphics.contains_key(&id) => {
                    return Some(match (m.conform(), m.interpret.frame_rate) {
                        (Some((num, den)), Some(rate)) => Arc::new(ConformedSource::new(src, rate, num, den)),
                        _ => src,
                    });
                }
                _ => break,
            }
        }
        Some(src)
    }

    fn resolve_file(&self, p: &Project, mut item: ItemId, services: &dyn Services, proxies: bool) -> Option<SharedSource> {
        // A corrupt project can contain cyclic or arbitrarily deep subclip parent links.
        for _ in 0..256 {
            if let Some(graphic) = p.podcast_graphics.get(&item) {
                if let Some(parent) = &self.graphics_of {
                    return parent.resolve_file(p, item, services, proxies);
                }
                let cached = || {
                    let graphics = self.graphics.read().unwrap_or_else(|e| e.into_inner());
                    graphics.get(&item).filter(|(key, _)| key == graphic).map(|(_, source)| source.clone())
                };
                if let Some(source) = cached() {
                    return Some(source);
                }
                // One worker builds it while the others wait: an export's frame workers reaching a
                // graphic at once each decoded its whole motion project (50 MB of JSON per piece of
                // a long page) before.
                let gate = self.opening.lock().unwrap_or_else(|e| e.into_inner()).entry(format!("graphic:{}", item.0)).or_default().clone();
                let _building = gate.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(source) = cached() {
                    return Some(source);
                }
                let info = p.item(item)?.as_media()?.info.clone();
                let source: SharedSource = match crate::podcast_graphics::GraphicSource::new(graphic, info.clone(), self, services) {
                    Ok(source) => Arc::new(source),
                    Err(error) => {
                        self.set_offline(item, OfflineReason::Unreadable, "Embedded graphic", &error.to_string());
                        return Some(Arc::new(SlateSource::new(info, "Invalid embedded graphic", OfflineReason::Unreadable)));
                    }
                };
                self.graphics.write().unwrap_or_else(|e| e.into_inner()).insert(item, (graphic.clone(), source.clone()));
                self.offline.write().unwrap_or_else(|e| e.into_inner()).remove(&item);
                return Some(source);
            }
            let it = p.item(item)?;
            let m = match &it.kind {
                ItemKind::Media(m) => m,
                ItemKind::Subclip { parent, .. } => {
                    item = *parent;
                    continue;
                }
                _ => return None,
            };
            if proxies
                && !m.offline
                && let Some(MediaRef::File { path }) = &m.proxy
                && let Some(s) = self.proxy_source(item, path, m, services)
            {
                return Some(s);
            }
            let key = media_key(m);
            if let Some((k, s)) = self.sources.read().unwrap_or_else(|e| e.into_inner()).get(&item)
                && (k.is_empty() || *k == key)
            {
                return Some(s.clone());
            }
            let src: SharedSource = match &m.media {
                MediaRef::Generator(g) => {
                    let v = m.info.video.as_ref();
                    let (w, h, r) = v.map(|v| (v.width, v.height, v.frame_rate)).unwrap_or((1920, 1080, Default::default()));
                    Arc::new(GeneratorSource::new(g.clone(), w, h, r, m.info.duration).with_name(&it.name))
                }
                MediaRef::File { path } if m.offline => {
                    self.set_offline(item, OfflineReason::MadeOffline, path, "made offline");
                    Arc::new(SlateSource::new(m.info.clone(), &file_name(path), OfflineReason::MadeOffline))
                }
                MediaRef::File { path } => match if m.info.kind == assembly_media::MediaKind::ImageSequence {
                    open_image_sequence(path, services, m.info.frame_rate(), &it.name)
                } else {
                    self.open_shared(path, services)
                } {
                    Ok(s) => self.online(item, path, s),
                    Err(e) => match self.fallback.get(&item).filter(|(k, _)| k.is_empty() || *k == key) {
                        // a private pool that cannot open the file again (bytes the host handed
                        // over, a read in flight) reads the shared source
                        Some((_, shared)) => shared.clone(),
                        None if assembly_media::pending::is_set() => {
                            // the host is still fetching the file's bytes: show the slate for now, retry later
                            return Some(Arc::new(SlateSource::new(m.info.clone(), &file_name(path), OfflineReason::Missing)));
                        }
                        None => {
                            log::warn!("media offline: {path}: {e}");
                            let reason = if matches!(e, MediaError::Offline(_)) { OfflineReason::Missing } else { OfflineReason::Unreadable };
                            self.set_offline(item, reason, path, &e.to_string());
                            Arc::new(SlateSource::new(m.info.clone(), &file_name(path), reason))
                        }
                    },
                },
            };
            self.sources.write().unwrap_or_else(|e| e.into_inner()).insert(item, (key, src.clone()));
            return Some(src);
        }
        None
    }

    fn set_offline(&self, item: ItemId, reason: OfflineReason, path: &str, error: &str) {
        self.offline.write().unwrap_or_else(|e| e.into_inner()).insert(item, OfflineStatus { reason, path: path.to_string(), error: error.to_string() });
    }

    fn proxy_source(&self, item: ItemId, path: &str, m: &MediaClip, services: &dyn Services) -> Option<SharedSource> {
        let key = format!("proxy:{path}");
        if let Some((k, s)) = self.proxies.read().unwrap_or_else(|e| e.into_inner()).get(&item)
            && *k == key
        {
            return Some(s.clone());
        }
        match self.open_file(path, services) {
            Ok(s) => {
                let src: SharedSource = Arc::new(ProxySource { proxy: s, info: m.info.clone() });
                self.proxies.write().unwrap_or_else(|e| e.into_inner()).insert(item, (key, src.clone()));
                Some(src)
            }
            Err(e) => {
                // a missing proxy falls back to the full-resolution media
                log::warn!("proxy offline: {path}: {e}");
                None
            }
        }
    }

    /// A render-side provider bound to a project snapshot (proxies when enabled).
    pub fn provider(self: &Arc<Self>, project: Arc<Project>, services: Arc<dyn Services>) -> PoolProvider {
        PoolProvider { pool: self.clone(), project, services, full_res: false, proxies: false }
    }

    /// A provider that reads attached proxies whatever the proxy toggle says (Export ▸ Use
    /// Proxies); items without a proxy read their full-resolution media.
    pub fn proxy_provider(self: &Arc<Self>, project: Arc<Project>, services: Arc<dyn Services>) -> PoolProvider {
        PoolProvider { pool: self.clone(), project, services, full_res: false, proxies: true }
    }

    /// A provider that always reads full-resolution media (export).
    pub fn full_res_provider(self: &Arc<Self>, project: Arc<Project>, services: Arc<dyn Services>) -> PoolProvider {
        PoolProvider { pool: self.clone(), project, services, full_res: true, proxies: false }
    }
}

/// Implements [`assembly_render::SourceProvider`] over the pool for one project snapshot.
pub struct PoolProvider {
    pub pool: Arc<MediaPool>,
    pub project: Arc<Project>,
    pub services: Arc<dyn Services>,
    /// Ignore proxies (export always renders full resolution).
    pub full_res: bool,
    /// Always prefer attached proxies (Export ▸ Use Proxies).
    pub proxies: bool,
}

impl assembly_render::SourceProvider for PoolProvider {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        if self.proxies {
            self.pool.resolve(&self.project, item, &*self.services, true)
        } else if self.full_res {
            self.pool.full_res_source(&self.project, item, &*self.services)
        } else {
            self.pool.source_for(&self.project, item, &*self.services)
        }
    }
}

/// The offline slate as a media source: video frames are the slate at the requested scale of the
/// item's frame size; audio is silence.
pub struct SlateSource {
    info: MediaInfo,
    name: String,
    reason: OfflineReason,
    last: Mutex<Option<Arc<VideoFrame>>>,
}

impl SlateSource {
    pub fn new(info: MediaInfo, name: &str, reason: OfflineReason) -> Self {
        Self { info, name: name.to_string(), reason, last: Mutex::new(None) }
    }
    pub fn reason(&self) -> OfflineReason {
        self.reason
    }
}

impl MediaSource for SlateSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        let v = self.info.video.as_ref().ok_or(MediaError::NoStream("video"))?;
        let s = req.scale.clamp(1.0 / 64.0, 1.0);
        let (w, h) = (((v.width as f32 * s).round() as u32).max(2), ((v.height as f32 * s).round() as u32).max(2));
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = last.as_ref()
            && f.width == w
            && f.height == h
        {
            return Ok(Arc::new((**f).clone().with_pts(req.time)));
        }
        let px = assembly_render::offline::slate_rgba8(w as usize, h as usize, &self.name, self.reason);
        let f = Arc::new(VideoFrame::rgba8(w, h, px));
        *last = Some(f.clone());
        Ok(Arc::new((*f).clone().with_pts(req.time)))
    }
    fn audio(&self, _start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        Ok(AudioBuffer::silence(sample_rate, self.info.audio.as_ref().map_or(2, |a| a.channels as usize), frames))
    }
}

/// A file whose audio plays but whose video format has no decoder here: the picture is the
/// "unsupported format" slate.
struct UnsupportedVideoSource {
    inner: SharedSource,
    slate: SlateSource,
}

impl MediaSource for UnsupportedVideoSource {
    fn info(&self) -> &MediaInfo {
        self.inner.info()
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        self.slate.video_frame(req)
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        self.inner.audio(start, frames, sample_rate)
    }
}

/// Footage played at an interpreted frame rate: media time × `num / den` = file time. Video frames
/// and audio both follow the new clock (audio is resampled, so its pitch changes with the speed,
/// like a conformed tape); `info` reports the interpreted rate and duration.
pub struct ConformedSource {
    inner: SharedSource,
    info: MediaInfo,
    num: i64,
    den: i64,
}

impl ConformedSource {
    pub fn new(inner: SharedSource, rate: assembly_time::FrameRate, num: i64, den: i64) -> Self {
        let mut info = inner.info().clone();
        info.duration = assembly_project::scale_tick(info.duration, den, num);
        if let Some(v) = &mut info.video {
            v.frame_rate = rate;
        }
        Self { inner, info, num, den }
    }
}

impl MediaSource for ConformedSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        let f = self.inner.video_frame(FrameRequest { time: assembly_project::scale_tick(req.time, self.num, self.den), scale: req.scale })?;
        Ok(Arc::new((*f).clone().with_pts(req.time)))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        // ponytail: linear resampling; a windowed-sinc resampler if conformed audio sounds rough
        let k = self.num as f64 / self.den.max(1) as f64;
        let first = (start as f64 * k).floor();
        let want = ((frames as f64 * k).ceil() as usize).saturating_add(2).min(frames.saturating_mul(64).saturating_add(2));
        let src = self.inner.audio(first as i64, want, sample_rate)?;
        let channels = src
            .channels
            .iter()
            .map(|c| {
                (0..frames)
                    .map(|i| {
                        let x = (start as f64 + i as f64) * k - first;
                        let (j, w) = (x.floor().max(0.0) as usize, (x - x.floor()) as f32);
                        let a = c.get(j).copied().unwrap_or(0.0);
                        let b = c.get(j + 1).copied().unwrap_or(a);
                        a + (b - a) * w
                    })
                    .collect()
            })
            .collect();
        Ok(AudioBuffer { sample_rate, channels })
    }
}

/// A proxy standing in for its full-resolution media: reports the full-resolution info and hands
/// out the proxy's (smaller) frames. A proxy whose aspect ratio differs from the original is
/// resampled to the original's aspect so it lines up exactly.
pub struct ProxySource {
    pub proxy: SharedSource,
    pub info: MediaInfo,
}

impl MediaSource for ProxySource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        let full = self.info.video.as_ref().ok_or(MediaError::NoStream("video"))?;
        let pv = self.proxy.info().video.as_ref().map(|v| (v.width, v.height)).unwrap_or((full.width, full.height));
        // ask the proxy for the scale relative to its own size
        let k = (full.width as f32 / pv.0.max(1) as f32).max(1.0);
        let f = self.proxy.video_frame(FrameRequest { time: req.time, scale: (req.scale * k).min(1.0) })?;
        let want_h = (f.width as f64 * full.height as f64 / full.width.max(1) as f64).round() as u32;
        if want_h.abs_diff(f.height) <= 1 {
            return Ok(f);
        }
        // different aspect: resample (nearest) to the original's aspect at the proxy's width
        let src = f.to_rgba8();
        let (w, h) = (f.width as usize, want_h.max(1) as usize);
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let sy = ((y as f64 + 0.5) * f.height as f64 / h as f64) as usize;
            let row = &src[sy.min(f.height as usize - 1) * w * 4..][..w * 4];
            out[y * w * 4..(y + 1) * w * 4].copy_from_slice(row);
        }
        Ok(Arc::new(VideoFrame::rgba8(w as u32, h as u32, out).with_pts(f.pts)))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        self.proxy.audio(start, frames, sample_rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_media::Generator;
    use assembly_project::Label;
    use assembly_time::{FrameRate, Tick, TimeRange};

    fn fixture() -> (Project, MediaPool, ItemId) {
        let mut project = Project::new("Subclips");
        let generator = Generator::BlackVideo;
        let source = GeneratorSource::new(generator.clone(), 16, 16, FrameRate::FPS_24, FrameRate::FPS_24.tick_of(1));
        let media = project.add_item(
            "Original",
            Label::Iris,
            ItemKind::Media(MediaClip {
                media: MediaRef::Generator(generator),
                info: source.info().clone(),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        );
        let pool = MediaPool::default();
        pool.insert(media, Arc::new(source));
        (project, pool, media)
    }

    fn subclip(project: &mut Project, parent: ItemId) -> ItemId {
        project.add_item(
            "Alias",
            Label::Iris,
            ItemKind::Subclip { parent, range: TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(1)), restrict_trims: false },
            None,
        )
    }

    #[test]
    fn lane_pools_open_an_embedded_graphic_once_in_their_pool() {
        let mut s = crate::Session::default();
        s.execute("file.newSequence", serde_json::json!({"width": 64, "height": 36, "fps": 30})).unwrap();
        let spec = serde_json::json!({"root": "R", "comps": {"R": {"size": [64, 36], "fps": 30, "duration": 1, "layers": [
            {"name": "Bg", "solid": {"color": "#202030", "size": [64, 36]}}
        ]}}});
        let item = ItemId(s.execute("podcast.graphic.fromSpec", serde_json::json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        s.media.drop_graphics(&[item]);
        let (a, b) = (s.media.lane_pool(), s.media.lane_pool());
        let sa = a.source_for(&s.project, item, &*s.services).unwrap();
        let sb = b.source_for(&s.project, item, &*s.services).unwrap();
        assert!(Arc::ptr_eq(&sa, &sb), "both lanes read the one graphic");
        assert_eq!((s.media.open_graphics(), a.open_graphics(), b.open_graphics()), (1, 0, 0));
    }

    #[test]
    fn dropped_sources_and_graphics_are_forgotten_and_reopen_on_use() {
        let (project, pool, media) = fixture();
        assert_eq!(pool.open_source_items(), vec![media]);
        assert_eq!(pool.drop_sources(&[ItemId(999_999)]), 0, "an item never opened");
        assert_eq!(pool.drop_sources(&[media]), 1);
        assert!(pool.open_source_items().is_empty() && pool.cached(media).is_none());
        assert_eq!(pool.drop_graphics(&[media, ItemId(u64::MAX)]), 0, "no graphic open");
        assert_eq!(pool.open_graphics(), 0);
        // a generator reopens on the next use
        assert!(pool.source_for(&project, media, &crate::FsServices).is_some());
        assert_eq!(pool.open_source_items(), vec![media]);
    }

    #[test]
    fn subclip_cycles_and_missing_parent_do_not_resolve() {
        let (mut project, pool, media) = fixture();
        let self_parent = subclip(&mut project, media);
        if let ItemKind::Subclip { parent, .. } = &mut project.item_mut(self_parent).unwrap().kind {
            *parent = self_parent;
        }
        let first = subclip(&mut project, media);
        let second = subclip(&mut project, first);
        if let ItemKind::Subclip { parent, .. } = &mut project.item_mut(first).unwrap().kind {
            *parent = second;
        }
        let missing = subclip(&mut project, ItemId(u64::MAX));
        for item in [self_parent, first, second, missing] {
            assert!(pool.source_for(&project, item, &crate::FsServices).is_none());
            assert!(pool.full_res_source(&project, item, &crate::FsServices).is_none());
        }
    }

    /// Background jobs read through a source of their own (docs/perf-lanes/bimodal.md): not the
    /// shared one playback reads, and opening it leaves the pool's cache alone.
    #[test]
    fn private_full_res_source_is_not_the_shared_one() {
        let (project, pool, media) = fixture();
        let shared = pool.full_res_source(&project, media, &crate::FsServices).unwrap();
        let private = pool.private_full_res_source(&project, media, &crate::FsServices).unwrap();
        assert!(!Arc::ptr_eq(&shared, &private), "its own decoder and frame cache");
        assert_eq!(private.info().duration, shared.info().duration);
        assert!(Arc::ptr_eq(&pool.full_res_source(&project, media, &crate::FsServices).unwrap(), &shared), "the shared source stays cached");
    }

    /// Items of one file read one opened source (one index, one set of decoders); removing one
    /// (a relink) reopens the file for all of them.
    #[test]
    fn items_of_one_file_share_its_source() {
        let (mut project, pool, media) = fixture();
        let dir = crate::media_test_util::tmp_dir("shared-file");
        let mov = dir.join("a.mov");
        crate::media_test_util::make_movie(&mov, assembly_media::DemoScene::Aurora, 64, 36, 4);
        let file = MediaClip { media: MediaRef::File { path: mov.to_string_lossy().into_owned() }, ..project.item(media).unwrap().as_media().unwrap().clone() };
        let a = project.add_item("A", Label::Iris, ItemKind::Media(file.clone()), None);
        let b = project.add_item("B", Label::Iris, ItemKind::Media(file), None);
        let sa = pool.full_res_source(&project, a, &crate::FsServices).unwrap();
        assert!(Arc::ptr_eq(&sa, &pool.full_res_source(&project, b, &crate::FsServices).unwrap()));
        pool.remove(a);
        let again = pool.full_res_source(&project, a, &crate::FsServices).unwrap();
        assert!(!Arc::ptr_eq(&sa, &again), "reopened after remove");
    }

    /// A private pool (docs/perf-lanes/decoders.md) keeps its sources for the job, reopens files
    /// (never the playback decoder), and reads the shared source of a file it cannot open.
    #[test]
    fn private_pool_keeps_its_own_sources_and_falls_back_to_unopenable_ones() {
        let (mut project, pool, media) = fixture();
        let dir = crate::media_test_util::tmp_dir("private-pool");
        let mov = dir.join("a.mov");
        crate::media_test_util::make_movie(&mov, assembly_media::DemoScene::Aurora, 64, 36, 4);
        let file = MediaClip { media: MediaRef::File { path: mov.to_string_lossy().into_owned() }, ..project.item(media).unwrap().as_media().unwrap().clone() };
        let real = project.add_item("Real", Label::Iris, ItemKind::Media(file.clone()), None);
        let ghost =
            project.add_item("Ghost", Label::Iris, ItemKind::Media(MediaClip { media: MediaRef::File { path: "/no/such/file.mov".into() }, ..file }), None);
        let inserted: SharedSource = Arc::new(GeneratorSource::new(Generator::BlackVideo, 8, 8, FrameRate::FPS_24, FrameRate::FPS_24.tick_of(1)));
        pool.insert(ghost, inserted.clone());
        let shared = pool.full_res_source(&project, real, &crate::FsServices).unwrap();
        let private = pool.private_pool();
        let mine = private.full_res_source(&project, real, &crate::FsServices).unwrap();
        assert!(!Arc::ptr_eq(&mine, &shared), "the file is opened again");
        assert!(Arc::ptr_eq(&private.full_res_source(&project, real, &crate::FsServices).unwrap(), &mine), "and kept for the job");
        assert!(Arc::ptr_eq(&private.full_res_source(&project, ghost, &crate::FsServices).unwrap(), &inserted), "no file: the shared source");
        assert!(private.offline_status(ghost).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nested_subclips_resolve_original_and_respect_depth_limit() {
        let (mut project, pool, media) = fixture();
        let original = pool.source_for(&project, media, &crate::FsServices).unwrap();
        let direct = subclip(&mut project, media);
        let nested = subclip(&mut project, direct);
        let alias = pool.source_for(&project, nested, &crate::FsServices).unwrap();
        assert!(Arc::ptr_eq(&alias, &original));
        assert!(Arc::ptr_eq(&pool.full_res_source(&project, nested, &crate::FsServices).unwrap(), &original));

        let mut parent = media;
        for _ in 0..255 {
            parent = subclip(&mut project, parent);
        }
        assert!(pool.source_for(&project, parent, &crate::FsServices).is_some());
        let too_deep = subclip(&mut project, parent);
        assert!(pool.source_for(&project, too_deep, &crate::FsServices).is_none());
    }

    #[test]
    fn nested_subclips_keep_proxy_and_full_resolution_separate() {
        let (mut project, pool, media) = fixture();
        project.item_mut(media).unwrap().as_media_mut().unwrap().proxy = Some(MediaRef::File { path: "proxy.mov".into() });
        let proxy: SharedSource = Arc::new(GeneratorSource::new(Generator::BlackVideo, 8, 8, FrameRate::FPS_24, FrameRate::FPS_24.tick_of(1)));
        pool.proxies.write().unwrap().insert(media, ("proxy:proxy.mov".into(), proxy.clone()));
        let original = pool.full_res_source(&project, media, &crate::FsServices).unwrap();
        let direct = subclip(&mut project, media);
        let alias = subclip(&mut project, direct);

        pool.set_use_proxies(true);
        assert!(Arc::ptr_eq(&pool.source_for(&project, alias, &crate::FsServices).unwrap(), &proxy));
        assert!(Arc::ptr_eq(&pool.full_res_source(&project, alias, &crate::FsServices).unwrap(), &original));
    }

    /// PRJ-026: a conformed source plays its audio on the interpreted clock (2× here: output
    /// sample i is input sample 2i) and reports the interpreted rate and duration.
    #[test]
    fn conformed_source_resamples_audio_and_reports_the_new_clock() {
        let inner: SharedSource = Arc::new(GeneratorSource::new(Generator::BarsAndTone, 8, 8, FrameRate::FPS_24, FrameRate::FPS_24.tick_of(48)));
        let c = ConformedSource::new(inner.clone(), FrameRate::new(48, 1), 2, 1);
        assert_eq!(c.info().duration, FrameRate::FPS_24.tick_of(24));
        assert_eq!(c.info().frame_rate(), FrameRate::new(48, 1));
        let raw = inner.audio(2000, 400, 48000).unwrap();
        let out = c.audio(1000, 200, 48000).unwrap();
        assert_eq!(out.frames(), 200);
        for i in 0..200 {
            assert!((out.channels[0][i] - raw.channels[0][2 * i]).abs() < 1e-6, "sample {i}");
        }
        assert!(raw.channels[0].iter().any(|v| v.abs() > 0.01), "the tone is not silent");
    }
}
