use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use assembly_engine::{Services, Session};
use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

struct Files {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    denied: Vec<String>,
    writes: Mutex<Vec<String>>,
}
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        if self.denied.iter().any(|denied| denied == path) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "fixture media read denied"));
        }
        self.files.lock().unwrap().get(path).cloned().ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
    fn file_size(&self, path: &str) -> std::io::Result<u64> {
        self.files.lock().unwrap().get(path).map(|data| data.len() as u64).ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
    fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        self.writes.lock().unwrap().push(path.into());
        self.files.lock().unwrap().insert(path.into(), data.to_vec());
        Ok(())
    }
    fn export_in_memory(&self) -> bool {
        true
    }
}
fn fixture(value: f32, denied: bool) -> (Session, Arc<Files>) {
    let wav = assembly_media::wav::write_wav16(&vec![value; 8000], 1, 8000);
    let pool = Session::default();
    let info = pool.media.open_bytes("voice.wav", wav.clone().into()).unwrap().info().clone();
    let mut project = Project::new("Audio access");
    let item = project.add_item(
        "Required voice",
        Label::Blue,
        ItemKind::Media(MediaClip {
            media: MediaRef::File { path: "/media/voice.wav".into() },
            info,
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: Vec::new(),
            offline: false,
            proxy: None,
            identity: None,
        }),
        None,
    );
    let seq = project.new_sequence("Episode", SequenceSettings { width: 64, height: 36, frame_rate: FrameRate::FPS_24, ..Default::default() }, 0, 1, None);
    let clip = project.make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(1.0)), FrameRate::FPS_24).unwrap();
    project.sequence_mut(seq).unwrap().audio_tracks[0].items.push(clip);
    let mut captions =
        assembly_project::CaptionTrack::new(assembly_project::TrackId(project.alloc_id()), "Captions".into(), assembly_project::CaptionFormat::Subtitle);
    captions.captions.push(assembly_project::Caption {
        id: assembly_project::ClipId(project.alloc_id()),
        start: Tick::ZERO,
        duration: Tick::from_seconds_f64(1.0),
        text: "Source must be readable".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    });
    project.sequence_mut(seq).unwrap().caption_tracks.push(captions);
    let files = Arc::new(Files {
        files: Mutex::new(BTreeMap::from([("/media/voice.wav".into(), wav), ("/project.assembly".into(), assembly_format::encode(&project, false).unwrap())])),
        denied: if denied { vec!["/media/voice.wav".into()] } else { Vec::new() },
        writes: Mutex::new(Vec::new()),
    });
    let mut session = Session::new(files.clone());
    assert_eq!(session.execute("file.open", json!({"path":"/project.assembly"})).unwrap()["missingMedia"], 0, "metadata alone says the denied media exists");
    (session, files)
}
fn export(session: &mut Session, patch: Value) -> assembly_engine::Result<Value> {
    let mut params = json!({"format":"wav","path":"/output.wav","wait":true,"settings":{"captionSidecar":"srt"}});
    for (key, value) in patch.as_object().unwrap() {
        params[key] = value.clone();
    }
    session.execute("file.exportMedia", params)
}
#[test]
fn denied_required_audio_fails_before_output_sidecar_or_history_changes() {
    let (mut session, files) = fixture(0.25, true);
    files.files.lock().unwrap().insert("/output.wav".into(), b"existing output".to_vec());
    files.files.lock().unwrap().insert("/output.srt".into(), b"existing captions".to_vec());
    let original_files = files.files.lock().unwrap().clone();
    let before = session.project.clone();
    let history = session.history.undo.len();
    let result = export(&mut session, json!({}));
    assert!(result.is_err(), "a source-open denial must fail instead of successfully exporting silence: {result:?}");
    let error = result.unwrap_err().to_string();
    assert!(error.contains("/media/voice.wav") && error.contains("fixture media read denied"), "source path and reason must be actionable: {error}");
    assert_eq!(session.project, before);
    assert_eq!(session.history.undo.len(), history);
    assert!(session.jobs.is_empty(), "no successful export job/report may be published");
    assert!(files.writes.lock().unwrap().is_empty(), "output and caption sidecar must not be written");
    assert_eq!(*files.files.lock().unwrap(), original_files, "existing outputs and source files remain byte-identical");
}
#[test]
fn readable_signal_and_true_digital_silence_export_successfully() {
    for value in [0.25, 0.0] {
        let (mut session, files) = fixture(value, false);
        export(&mut session, json!({})).unwrap();
        let bytes = files.files.lock().unwrap()["/output.wav"].clone();
        let source = session.media.open_bytes("output.wav", bytes.into()).unwrap();
        let audio = source.audio(0, 800, 8000).unwrap();
        let peak = audio.channels.iter().flatten().map(|sample| sample.abs()).fold(0.0f32, f32::max);
        if value == 0.0 {
            assert_eq!(peak, 0.0);
        } else {
            assert!(peak > 0.1, "readable source remains audible: {peak}");
        }
    }
}
#[test]
fn irrelevant_denied_audio_does_not_block_export() {
    for mode in ["unused", "muted", "disabled-clip", "disabled-track", "out-of-range", "audio-false"] {
        let (mut session, _) = fixture(0.25, true);
        let seq = session.state.active_sequence.unwrap();
        let mut project = (*session.project).clone();
        let q = project.sequence_mut(seq).unwrap();
        let patch = match mode {
            "unused" => {
                q.audio_tracks[0].items.clear();
                q.work_area = Some(TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(1.0)));
                json!({"range":"workArea"})
            }
            "muted" => {
                q.audio_tracks[0].muted = true;
                json!({})
            }
            "disabled-clip" => {
                q.audio_tracks[0].items[0].enabled = false;
                json!({})
            }
            "disabled-track" => {
                q.audio_tracks[0].enabled = false;
                json!({})
            }
            "out-of-range" => {
                q.audio_tracks[0].items[0].start = Tick::from_seconds_f64(2.0);
                json!({"range":"custom","startSeconds":0,"endSeconds":1})
            }
            _ => json!({"format":"h264","path":"/output.mp4","audio":false}),
        };
        session.project = Arc::new(project);
        assert!(export(&mut session, patch).is_ok(), "irrelevant denied source in {mode} must not block export");
    }
}

