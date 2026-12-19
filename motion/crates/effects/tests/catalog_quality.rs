use assembly_motion_effects::{Buf, EffectCtx, Image, Params, apply, registry};
use assembly_motion_keyframe::Value;
use assembly_motion_project::ParamUi;

/// Image-path safety coverage; audio, expression and host-dependent behavior has separate tests.
#[test]
fn registry_images_have_finite_rgba_and_repeatable_output() {
    let mut inventory = Vec::new();
    let mut problems = Vec::new();
    for spec in registry() {
        inventory.push(serde_json::json!({"id":spec.id,"name":spec.name,"category":spec.category,"parameters":spec.params.len()}));
        for hdr in [false, true] {
            let mut image = Image::new(16, 12);
            for y in 0..12 {
                for x in 0..16 {
                    let a = [0.0, 0.25, 0.75, 1.0][((x + y) % 4) as usize];
                    let gain = if hdr { 4.0 } else { 1.0 };
                    image.set(x, y, [x as f32 / 16.0 * a * gain, y as f32 / 12.0 * a * gain, 0.3 * a * gain, a]);
                }
            }
            for changed in [false, true] {
                let mut params = Params { values: spec.params.iter().map(|p| (p.id.to_string(), p.default.clone())).collect() };
                if changed {
                    // One small legal scalar change; avoid huge allocations from arbitrary maxima.
                    for p in &spec.params {
                        if let (ParamUi::Slider { min, max, .. }, Value::Scalar(default)) = (&p.ui, &p.default)
                            && max > min
                        {
                            let step = ((max - min) * 0.01).min(1.0);
                            let v = if default + step <= *max { default + step } else { default - step };
                            params.values.insert(p.id.to_string(), Value::Scalar(v.clamp(*min, *max)));
                            break;
                        }
                    }
                }
                let run = || {
                    let ctx = EffectCtx { params: &params, time: 0.25, layer_size: [16.0, 12.0], seed: 7, adjustment: false, env: Default::default() };
                    apply(spec, &ctx, Buf { img: image.clone(), offset: [0.0; 2], scale: 1.0 })
                };
                let context = format!("{} hdr={hdr} changed={changed}", spec.id);
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (run(), run()))) {
                    Err(_) => problems.push(format!("{context}: panic")),
                    Ok((first, second)) => {
                        if first.img.is_empty() {
                            problems.push(format!("{context}: empty"));
                        }
                        if !first.img.data.iter().flatten().all(|v| v.is_finite()) {
                            problems.push(format!("{context}: non-finite RGBA"));
                        } else if first.img != second.img {
                            problems.push(format!("{context}: nondeterministic"));
                        }
                        if !first.img.data.iter().all(|p| (-1e-4..=1.0001).contains(&p[3])) {
                            problems.push(format!("{context}: invalid alpha"));
                        }
                    }
                }
            }
        }
    }
    println!("Composition registry: {} entries; default and bounded scalar-change RGBA checks", inventory.len());
    if let Some(path) = std::env::var_os("APPA_COMPOSITION_INVENTORY") {
        std::fs::write(path, serde_json::to_vec_pretty(&inventory).unwrap()).unwrap();
    }
    assert!(problems.is_empty(), "{} failing cases:\n{}", problems.len(), problems.join("\n"));
}
