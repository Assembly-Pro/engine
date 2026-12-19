//! Face rectangles from Apple's Vision framework (`VNDetectFaceRectanglesRequest`), the same local
//! detector the footage analysis uses for its face tags. Registered as `assembly_media::faces`'s
//! finder; caption placement keeps captions clear of the boxes.
//!
//! FFI module of this crate (docs/adr/0001-platform-ffi.md): every `unsafe` block has a `// SAFETY:`
//! comment; any failure gives no faces.

use objc2::msg_send;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_core_foundation::CGRect;
use objc2_core_graphics::{CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo, kCGColorSpaceSRGB};

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

/// Faces under this confidence are ignored.
const MIN_CONFIDENCE: f32 = 0.5;

/// Faces in a straight sRGB RGBA8 picture: `[x, y, w, h]` shares of the picture, top-left origin.
pub fn find_faces(rgba: &[u8], w: u32, h: u32) -> Vec<[f32; 4]> {
    let (wu, hu) = (w as usize, h as usize);
    if w == 0 || h == 0 || rgba.len() < wu * hu * 4 {
        return Vec::new();
    }
    autoreleasepool(|_| detect(rgba, wu, hu).unwrap_or_default())
}

fn detect(rgba: &[u8], w: usize, h: usize) -> Option<Vec<[f32; 4]>> {
    // a private copy: the bitmap context may write to its buffer
    let mut buf = rgba[..w * h * 4].to_vec();
    // SAFETY: reading an immutable framework constant.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: `buf` holds `h` rows of `w * 4` bytes and outlives the context and the image made from
    // it (both dropped before this function returns).
    let ctx = unsafe { CGBitmapContextCreate(buf.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&srgb), CGImageAlphaInfo::NoneSkipLast.0) }?;
    let image = CGBitmapContextCreateImage(Some(&ctx))?;
    let req_cls = AnyClass::get(c"VNDetectFaceRectanglesRequest")?;
    let handler_cls = AnyClass::get(c"VNImageRequestHandler")?;
    let (dict_cls, array_cls) = (AnyClass::get(c"NSDictionary")?, AnyClass::get(c"NSArray")?);
    // SAFETY: `+new` on NSObject subclasses returns a retained object (or nil, mapped to None).
    let request: Option<Retained<AnyObject>> = unsafe { msg_send![req_cls, new] };
    let request = request?;
    // SAFETY: as above.
    let options: Option<Retained<AnyObject>> = unsafe { msg_send![dict_cls, new] };
    let options = options?;
    // SAFETY: `+alloc` then `-initWithCGImage:options:` (a CGImage and an NSDictionary, both live for the call).
    let alloc: Allocated<AnyObject> = unsafe { msg_send![handler_cls, alloc] };
    // SAFETY: as above.
    let handler: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, initWithCGImage: &*image, options: &*options] };
    let handler = handler?;
    // SAFETY: `+arrayWithObject:` takes a live object and returns an autoreleased array (retained here).
    let requests: Option<Retained<AnyObject>> = unsafe { msg_send![array_cls, arrayWithObject: &*request] };
    let requests = requests?;
    // SAFETY: `-performRequests:error:` takes an NSArray of requests; a null error pointer is allowed.
    let ok: Bool = unsafe { msg_send![&*handler, performRequests: &*requests, error: std::ptr::null_mut::<*mut AnyObject>()] };
    drop(handler);
    drop(image);
    drop(ctx);
    if !ok.as_bool() {
        return None;
    }
    // SAFETY: `-results` is an NSArray of VNFaceObservation (or nil).
    let results: Option<Retained<AnyObject>> = unsafe { msg_send![&*request, results] };
    let results = results?;
    // SAFETY: `-count` on an NSArray.
    let n: usize = unsafe { msg_send![&*results, count] };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        // SAFETY: `i < count`; the element is retained for the loop body.
        let obs: Retained<AnyObject> = unsafe { msg_send![&*results, objectAtIndex: i] };
        // SAFETY: VNFaceObservation (VNDetectedObjectObservation) answers `-confidence` (float) and
        // `-boundingBox` (CGRect, normalised, bottom-left origin).
        let (conf, r): (f32, CGRect) = unsafe { (msg_send![&*obs, confidence], msg_send![&*obs, boundingBox]) };
        if conf < MIN_CONFIDENCE || !(r.size.width > 0.0 && r.size.height > 0.0) {
            continue;
        }
        let (x, y, bw, bh) = (r.origin.x as f32, (1.0 - r.origin.y - r.size.height) as f32, r.size.width as f32, r.size.height as f32);
        out.push([x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), bw.min(1.0), bh.min(1.0)]);
    }
    Some(out)
}