#[test]
fn cyclic_audio_subclip_is_rejected_before_output() {
    let (mut session, files) = fixture(0.25, false);
    let seq = session.state.active_sequence.unwrap();
    let mut project = (*session.project).clone();
    let cyclic = project.add_item(
        "Cyclic subclip",
        Label::Blue,
        ItemKind::Subclip { parent: assembly_project::ItemId(0), range: TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(1.0)), restrict_trims: true },
        None,
    );
    if let ItemKind::Subclip { parent, .. } = &mut project.item_mut(cyclic).unwrap().kind {
        *parent = cyclic;
    }
    project.sequence_mut(seq).unwrap().audio_tracks[0].items[0].item = cyclic;
    session.project = Arc::new(project);
    let before = session.project.clone();
    assert!(export(&mut session, json!({})).unwrap_err().to_string().contains("cyclic"));
    assert_eq!(session.project, before);
    assert!(files.writes.lock().unwrap().is_empty());
}

#[test]
fn muted_track_prefader_send_still_requires_readable_audio() {
    for denied in [true, false] {
        let (mut session, files) = fixture(0.25, denied);
        let seq = session.state.active_sequence.unwrap();
        let mut project = (*session.project).clone();
        let bus = assembly_project::TrackId(project.alloc_id());
        let q = project.sequence_mut(seq).unwrap();
        q.submix_tracks.push(assembly_project::Track::new(bus, TrackKind::Audio, "Voice send".into()));
        q.audio_tracks[0].muted = true;
        let mut send = assembly_project::mixer::TrackSend::new(bus);
        send.pre_fader = true;
        q.audio_tracks[0].mixer.sends.push(send);
        session.project = Arc::new(project);
        let before = session.project.clone();
        let history = session.history.undo.len();
        let result = export(&mut session, json!({}));
        if denied {
            assert!(result.is_err(), "a muted track's audible pre-fader send cannot export placeholder audio: {result:?}");
            assert!(result.unwrap_err().to_string().contains("fixture media read denied"));
            assert!(session.jobs.is_empty());
            assert!(files.writes.lock().unwrap().is_empty());
        } else {
            result.unwrap();
            assert!(output_peak(&session, &files) > 0.1, "pre-fader send stays audible despite track mute");
        }
        assert_eq!(session.project, before);
        assert_eq!(session.history.undo.len(), history);
    }
}

fn output_peak(session: &Session, files: &Files) -> f32 {
    let bytes = files.files.lock().unwrap()["/output.wav"].clone();
    let source = session.media.open_bytes("output.wav", bytes.into()).unwrap();
    source.audio(0, 800, 8000).unwrap().channels.iter().flatten().map(|sample| sample.abs()).fold(0.0f32, f32::max)
}

