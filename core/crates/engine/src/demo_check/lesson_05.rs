//! Lesson 5, Captions: the karaoke highlight has to light the whole line, word by word.
//! Solved when one of the caption's animators with a Range Selector selects at most `maxBefore`
//! % of the text at `before` (it lights up over time, not all at once) and at least `minAfter` %
//! at `after`. The selection is the first Range Selector's Start, End and Offset (percent).

use serde::Deserialize;

use super::{Lesson, Scene, Verdict, spec};
use crate::Session;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    layer: String,
    before: f64,
    max_before: f64,
    after: f64,
    min_after: f64,
}

pub fn check(s: &Session, lesson: &Lesson) -> Result<Verdict, String> {
    let c: Spec = spec(lesson)?;
    let scene = Scene::of(s, lesson)?;
    let l = scene.layer(&c.layer)?;
    // ponytail: first Range Selector only, percent units (lesson 4 v1's measure).
    let covered = |a: &assembly_motion_engine::project::PropGroup, t: f64| -> Result<Option<f64>, String> {
        let ctx = scene.ctx(t)?;
        let Some(r) = a.sub("selectors").and_then(|g| g.groups().find(|g| g.match_id == "rangeSelector")) else { return Ok(None) };
        let (st, en, off) = (ctx.f(l, r, "start", 0.0), ctx.f(l, r, "end", 100.0), ctx.f(l, r, "offset", 0.0));
        let (lo, hi) = ((st.min(en) + off).clamp(0.0, 100.0), (st.max(en) + off).clamp(0.0, 100.0));
        Ok(Some(hi - lo))
    };
    let mut first = None;
    for a in l.props.group("text/animators").map(|g| g.groups().collect::<Vec<_>>()).unwrap_or_default() {
        let (Some(b), Some(e)) = (covered(a, c.before)?, covered(a, c.after)?) else { continue };
        let measured = format!("{} lights {b:.0} % of the caption at {:.1} s and {e:.0} % at {:.1} s", a.name, c.before, c.after);
        if b <= c.max_before && e >= c.min_after {
            return Ok(Verdict { solved: true, found: format!("{measured}.") });
        }
        first.get_or_insert(measured);
    }
    let Some(measured) = first else {
        return Ok(Verdict { solved: false, found: format!("{} has no animator with a Range Selector.", c.layer) });
    };
    Ok(Verdict { solved: false, found: format!("{measured}; it should go from at most {:.0} % to at least {:.0} %, word by word.", c.max_before, c.min_after) })
}