// ---------------------------------------------------------------- subjects (`subject.*` commands, 2026-11-27)

/// A CGImage made from an RGBA8 picture, with the pixels it was drawn from (dropped after the image and context).
struct Picture {
    image: objc2_core_foundation::CFRetained<objc2_core_graphics::CGImage>,
    _ctx: objc2_core_foundation::CFRetained<objc2_core_graphics::CGContext>,
    _buf: Vec<u8>,
}

fn picture(rgba: &[u8], w: usize, h: usize) -> Option<Picture> {
    if w == 0 || h == 0 || rgba.len() < w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    let mut buf = rgba.get(..w * h * 4)?.to_vec();
    // SAFETY: reading an immutable framework constant.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: `buf` holds `h` rows of `w * 4` bytes; it moves into the returned Picture (a heap buffer, so the
    // pointer stays valid) and is dropped after the context and the image.
    let ctx = unsafe { CGBitmapContextCreate(buf.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&srgb), CGImageAlphaInfo::NoneSkipLast.0) }?;
    let image = CGBitmapContextCreateImage(Some(&ctx))?;
    Some(Picture { image, _ctx: ctx, _buf: buf })
}

fn new_object(cls: &AnyClass) -> Option<Retained<AnyObject>> {
    // SAFETY: `+new` on an NSObject subclass returns a retained object (or nil, mapped to None).
    unsafe { msg_send![cls, new] }
}

fn ns_array(items: &[&AnyObject]) -> Option<Retained<AnyObject>> {
    let cls = AnyClass::get(c"NSMutableArray")?;
    let arr = new_object(cls)?;
    for it in items {
        // SAFETY: `-addObject:` on an NSMutableArray with a live, non-nil object.
        let () = unsafe { msg_send![&*arr, addObject: *it] };
    }
    Some(arr)
}

fn count(arr: &AnyObject) -> usize {
    // SAFETY: `-count` on an NSArray.
    unsafe { msg_send![arr, count] }
}

fn at(arr: &AnyObject, i: usize) -> Option<Retained<AnyObject>> {
    if i >= count(arr) {
        return None;
    }
    // SAFETY: `i < count`; the element is retained for the caller.
    unsafe { msg_send![arr, objectAtIndex: i] }
}

/// `-boundingBox` (normalised, bottom-left origin) and `-confidence` of a VNDetectedObjectObservation, as a top-left
/// `[x, y, w, h]` share box.
fn observed(obs: &AnyObject) -> ([f32; 4], f32) {
    // SAFETY: every observation read here is a VNDetectedObjectObservation (faces, humans, tracked objects, salient
    // rectangles, recognised animals), which answers `-boundingBox` (CGRect) and `-confidence` (float).
    let (r, conf): (CGRect, f32) = unsafe { (msg_send![obs, boundingBox], msg_send![obs, confidence]) };
    ([r.origin.x as f32, (1.0 - r.origin.y - r.size.height) as f32, r.size.width as f32, r.size.height as f32], conf)
}

fn usable(r: &[f32; 4]) -> bool {
    r.iter().all(|v| v.is_finite()) && r[2] > 0.0 && r[3] > 0.0
}

fn bottom_left(r: [f32; 4]) -> CGRect {
    let [x, y, w, h] = r.map(|v| v.clamp(0.0, 1.0) as f64);
    CGRect::new(objc2_core_foundation::CGPoint::new(x, 1.0 - y - h), objc2_core_foundation::CGSize::new(w, h))
}

