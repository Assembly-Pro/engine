//! Speech to text with the computer's own recognizer, no key: Apple's Speech framework
//! (`SFSpeechRecognizer`, on-device where the Mac supports it) on macOS. Other systems have none yet
//! ([`transcribe_file`] says so; Windows `Windows.Media.SpeechRecognition` is the planned one).
//!
//! The app registers these with the engine's dictation (`assembly_engine::dictation`). Permission:
//! the Speech framework asks once ("Assembly Pro would like to use Speech Recognition"); the text comes
//! from `NSSpeechRecognitionUsageDescription` in the executable's embedded Info.plist
//! (apps/assembly-pro/build.rs). Without that text asking would end the process, so nothing is asked
//! and [`Access::Unavailable`] is returned instead.

/// Whether the app may use a privacy-protected service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Granted,
    /// Not asked yet (asking has started: the system shows its prompt).
    Undecided,
    /// Turned off by the user (or a profile).
    Denied,
    /// Not on this system, or this build cannot ask.
    Unavailable,
}

/// The microphone permission; when undecided, the system prompt is started (not waited for).
pub fn microphone_access() -> Access {
    #[cfg(target_os = "macos")]
    {
        apple::microphone_access()
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Windows / Linux: the microphone stream reports its own failures.
        Access::Granted
    }
}

/// The speech recognition permission; when undecided, the system prompt is started (not waited for).
pub fn speech_access() -> Access {
    #[cfg(target_os = "macos")]
    {
        apple::speech_access()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Access::Unavailable
    }
}

