use serde_json::json;

use crate::Session;
use assembly_project::ItemId;

fn session() -> (Session, ItemId) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s.data_dir = Some(crate::media_test_util::tmp_dir("transcribe"));
    let item = s.active_sequence().unwrap().audio_tracks[0].items[0].item;
    (s, item)
}

#[test]
fn without_the_model_it_says_the_size_before_downloading() {
    if std::env::var_os("ASSEMBLY_SPEECH_MODELS").is_some() {
        return; // the models root is set to a real model
    }
    let (mut s, item) = session();
    let e = s.execute("media.transcribe", json!({"item": item.0, "download": false})).unwrap_err().to_string();
    assert!(e.contains("one-time") && e.contains(" MB "), "{e}");
    assert!(s.project.transcripts.is_empty(), "nothing attached");
    assert!(!s.data_dir.as_ref().unwrap().join("models").join("parakeet-tdt-0.6b-v3-int8").exists(), "nothing downloaded");
}

#[test]
fn hostile_params_are_errors() {
    let (mut s, _) = session();
    for p in [json!({"item": "three"}), json!({"items": [1, "x"]}), json!({"item": 999_999}), json!({"item": -1})] {
        assert!(s.execute("media.transcribe", p.clone()).is_err(), "{p}");
    }
    assert!(s.project.transcripts.is_empty());
}

/// Real model run, off by default (the model is ~680 MB): `ASSEMBLY_SPEECH_TEST_AUDIO=<speech file>`
/// (and `ASSEMBLY_SPEECH_MODELS=<models root>` to reuse a download) runs it.
#[test]
fn transcribes_a_real_recording_when_asked() {
    let Some(audio) = std::env::var_os("ASSEMBLY_SPEECH_TEST_AUDIO") else { return };
    let (mut s, _) = session();
    let r = s.execute("media.transcribe", json!({"path": audio.to_string_lossy()})).unwrap();
    let item = ItemId(r["transcribed"][0]["item"].as_u64().unwrap());
    let t = s.project.transcripts.get(&item).unwrap().clone();
    assert_eq!(t.source, "parakeet-tdt-0.6b-v3-int8");
    assert!(t.words.len() > 20, "{r}");
    assert!(t.words.iter().all(|w| w.end > w.start), "every word lasts");
    assert!(t.words.windows(2).all(|p| p[0].end <= p[1].start), "in order, no overlap");
    assert!(t.words.iter().any(|w| w.text.ends_with('.') || w.text.ends_with('?')), "sentence punctuation");
    assert_eq!(r["transcribed"][0]["words"].as_u64(), Some(t.words.len() as u64));
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!s.project.transcripts.contains_key(&item), "one undo step");
}