fn results(req: &AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: `-results` on a VNRequest is an NSArray of observations (or nil).
    unsafe { msg_send![req, results] }
}

/// People, faces, salient objects and cats / dogs in a straight sRGB RGBA8 picture (Apple Vision, on this Mac).
pub fn find_subjects(rgba: &[u8], w: u32, h: u32, look: assembly_media::subjects::Look) -> Vec<assembly_media::subjects::Found> {
    autoreleasepool(|_| find_inner(rgba, w as usize, h as usize, look).unwrap_or_default())
}

fn find_inner(rgba: &[u8], w: usize, h: usize, look: assembly_media::subjects::Look) -> Option<Vec<assembly_media::subjects::Found>> {
    use assembly_media::subjects::{Found, Look};
    let pic = picture(rgba, w, h)?;
    let humans = new_object(AnyClass::get(c"VNDetectHumanRectanglesRequest")?)?;
    // SAFETY: `-setUpperBodyOnly:` (BOOL) on VNDetectHumanRectanglesRequest (macOS 12+): whole people, not only torsos.
    let () = unsafe { msg_send![&*humans, setUpperBodyOnly: Bool::NO] };
    let mut reqs: Vec<(&'static str, Retained<AnyObject>)> = vec![("person", humans)];
    if look == Look::All {
        for (kind, cls) in
            [("face", c"VNDetectFaceRectanglesRequest"), ("object", c"VNGenerateObjectnessBasedSaliencyImageRequest"), ("animal", c"VNRecognizeAnimalsRequest")]
        {
            if let Some(r) = AnyClass::get(cls).and_then(new_object) {
                reqs.push((kind, r));
            }
        }
    }
    let list: Vec<&AnyObject> = reqs.iter().map(|(_, r)| &**r).collect();
    let requests = ns_array(&list)?;
    let options = new_object(AnyClass::get(c"NSDictionary")?)?;
    let handler_cls = AnyClass::get(c"VNImageRequestHandler")?;
    // SAFETY: `+alloc` then `-initWithCGImage:options:` (a CGImage and an NSDictionary, both live for the call).
    let alloc: Allocated<AnyObject> = unsafe { msg_send![handler_cls, alloc] };
    // SAFETY: as above.
    let handler: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, initWithCGImage: &*pic.image, options: &*options] };
    let handler = handler?;
    // SAFETY: `-performRequests:error:` takes an NSArray of requests; a null error pointer is allowed.
    let ok: Bool = unsafe { msg_send![&*handler, performRequests: &*requests, error: std::ptr::null_mut::<*mut AnyObject>()] };
    drop(handler);
    if !ok.as_bool() {
        return None;
    }
    let mut out = Vec::new();
    for (kind, req) in &reqs {
        let Some(res) = results(req) else { continue };
        for i in 0..count(&res) {
            let Some(obs) = at(&res, i) else { continue };
            match *kind {
                "object" => {
                    // a VNSaliencyImageObservation: its `-salientObjects` are rectangle observations
                    // SAFETY: `-salientObjects` on VNSaliencyImageObservation is an NSArray (or nil).
                    let objs: Option<Retained<AnyObject>> = unsafe { msg_send![&*obs, salientObjects] };
                    let Some(objs) = objs else { continue };
                    for j in 0..count(&objs) {
                        let Some(o) = at(&objs, j) else { continue };
                        let (rect, confidence) = observed(&o);
                        if usable(&rect) {
                            out.push(Found { kind: "object", rect, confidence });
                        }
                    }
                }
                "animal" => {
                    // SAFETY: `-labels` on VNRecognizedObjectObservation is an NSArray of VNClassificationObservation.
                    let labels: Option<Retained<AnyObject>> = unsafe { msg_send![&*obs, labels] };
                    let label = labels.and_then(|l| at(&l, 0)).and_then(|c| {
                        // SAFETY: `-identifier` on VNClassificationObservation is an NSString; `-UTF8String` gives a
                        // NUL-terminated buffer that lives as long as the string (read at once, inside the pool).
                        let id: Option<Retained<AnyObject>> = unsafe { msg_send![&*c, identifier] };
                        let id = id?;
                        // SAFETY: as above.
                        let p: *const std::ffi::c_char = unsafe { msg_send![&*id, UTF8String] };
                        // SAFETY: a non-null `UTF8String` result is a valid C string (see above).
                        (!p.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().to_lowercase())
                    });
                    let kind = match label.as_deref() {
                        Some("cat") => "cat",
                        Some("dog") => "dog",
                        _ => continue,
                    };
                    let (rect, confidence) = observed(&obs);
                    if usable(&rect) {
                        out.push(Found { kind, rect, confidence });
                    }
                }
                _ => {
                    let (rect, confidence) = observed(&obs);
                    if usable(&rect) && confidence >= 0.3 {
                        out.push(Found { kind, rect, confidence });
                    }
                }
            }
        }
    }
    Some(out)
}

