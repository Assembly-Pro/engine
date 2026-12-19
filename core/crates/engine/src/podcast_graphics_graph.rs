//! Bounded, segment-local samples of the renderer's native evaluator.
use super::*;

pub(super) fn samples(keys: &[ec::keyframe::Keyframe], spatial: bool, budget: &mut usize, comp_time: impl Fn(ec::time::Tick) -> i64) -> (Vec<Value>, bool) {
    let mut samples = Vec::new();
    for (segment, pair) in keys.windows(2).enumerate() {
        let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else { continue };
        let span = i128::from(b.time.0) - i128::from(a.time.0);
        if span <= 0 {
            continue;
        }
        let dims = if spatial { 1 } else { a.value.components().len() };
        let mut times: Vec<i64> = (0..=64).filter_map(|i| i64::try_from(i128::from(a.time.0) + span * i / 64).ok()).collect();
        for (key_index, out) in [(segment, true), (segment + 1, false)] {
            for d in 0..dims {
                if let Some(ease) = ec::keyframe::side_ease(keys, key_index, d, spatial, out) {
                    for fraction in [0.0625, 0.125, 0.25, 0.5, 1.0] {
                        let offset = (span as f64 * ease.influence * fraction).round() as i128;
                        let tick = if out { i128::from(a.time.0) + offset } else { i128::from(b.time.0) - offset };
                        if let Ok(tick) = i64::try_from(tick) {
                            times.push(tick.clamp(a.time.0, b.time.0));
                        }
                    }
                }
            }
        }
        times.sort_unstable();
        times.dedup();
        // Locate scalar extrema from the actual signed evaluator derivative. Include
        // their exact tick neighborhood so a narrow overshoot isn't silently flattened.
        if !spatial {
            let grid = times.clone();
            for pair in grid.windows(2) {
                let (Some(&lo), Some(&hi)) = (pair.first(), pair.get(1)) else { continue };
                for d in 0..dims {
                    let rate = |t| ec::keyframe::segment_velocity(keys, segment, ec::time::Tick(t), false).get(d).copied().unwrap_or(0.0);
                    if rate(lo) * rate(hi) >= 0.0 {
                        continue;
                    }
                    let (mut left, mut right) = (lo, hi);
                    for _ in 0..40 {
                        if right.saturating_sub(left) <= 1 {
                            break;
                        }
                        let mid = (i128::from(left) + (i128::from(right) - i128::from(left)) / 2) as i64;
                        if rate(left) * rate(mid) <= 0.0 {
                            right = mid;
                        } else {
                            left = mid;
                        }
                    }
                    times.extend([left, right]);
                }
            }
        }
        times.sort_unstable();
        times.dedup();
        for (index, tick) in times.into_iter().enumerate() {
            if *budget == 0 {
                return (samples, false);
            }
            *budget -= 1;
            let time = ec::time::Tick(tick);
            // segment_value deliberately returns the left limit of outgoing Hold
            // at b.time; the next segment starts separately at its actual key value.
            let value = ec::keyframe::segment_value(keys, segment, time, spatial);
            let velocity = ec::keyframe::segment_velocity(keys, segment, time, spatial);
            let speed = velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
            samples.push(json!({"time":tick,"compTime":comp_time(time),"value":value.to_json(),"channels":value.components(),
                "velocity":velocity,"speed":speed,"segment":segment,"breakBefore":index==0,
                "side":if tick==a.time.0 { "out" } else if tick==b.time.0 { "in" } else { "interior" },
                "hold":a.out_interp==ec::keyframe::Interp::Hold}));
        }
    }
    if let Some(last) = keys.last().filter(|last| {
        keys.len() > 1 && keys.get(keys.len() - 2).is_some_and(|previous| previous.out_interp == ec::keyframe::Interp::Hold && previous.value != last.value)
    }) {
        if *budget == 0 {
            return (samples, false);
        }
        *budget -= 1;
        samples.push(json!({"time":last.time.0,"compTime":comp_time(last.time),"value":last.value.to_json(),"channels":last.value.components(),
            "velocity":null,"speed":null,"segment":keys.len()-1,"breakBefore":true,"side":"jump","discontinuity":true}));
    }
    (samples, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(t: f64, value: f64) -> ec::keyframe::Keyframe {
        ec::keyframe::Keyframe::new(ec::time::Tick::from_seconds_f64(t), ec::keyframe::Value::Scalar(value))
    }
    #[test]
    fn final_hold_has_separate_limits_and_undefined_jump_without_rate_spike() {
        let mut keys = vec![key(0.0, 12.0), key(2.0, 80.0)];
        keys[0].out_interp = ec::keyframe::Interp::Hold;
        let mut budget = 8192;
        let (samples, complete) = samples(&keys, false, &mut budget, |t| t.0);
        assert!(complete);
        for sample in samples.iter().filter(|s| s["side"] != "jump") {
            assert_eq!(sample["channels"], json!([12.0]));
            assert_eq!(sample["velocity"], json!([0.0]));
            assert_eq!(sample["speed"], 0.0);
        }
        let last = samples.last().unwrap();
        assert_eq!(last["channels"], json!([80.0]));
        assert!(last["velocity"].is_null());
        assert!(last["speed"].is_null());
        assert_eq!(last["breakBefore"], true);
    }
    #[test]
    fn samples_are_native_values_with_segment_local_signed_rates_and_time_mapping() {
        let keys = vec![key(0.0, 20.0), key(1.0, -20.0), key(4.0, 10.0)];
        let mut budget = 8192;
        let (values, complete) = samples(&keys, false, &mut budget, |t| 5_000_000_i64.saturating_sub(t.0.saturating_mul(2)));
        assert!(complete);
        for sample in &values {
            let at = ec::time::Tick(sample["time"].as_i64().unwrap());
            assert_eq!(sample["value"], ec::keyframe::evaluate(&keys, at, false).unwrap().to_json());
            assert_eq!(sample["velocity"][0], if sample["segment"] == 0 { -40.0 } else { 10.0 });
            assert_eq!(sample["compTime"], 5_000_000_i64.saturating_sub(at.0.saturating_mul(2)));
        }
        assert_eq!(values.iter().filter(|s| s["breakBefore"] == true).count(), 2);
        let mut budget = 1;
        let (_, complete) = samples(&keys, false, &mut budget, |t| t.0);
        assert!(!complete);
        assert_eq!(budget, 0);
    }
}
