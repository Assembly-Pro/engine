use assembly_engine::{
    Session,
    project::{ClipId, EffectKind},
};
use serde_json::json;

#[test]
fn complete_effect_catalog_preserves_toggle_history_and_saved_values() {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let video = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    let audio = s.active_sequence().unwrap().audio_tracks[0].items[0].id;
    let mut inventory = Vec::new();
    for definition in assembly_engine::project::effect_defs()
        .iter()
        .filter(|d| !d.intrinsic && matches!(d.kind, EffectKind::Video | EffectKind::Audio) && !assembly_engine::project::graphic::is_layer_id(d.id))
    {
        let clip = if definition.kind == EffectKind::Video { video } else { audio };
        let before = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.clone();
        s.execute("effects.apply", json!({"clips":[clip.0],"effect":definition.id})).unwrap_or_else(|e| panic!("{}: {e}", definition.id));
        let applied = s.active_sequence().unwrap().find_item(clip).unwrap().1.effects.clone();
        assert_eq!(applied.len(), before.len() + 1, "{} inserts one effect", definition.id);
        let index = applied
            .iter()
            .enumerate()
            .find_map(|(index, effect)| {
                if effect.effect != definition.id {
                    return None;
                }
                let mut without_insert = applied.clone();
                without_insert.remove(index);
                (without_insert == before).then_some(index)
            })
            .unwrap_or_else(|| panic!("{} was not inserted without changing existing effects", definition.id));
        let changed = definition.params.iter().find_map(|p| {
            if let assembly_engine::project::ParamKind::Float { min, max, .. } = &p.kind {
                let default = p.default.as_f64()?;
                if default.is_finite() && max > min {
                    let step = ((max - min) * 0.01).min(1.0);
                    let value = if default + step <= *max { default + step } else { default - step };
                    return Some((p.id, value.clamp(*min, *max)));
                }
            }
            None
        });
        if let Some((param, value)) = changed {
            s.execute("effects.setParam", json!({"clip":clip.0,"effect":index,"param":param,"value":value})).unwrap();
            assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.effects[index].param(param).unwrap().value.as_f64(), Some(value));
        }
        s.execute("effects.toggleEnabled", json!({"clip":clip.0,"index":index})).unwrap();
        let expected_params = serde_json::to_value(&s.active_sequence().unwrap().find_item(clip).unwrap().1.effects[index].params).unwrap();
        let saved = assembly_format::decode(&assembly_format::encode(&s.project, false).unwrap()).unwrap();
        let sequence = saved.project.sequence(s.state.active_sequence.unwrap()).unwrap();
        let restored = &sequence.find_item(ClipId(clip.0)).unwrap().1.effects[index];
        assert!(!restored.enabled, "{} bypass lost on save", definition.id);
        assert_eq!(serde_json::to_value(&restored.params).unwrap(), expected_params, "{} parameters changed on save", definition.id);
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().find_item(clip).unwrap().1.effects[index].enabled);
        if changed.is_some() {
            s.execute("edit.undo", json!({})).unwrap();
        }
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.effects, before);
        s.execute("edit.redo", json!({})).unwrap();
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.effects, applied, "{} redo restores its insertion", definition.id);
        s.execute("effects.remove", json!({"clip":clip.0,"index":index})).unwrap();
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.effects, before);
        inventory.push(
            json!({"id":definition.id,"name":definition.name,"kind":definition.kind,"parameters":definition.params.len(),"accelerated":definition.accelerated}),
        );
    }
    println!("Effect command/save/history contract: {} entries", inventory.len());
    assert!(inventory.len() >= 180);
    if let Some(path) = std::env::var_os("APPA_FILMCRAFT_INVENTORY") {
        std::fs::write(path, serde_json::to_vec_pretty(&inventory).unwrap()).unwrap();
    }
}