/// Apple Vision's object tracker (VNTrackObjectRequest through a VNSequenceRequestHandler) on one subject.
struct VisionFollower {
    handler: Retained<AnyObject>,
    obs: Retained<AnyObject>,
}

// SAFETY: the follower's Vision objects are only used by the one thread that owns the follower at a time (a tracking
// job hands it from the command to its own thread, never shares it); Vision request handlers may be used from any
// thread, one at a time.
unsafe impl Send for VisionFollower {}

fn observation(rect: [f32; 4]) -> Option<Retained<AnyObject>> {
    let cls = AnyClass::get(c"VNDetectedObjectObservation")?;
    // SAFETY: `+observationWithBoundingBox:` takes a normalised CGRect and returns an autoreleased observation.
    unsafe { msg_send![cls, observationWithBoundingBox: bottom_left(rect)] }
}

/// A Vision follower starting from `rect` (registered as `assembly_media::subjects`'s follower maker).
pub fn new_follower(rect: [f32; 4]) -> Option<Box<dyn assembly_media::subjects::Follower>> {
    if !usable(&rect) {
        return None;
    }
    autoreleasepool(|_| {
        let handler = new_object(AnyClass::get(c"VNSequenceRequestHandler")?)?;
        let obs = observation(rect)?;
        Some(Box::new(VisionFollower { handler, obs }) as Box<dyn assembly_media::subjects::Follower>)
    })
}

impl assembly_media::subjects::Follower for VisionFollower {
    fn follow(&mut self, rgba: &[u8], w: u32, h: u32) -> Option<([f32; 4], f32)> {
        autoreleasepool(|_| {
            let pic = picture(rgba, w as usize, h as usize)?;
            let cls = AnyClass::get(c"VNTrackObjectRequest")?;
            // SAFETY: `+alloc` then `-initWithDetectedObjectObservation:` with a live observation.
            let alloc: Allocated<AnyObject> = unsafe { msg_send![cls, alloc] };
            // SAFETY: as above.
            let req: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, initWithDetectedObjectObservation: &*self.obs] };
            let req = req?;
            // SAFETY: `-setTrackingLevel:` takes a VNRequestTrackingLevel (NSUInteger; 0 = accurate).
            let () = unsafe { msg_send![&*req, setTrackingLevel: 0usize] };
            let requests = ns_array(&[&*req])?;
            // SAFETY: `-performRequests:onCGImage:error:` on VNSequenceRequestHandler with an NSArray of requests and a
            // live CGImage; a null error pointer is allowed.
            let ok: Bool =
                unsafe { msg_send![&*self.handler, performRequests: &*requests, onCGImage: &*pic.image, error: std::ptr::null_mut::<*mut AnyObject>()] };
            if !ok.as_bool() {
                return None;
            }
            let obs = results(&req).and_then(|r| at(&r, 0))?;
            let (rect, conf) = observed(&obs);
            if !usable(&rect) {
                return None;
            }
            self.obs = obs;
            Some((rect, conf))
        })
    }

    fn restart(&mut self, rect: [f32; 4]) {
        // a new observation starts a new tracker inside the handler, and a handler runs only a few at once: start a
        // fresh handler too, so the old tracker is released
        let fresh = autoreleasepool(|_| Some((AnyClass::get(c"VNSequenceRequestHandler").and_then(new_object)?, observation(rect)?)));
        if let Some((h, o)) = fresh {
            self.handler = h;
            self.obs = o;
        }
    }
}