/// The words spoken in an audio file (WAV, AIFF, M4A...), punctuated. Blocks until done (run it on a
/// worker thread). Silence gives an empty string.
pub fn transcribe_file(path: &std::path::Path) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        apple::transcribe_file(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err("this computer has no built-in speech recognition Assembly Pro can use yet".into())
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod apple {
    use super::Access;
    use std::ffi::{CStr, CString, c_char};
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::mpsc;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::{Allocated, Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject, Bool};

    #[link(name = "Speech", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {}

    /// Longest wait for one file (on-device recognition runs faster than real time).
    const MAX_WAIT: Duration = Duration::from_secs(600);
    /// `kAFAssistantErrorDomain` 1110: no speech was detected.
    const NO_SPEECH: isize = 1110;

    fn ns_string(s: &str) -> Option<Retained<AnyObject>> {
        let c = CString::new(s).ok()?;
        let cls = AnyClass::get(c"NSString")?;
        // SAFETY: `+stringWithUTF8String:` takes a valid NUL-terminated UTF-8 string (alive for the call)
        // and returns an autoreleased NSString or nil (retained here).
        unsafe { msg_send![cls, stringWithUTF8String: c.as_ptr()] }
    }

    fn rust_string(ns: &AnyObject) -> String {
        // SAFETY: `ns` is an NSString; `-UTF8String` returns a pointer valid while it lives (or null).
        let p: *const c_char = unsafe { msg_send![ns, UTF8String] };
        if p.is_null() {
            return String::new();
        }
        // SAFETY: a non-null `UTF8String` result is a valid NUL-terminated C string.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }

    /// Whether the executable's Info.plist has `key` (asking for a permission without its usage text
    /// ends the process).
    fn has_usage_text(key: &str) -> bool {
        let Some(cls) = AnyClass::get(c"NSBundle") else { return false };
        let Some(k) = ns_string(key) else { return false };
        // SAFETY: `+mainBundle` returns the (never released) main bundle or nil.
        let bundle: Option<Retained<AnyObject>> = unsafe { msg_send![cls, mainBundle] };
        let Some(bundle) = bundle else { return false };
        // SAFETY: `-objectForInfoDictionaryKey:` takes an NSString and returns an object or nil.
        let v: Option<Retained<AnyObject>> = unsafe { msg_send![&*bundle, objectForInfoDictionaryKey: &*k] };
        v.is_some()
    }

    pub fn microphone_access() -> Access {
        autoreleasepool(|_| {
            let Some(cls) = AnyClass::get(c"AVCaptureDevice") else { return Access::Unavailable };
            // AVMediaTypeAudio
            let Some(audio) = ns_string("soun") else { return Access::Unavailable };
            // SAFETY: `+authorizationStatusForMediaType:` takes an AVMediaType (NSString) and returns an NSInteger.
            let status: isize = unsafe { msg_send![cls, authorizationStatusForMediaType: &*audio] };
            match status {
                3 => Access::Granted,
                1 | 2 => Access::Denied,
                _ => {
                    if !has_usage_text("NSMicrophoneUsageDescription") {
                        // the microphone stream asks (or stays silent) on its own
                        return Access::Undecided;
                    }
                    let block = RcBlock::new(|_granted: Bool| {});
                    // SAFETY: `+requestAccessForMediaType:completionHandler:` takes an AVMediaType and a
                    // `void (^)(BOOL)` block, which it copies.
                    let _: () = unsafe { msg_send![cls, requestAccessForMediaType: &*audio, completionHandler: &*block] };
                    Access::Undecided
                }
            }
        })
    }

    fn speech_status() -> Option<isize> {
        let cls = AnyClass::get(c"SFSpeechRecognizer")?;
        // SAFETY: `+authorizationStatus` returns SFSpeechRecognizerAuthorizationStatus (NSInteger).
        Some(unsafe { msg_send![cls, authorizationStatus] })
    }

    /// Start the speech permission prompt; `done` gets the answer.
    fn request_speech(done: impl Fn(isize) + 'static) -> bool {
        let Some(cls) = AnyClass::get(c"SFSpeechRecognizer") else { return false };
        if !has_usage_text("NSSpeechRecognitionUsageDescription") {
            return false;
        }
        let block = RcBlock::new(move |status: isize| done(status));
        // SAFETY: `+requestAuthorization:` takes a `void (^)(SFSpeechRecognizerAuthorizationStatus)` block,
        // which it copies.
        let _: () = unsafe { msg_send![cls, requestAuthorization: &*block] };
        true
    }

    fn access_of(status: isize) -> Access {
        match status {
            3 => Access::Granted,
            1 | 2 => Access::Denied,
            _ => Access::Undecided,
        }
    }

    pub fn speech_access() -> Access {
        autoreleasepool(|_| match speech_status() {
            None => Access::Unavailable,
            Some(0) => {
                if request_speech(|_| {}) {
                    Access::Undecided
                } else {
                    Access::Unavailable
                }
            }
            Some(s) => access_of(s),
        })
    }

    /// Ask for the speech permission and wait for the answer (the user may take a while to click).
    fn ensure_speech() -> Result<(), String> {
        let denied = "Speech recognition is turned off for Assembly Pro. Allow it in System Settings > Privacy & Security > Speech Recognition, or add a Deepgram key in Settings > AI.";
        match speech_status() {
            None => return Err("this Mac has no speech recognition".into()),
            Some(3) => return Ok(()),
            Some(1) | Some(2) => return Err(denied.into()),
            _ => {}
        }
        let (tx, rx) = mpsc::channel::<isize>();
        let tx = Mutex::new(tx);
        if !request_speech(move |s| {
            let _ = tx.lock().map(|t| t.send(s));
        }) {
            return Err("this build of Assembly Pro cannot ask for speech recognition (its Info.plist has no usage text)".into());
        }
        match rx.recv_timeout(Duration::from_secs(300)) {
            Ok(3) => Ok(()),
            Ok(_) => Err(denied.into()),
            Err(_) => Err("speech recognition permission was not answered".into()),
        }
    }

    /// A recognizer for the system language, else English (US).
    fn recognizer() -> Option<Retained<AnyObject>> {
        let cls = AnyClass::get(c"SFSpeechRecognizer")?;
        let locale_cls = AnyClass::get(c"NSLocale")?;
        // SAFETY: `+currentLocale` returns an autoreleased NSLocale (retained here).
        let current: Option<Retained<AnyObject>> = unsafe { msg_send![locale_cls, currentLocale] };
        let us = ns_string("en-US")?;
        // SAFETY: `+localeWithLocaleIdentifier:` takes an NSString and returns an NSLocale.
        let english: Option<Retained<AnyObject>> = unsafe { msg_send![locale_cls, localeWithLocaleIdentifier: &*us] };
        for locale in [current, english].into_iter().flatten() {
            // SAFETY: `+alloc` then `-initWithLocale:` (an NSLocale) gives a recognizer, or nil for an
            // unsupported language.
            let alloc: Allocated<AnyObject> = unsafe { msg_send![cls, alloc] };
            // SAFETY: as above.
            let r: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, initWithLocale: &*locale] };
            if let Some(r) = r {
                // SAFETY: `-isAvailable` returns BOOL.
                let ok: Bool = unsafe { msg_send![&*r, isAvailable] };
                if ok.as_bool() {
                    return Some(r);
                }
            }
        }
        None
    }

    pub fn transcribe_file(path: &Path) -> Result<String, String> {
        if !path.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        ensure_speech()?;
        let (tx, rx) = mpsc::channel::<Result<String, String>>();
        // The task must live until it answers.
        let task = autoreleasepool(|_| -> Result<Retained<AnyObject>, String> {
            let rec = recognizer().ok_or("speech recognition is not available right now (no recognizer for this language, or Siri / dictation is off)")?;
            let queue_cls = AnyClass::get(c"NSOperationQueue").ok_or("no NSOperationQueue")?;
            // SAFETY: `+new` returns a retained NSOperationQueue.
            let queue: Option<Retained<AnyObject>> = unsafe { msg_send![queue_cls, new] };
            let queue = queue.ok_or("no operation queue")?;
            // SAFETY: `-setQueue:` takes an NSOperationQueue: answers arrive there, not on the main thread.
            let _: () = unsafe { msg_send![&*rec, setQueue: &*queue] };
            let p = ns_string(&path.to_string_lossy()).ok_or("a path with a NUL byte")?;
            let url_cls = AnyClass::get(c"NSURL").ok_or("no NSURL")?;
            // SAFETY: `+fileURLWithPath:` takes an NSString and returns an NSURL.
            let url: Option<Retained<AnyObject>> = unsafe { msg_send![url_cls, fileURLWithPath: &*p] };
            let url = url.ok_or("no file URL")?;
            let req_cls = AnyClass::get(c"SFSpeechURLRecognitionRequest").ok_or("no SFSpeechURLRecognitionRequest")?;
            // SAFETY: `+alloc` then `-initWithURL:` (an NSURL).
            let alloc: Allocated<AnyObject> = unsafe { msg_send![req_cls, alloc] };
            // SAFETY: as above.
            let req: Option<Retained<AnyObject>> = unsafe { msg_send![alloc, initWithURL: &*url] };
            let req = req.ok_or("the recognition request could not be made")?;
            // SAFETY: BOOL setters of SFSpeechRecognitionRequest; `addsPunctuation` only where it exists (macOS 13).
            unsafe {
                let _: () = msg_send![&*req, setShouldReportPartialResults: Bool::NO];
                let on_device: Bool = msg_send![&*rec, supportsOnDeviceRecognition];
                if on_device.as_bool() {
                    let _: () = msg_send![&*req, setRequiresOnDeviceRecognition: Bool::YES];
                }
                let responds: Bool = msg_send![&*req, respondsToSelector: objc2::sel!(setAddsPunctuation:)];
                if responds.as_bool() {
                    let _: () = msg_send![&*req, setAddsPunctuation: Bool::YES];
                }
            }
            let tx = Mutex::new(Some(tx));
            let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
                let answer = answer(result, error);
                if let Some(a) = answer
                    && let Some(t) = tx.lock().ok().and_then(|mut t| t.take())
                {
                    let _ = t.send(a);
                }
            });
            // SAFETY: `-recognitionTaskWithRequest:resultHandler:` takes a request and a
            // `void (^)(SFSpeechRecognitionResult *, NSError *)` block (copied); returns the task.
            let task: Option<Retained<AnyObject>> = unsafe { msg_send![&*rec, recognitionTaskWithRequest: &*req, resultHandler: &*handler] };
            task.ok_or_else(|| "the recognition could not start".to_string())
        })?;
        let out = rx.recv_timeout(MAX_WAIT).unwrap_or_else(|_| Err("speech recognition took too long".into()));
        // SAFETY: `-cancel` on a finished or running SFSpeechRecognitionTask is allowed.
        let _: () = unsafe { msg_send![&*task, cancel] };
        out
    }

    /// One answer of the result handler: the final text, an error, or None (a partial result).
    fn answer(result: *mut AnyObject, error: *mut AnyObject) -> Option<Result<String, String>> {
        autoreleasepool(|_| {
            // SAFETY: the handler's arguments are an SFSpeechRecognitionResult and an NSError, each live
            // for the call or null.
            let (result, error) = unsafe { (result.as_ref(), error.as_ref()) };
            if let Some(r) = result {
                // SAFETY: `-isFinal` returns BOOL.
                let fin: Bool = unsafe { msg_send![r, isFinal] };
                if fin.as_bool() {
                    // SAFETY: `-bestTranscription` returns an SFTranscription; `-formattedString` an NSString.
                    let best: Option<Retained<AnyObject>> = unsafe { msg_send![r, bestTranscription] };
                    let text = best.and_then(|b| {
                        // SAFETY: as above.
                        let s: Option<Retained<AnyObject>> = unsafe { msg_send![&*b, formattedString] };
                        s.map(|s| rust_string(&s))
                    });
                    return Some(Ok(text.unwrap_or_default().trim().to_string()));
                }
            }
            let e = error?;
            // SAFETY: `-code` returns NSInteger; `-localizedDescription` an NSString.
            let code: isize = unsafe { msg_send![e, code] };
            if code == NO_SPEECH {
                return Some(Ok(String::new()));
            }
            // SAFETY: as above.
            let desc: Option<Retained<AnyObject>> = unsafe { msg_send![e, localizedDescription] };
            let desc = desc.map(|d| rust_string(&d)).unwrap_or_default();
            Some(Err(format!("speech recognition failed: {desc} ({code})")))
        })
    }
}