fn excluded_audio_exports_silence(mode: &str) {
    let (mut session, files) = fixture(0.25, true);
    let seq = session.state.active_sequence.unwrap();
    let mut project = (*session.project).clone();
    let solo = assembly_project::TrackId(project.alloc_id());
    let q = project.sequence_mut(seq).unwrap();
    match mode {
        "solo-excluded" => {
            let mut track = assembly_project::Track::new(solo, TrackKind::Audio, "Solo voice".into());
            track.solo = true;
            q.audio_tracks.push(track);
        }
        "essential-muted" => {
            let mut sound = assembly_project::SoundCleanup::new(assembly_project::AudioType::Dialogue);
            sound.mute = true;
            q.audio_tracks[0].items[0].essential = Some(sound);
        }
        _ => q.audio_tracks[0].enabled = false,
    }
    session.project = Arc::new(project);
    let before = session.project.clone();
    let history = session.history.undo.len();
    let result = export(&mut session, json!({}));
    assert!(result.is_ok(), "{mode} audio must not require access: {result:?}");
    assert_eq!(output_peak(&session, &files), 0.0, "{mode} must be silent in the renderer too");
    assert_eq!(session.project, before);
    assert_eq!(session.history.undo.len(), history);
}

#[test]
fn solo_excluded_audio_exports_silence_without_source_access() {
    excluded_audio_exports_silence("solo-excluded");
}

#[test]
fn essential_muted_audio_exports_silence_without_source_access() {
    excluded_audio_exports_silence("essential-muted");
}

#[test]
fn disabled_track_audio_exports_silence_without_source_access() {
    excluded_audio_exports_silence("disabled-track");
}

#[test]
fn solo_safe_and_soloed_submix_sources_still_require_access() {
    for mode in ["solo-safe", "soloed-submix"] {
        let (mut session, files) = fixture(0.25, true);
        let seq = session.state.active_sequence.unwrap();
        let mut project = (*session.project).clone();
        let solo = assembly_project::TrackId(project.alloc_id());
        let q = project.sequence_mut(seq).unwrap();
        let mut track = assembly_project::Track::new(solo, TrackKind::Audio, "Solo voice".into());
        track.solo = true;
        if mode == "solo-safe" {
            q.audio_tracks.push(track);
            q.audio_tracks[0].mixer.solo_safe = true;
        } else {
            q.submix_tracks.push(track);
            q.audio_tracks[0].mixer.output = Some(solo);
        }
        session.project = Arc::new(project);
        assert!(export(&mut session, json!({})).is_err(), "{mode} keeps the denied source audible");
        assert!(files.writes.lock().unwrap().is_empty());
    }
}

#[test]
fn mute_automation_can_make_a_statically_muted_track_require_access() {
    let (mut session, files) = fixture(0.25, true);
    let seq = session.state.active_sequence.unwrap();
    let mut project = (*session.project).clone();
    let track = &mut project.sequence_mut(seq).unwrap().audio_tracks[0];
    track.muted = true;
    let mut mute = assembly_project::Param::new(assembly_project::ParamValue::Float(1.0));
    mute.keyframes = vec![
        assembly_project::Keyframe::new(Tick::ZERO, assembly_project::ParamValue::Float(1.0)),
        assembly_project::Keyframe::new(Tick::from_seconds_f64(0.5), assembly_project::ParamValue::Float(0.0)),
    ];
    track.mixer.lanes.insert(assembly_project::mixer::LANE_MUTE.into(), mute);
    session.project = Arc::new(project);
    assert!(export(&mut session, json!({})).is_err(), "mute automation makes later source audio audible");
    assert!(files.writes.lock().unwrap().is_empty());
}

#[test]
fn disabled_readable_track_suppresses_direct_output_and_prefader_sends() {
    let (mut session, files) = fixture(0.25, false);
    let seq = session.state.active_sequence.unwrap();
    let mut project = (*session.project).clone();
    let bus = assembly_project::TrackId(project.alloc_id());
    let q = project.sequence_mut(seq).unwrap();
    q.submix_tracks.push(assembly_project::Track::new(bus, TrackKind::Audio, "Voice send".into()));
    q.audio_tracks[0].enabled = false;
    let mut send = assembly_project::mixer::TrackSend::new(bus);
    send.pre_fader = true;
    q.audio_tracks[0].mixer.sends.push(send);
    session.project = Arc::new(project);
    export(&mut session, json!({})).unwrap();
    assert_eq!(output_peak(&session, &files), 0.0, "a disabled track must suppress its direct output and sends");
}