// ---------------------------------------------------------------- cut-outs (`media.cutout`, 2026-12-03)

/// A one-channel pixel buffer (8-bit, half or float) read into `w`x`h` alpha bytes, scaled bilinearly; None for another
/// format or an empty buffer.
fn mask_bytes(pb: &objc2_core_video::CVPixelBuffer, w: usize, h: usize) -> Option<Vec<u8>> {
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_OneComponent8,
        kCVPixelFormatType_OneComponent16Half, kCVPixelFormatType_OneComponent32Float,
    };
    let (mw, mh, stride, fmt) = (CVPixelBufferGetWidth(pb), CVPixelBufferGetHeight(pb), CVPixelBufferGetBytesPerRow(pb), CVPixelBufferGetPixelFormatType(pb));
    let bpp = match fmt {
        f if f == kCVPixelFormatType_OneComponent8 => 1,
        f if f == kCVPixelFormatType_OneComponent16Half => 2,
        f if f == kCVPixelFormatType_OneComponent32Float => 4,
        _ => return None,
    };
    if mw == 0 || mh == 0 || w == 0 || h == 0 || stride < mw.checked_mul(bpp)? {
        return None;
    }
    // SAFETY: `pb` is a live pixel buffer (held by its observation for this call); unlocked below.
    if unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return None;
    }
    let base = CVPixelBufferGetBaseAddress(pb) as *const u8;
    let src: Option<Vec<f32>> = (!base.is_null()).then(|| {
        // SAFETY: a locked, non-planar buffer has `height` rows of `bytesPerRow` bytes at its base address.
        let bytes = unsafe { std::slice::from_raw_parts(base, stride * mh) };
        let mut v = Vec::with_capacity(mw * mh);
        for y in 0..mh {
            let row = &bytes[y * stride..y * stride + mw * bpp];
            match bpp {
                1 => v.extend(row.iter().map(|b| f32::from(*b) / 255.0)),
                2 => v.extend(row.chunks_exact(2).map(|c| half_to_f32(u16::from_ne_bytes([c[0], c[1]])))),
                _ => v.extend(row.chunks_exact(4).map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))),
            }
        }
        v
    });
    // SAFETY: unlocking the lock taken above.
    unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
    let src = src?;
    // bilinear, pixel centres aligned
    let (sx, sy) = (mw as f32 / w as f32, mh as f32 / h as f32);
    let at = |x: usize, y: usize| src.get(y.min(mh - 1) * mw + x.min(mw - 1)).copied().unwrap_or(0.0);
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let fy = ((y as f32 + 0.5) * sy - 0.5).max(0.0);
        let (y0, ty) = (fy as usize, fy.fract());
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * sx - 0.5).max(0.0);
            let (x0, tx) = (fx as usize, fx.fract());
            let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
            let bot = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
            out.push(((top * (1.0 - ty) + bot * ty).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    Some(out)
}

fn half_to_f32(h: u16) -> f32 {
    let (sign, exp, frac) = ((h >> 15) & 1, (h >> 10) & 0x1f, h & 0x3ff);
    let v = match exp {
        0 => f32::from(frac) * 2f32.powi(-24),
        31 => f32::INFINITY,
        e => (1.0 + f32::from(frac) / 1024.0) * 2f32.powi(i32::from(e) - 15),
    };
    if sign == 1 { -v } else { v }
}

/// Boxes (`[x, y, w, h]` shares) of the labels 1..=n in an instance label buffer (8-bit, 0 = background).
fn label_boxes(pb: &objc2_core_video::CVPixelBuffer, n: usize) -> Vec<[f32; 4]> {
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_OneComponent8,
    };
    let (mw, mh, stride) = (CVPixelBufferGetWidth(pb), CVPixelBufferGetHeight(pb), CVPixelBufferGetBytesPerRow(pb));
    if n == 0 || n > 255 || mw == 0 || mh == 0 || stride < mw || CVPixelBufferGetPixelFormatType(pb) != kCVPixelFormatType_OneComponent8 {
        return Vec::new();
    }
    // SAFETY: a live pixel buffer (held by its observation); unlocked below.
    if unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return Vec::new();
    }
    let base = CVPixelBufferGetBaseAddress(pb) as *const u8;
    let mut b = vec![(usize::MAX, usize::MAX, 0usize, 0usize); n];
    if !base.is_null() {
        // SAFETY: a locked, non-planar buffer has `height` rows of `bytesPerRow` bytes at its base address.
        let bytes = unsafe { std::slice::from_raw_parts(base, stride * mh) };
        for y in 0..mh {
            for (x, l) in bytes[y * stride..y * stride + mw].iter().enumerate() {
                if let Some(e) = (*l as usize).checked_sub(1).and_then(|i| b.get_mut(i)) {
                    *e = (e.0.min(x), e.1.min(y), e.2.max(x + 1), e.3.max(y + 1));
                }
            }
        }
    }
    // SAFETY: unlocking the lock taken above.
    unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
    let (fw, fh) = (mw as f32, mh as f32);
    b.into_iter()
        .map(
            |(x0, y0, x1, y1)| {
                if x1 > x0 && x0 != usize::MAX { [x0 as f32 / fw, y0 as f32 / fh, (x1 - x0) as f32 / fw, (y1 - y0) as f32 / fh] } else { [0.0; 4] }
            },
        )
        .collect()
}

/// A subject mask from Apple Vision (registered as `assembly_media::cutout`'s maker): person segmentation
/// (VNGeneratePersonSegmentationRequest, accurate for stills, balanced for clips) or the foreground instance mask
/// (VNGenerateForegroundInstanceMaskRequest, macOS 14+). Built into the system: nothing downloaded.
pub fn cutout_mask(rgba: &[u8], w: u32, h: u32, kind: assembly_media::cutout::Kind, keep: &[usize]) -> Option<assembly_media::cutout::Mask> {
    autoreleasepool(|_| cutout_inner(rgba, w as usize, h as usize, kind, keep))
}

fn cutout_inner(rgba: &[u8], w: usize, h: usize, kind: assembly_media::cutout::Kind, keep: &[usize]) -> Option<assembly_media::cutout::Mask> {
    use assembly_media::cutout::{Kind, Mask};
    use objc2_core_video::CVPixelBuffer;
    let pic = picture(rgba, w, h)?;
    let person = kind != Kind::Foreground;
    let req = new_object(AnyClass::get(if person { c"VNGeneratePersonSegmentationRequest" } else { c"VNGenerateForegroundInstanceMaskRequest" })?)?;
    if person {
        // SAFETY: `-setQualityLevel:` takes a VNGeneratePersonSegmentationRequestQualityLevel (NSUInteger: 0 accurate,
        // 1 balanced); `-setOutputPixelFormat:` an OSType.
        let () = unsafe { msg_send![&*req, setQualityLevel: if kind == Kind::Person { 0usize } else { 1usize }] };
        // SAFETY: as above.
        let () = unsafe { msg_send![&*req, setOutputPixelFormat: objc2_core_video::kCVPixelFormatType_OneComponent8] };
    }
    let requests = ns_array(&[&*req])?;
    let options = new_object(AnyClass::get(c"NSDictionary")?)?;
    // SAFETY: `+alloc` then `-initWithCGImage:options:` (a CGImage and an NSDictionary, both live for the call).
    let alloc: Allocated<AnyObject> = unsafe { msg_send![AnyClass::get(c"VNImageRequestHandler")?, alloc] };
    // SAFETY: as above.
    let handler: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, initWithCGImage: &*pic.image, options: &*options] };
    let handler = handler?;
    // SAFETY: `-performRequests:error:` takes an NSArray of requests; a null error pointer is allowed.
    let ok: Bool = unsafe { msg_send![&*handler, performRequests: &*requests, error: std::ptr::null_mut::<*mut AnyObject>()] };
    if !ok.as_bool() {
        return None;
    }
    let obs = results(&req).and_then(|r| at(&r, 0))?;
    if person {
        // SAFETY: `-pixelBuffer` on VNPixelBufferObservation: a CVPixelBufferRef owned by the observation (live while
        // `obs` is).
        let pb: *mut CVPixelBuffer = unsafe { msg_send![&*obs, pixelBuffer] };
        // SAFETY: non-null and owned by `obs`, which outlives this borrow.
        let pb = unsafe { pb.as_ref() }?;
        let alpha = mask_bytes(pb, w, h)?;
        return Some(Mask { alpha, things: Vec::new() });
    }
    // SAFETY: `-allInstances` on VNInstanceMaskObservation is an NSIndexSet of the instance labels (1...n).
    let all: Option<Retained<AnyObject>> = unsafe { msg_send![&*obs, allInstances] };
    let all = all?;
    let n: usize = count(&all);
    if n == 0 {
        return None;
    }
    // SAFETY: `-instanceMask` is a CVPixelBufferRef of labels owned by the observation.
    let labels: *mut CVPixelBuffer = unsafe { msg_send![&*obs, instanceMask] };
    // SAFETY: non-null and owned by `obs`.
    let things = unsafe { labels.as_ref() }.map(|l| label_boxes(l, n)).unwrap_or_default();
    let set = new_object(AnyClass::get(c"NSMutableIndexSet")?)?;
    for i in (1..=n).filter(|i| keep.is_empty() || keep.contains(i)) {
        // SAFETY: `-addIndex:` (NSUInteger) on an NSMutableIndexSet.
        let () = unsafe { msg_send![&*set, addIndex: i] };
    }
    if count(&set) == 0 {
        return None;
    }
    // SAFETY: `-generateScaledMaskForImageForInstances:fromRequestHandler:error:` takes an NSIndexSet and the handler
    // that ran the request; returns a CVPixelBufferRef (one-component float, the picture's size) or NULL; a null error
    // pointer is allowed. The buffer is autoreleased: read inside this pool.
    let pb: *mut CVPixelBuffer = unsafe {
        msg_send![&*obs, generateScaledMaskForImageForInstances: &*set, fromRequestHandler: &*handler, error: std::ptr::null_mut::<*mut AnyObject>()]
    };
    // SAFETY: non-null and alive until the surrounding autorelease pool drains.
    let pb = unsafe { pb.as_ref() }?;
    let alpha = mask_bytes(pb, w, h)?;
    Some(Mask { alpha, things })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_picture_has_no_faces() {
        let (w, h) = (64u32, 64u32);
        let px = vec![128u8; (w * h * 4) as usize];
        assert!(find_faces(&px, w, h).is_empty());
        assert!(find_faces(&px, 0, 0).is_empty());
    }

    #[test]
    fn a_flat_picture_has_no_people_and_a_follower_keeps_a_box() {
        let (w, h) = (64u32, 64u32);
        let px = vec![128u8; (w * h * 4) as usize];
        let found = find_subjects(&px, w, h, assembly_media::subjects::Look::People);
        assert!(found.is_empty(), "{found:?}");
        assert!(find_subjects(&px, 0, 0, assembly_media::subjects::Look::All).is_empty());
        assert!(new_follower([0.0, 0.0, 0.0, 0.0]).is_none());
        if let Some(mut f) = new_follower([0.25, 0.25, 0.5, 0.5]) {
            // a flat frame may lose the box; it must not crash
            let _ = f.follow(&px, w, h);
            f.restart([0.1, 0.1, 0.2, 0.2]);
        }
    }
}
