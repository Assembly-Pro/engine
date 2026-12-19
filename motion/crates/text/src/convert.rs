//! Convert to Point Text / Convert to Paragraph Text (the reference motion graphics app: right-click a text layer in the
//! Composition panel with the Type tool). The characters stay where they are on screen.
//!
//! Paragraph → point (the reference motion graphics app Help, "Convert between paragraph text and point text"): a line break is
//! added at the end of every line but the last (where the box wrapped it), and characters that
//! overflow the box are deleted. Where the box wrapped at a space, the last space of the wrap
//! becomes the line break, so the character count (and what per-character animators and range
//! selectors pick by index) does not change; only a wrap inside a word inserts a character.
//! Point → paragraph: a box that fits the text (widest line, every line) replaces the point
//! origin; line breaks stay.
//!
//! Limits: point text cannot be justified (there is no width to stretch to), so justified lines
//! other than the last close up to their last-line alignment; the Justify setting itself is kept,
//! so converting back justifies again. Vertical paragraph text keeps every column: the renderer
//! draws columns that overflow the box, and converting keeps what is drawn.
//!
//! Point text is drawn from the layer origin, so paragraph → point returns the layer-space
//! shift `d` the caller adds to the content (moving the Anchor Point by `-d` keeps the frame
//! identical); point → paragraph places the box itself and returns no shift.

use assembly_motion_keyframe::TextDoc;

use crate::{TextLayout, layout_doc};

/// Layer-space baseline origin of the first drawn character.
fn first_origin(l: &TextLayout) -> Option<kurbo::Point> {
    l.glyphs.iter().min_by_key(|g| g.char_index).map(|g| g.origin)
}

/// Paragraph text → point text, with the shift `d` (layer space) that puts the characters back
/// where they were. `None` when `doc` is already point text.
pub fn to_point(doc: &TextDoc) -> Option<(TextDoc, [f64; 2])> {
    let size = doc.box_size?;
    let l = layout_doc(doc);
    let lines = &l.layout.lines;
    let chars: Vec<char> = doc.text.chars().collect();
    let mut out = doc.clone();
    // Lines whose baseline falls below the box are not drawn (see `layout_doc`): delete them,
    // and the line break / spaces that led to them. Vertical columns are all drawn.
    let visible = lines.iter().take_while(|ln| doc.vertical || ln.baseline as f64 <= size[1]).count();
    if let Some(hidden) = lines.get(visible) {
        let mut a = l.char_of_byte(hidden.range.start);
        while a > 0 && chars.get(a - 1).is_some_and(|c| c.is_whitespace()) {
            a -= 1;
        }
        out.replace_range(a..chars.len(), "", None);
    }
    // Soft wraps become line breaks, last line first so earlier indices stay valid: the last
    // space before the wrap turns into the break (a wrap inside a word inserts one).
    for k in (1..visible).rev() {
        if lines[k - 1].para_end {
            continue;
        }
        let s = l.char_of_byte(lines[k].range.start);
        let line_start = l.char_of_byte(lines[k - 1].range.start);
        let a = if s > line_start && chars.get(s - 1).is_some_and(|c| c.is_whitespace()) { s - 1 } else { s };
        out.replace_range(a..s, "\n", None);
    }
    out.box_size = None;
    let d = match (first_origin(&l), first_origin(&layout_doc(&out))) {
        (Some(a), Some(b)) => [a.x - b.x, a.y - b.y],
        _ => [0.0, 0.0],
    };
    Some((out, d))
}

/// Point text → paragraph text in a box that fits it, placed so the characters stay put.
/// `None` when `doc` is already paragraph text.
pub fn to_paragraph(doc: &TextDoc) -> Option<TextDoc> {
    if doc.box_size.is_some() {
        return None;
    }
    let l = layout_doc(doc);
    // One pixel of slack so float rounding never re-wraps the widest line.
    let widest = l.layout.lines.iter().map(|ln| ln.width as f64).fold(0.0, f64::max) + 1.0;
    let extent = |l: &TextLayout| (l.bounds[3] - l.bounds[1]).max(0.0) + 1.0;
    let mut out = doc.clone();
    if doc.vertical {
        // Columns run down the box and stack right to left.
        out.box_size = Some([(l.bounds[2] - l.bounds[0]).max(1.0) + 1.0, widest]);
    } else {
        out.box_size = Some([widest, 1.0e6]);
        let probe = layout_doc(&out);
        // Tall enough for the last baseline and its descent below the first one.
        let last = probe.layout.lines.last().map_or(0.0, |ln| (ln.baseline + ln.descent) as f64);
        out.box_size = Some([widest, last.max(extent(&probe)).ceil() + 1.0]);
    }
    out.box_pos = [0.0, 0.0];
    if let (Some(a), Some(b)) = (first_origin(&l), first_origin(&layout_doc(&out))) {
        out.box_pos = [a.x - b.x, a.y - b.y];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origins(d: &TextDoc) -> Vec<(char, f64, f64)> {
        let l = layout_doc(d);
        let mut v: Vec<(usize, char, f64, f64)> = l.glyphs.iter().filter(|g| !g.is_space).map(|g| (g.char_index, g.ch, g.origin.x, g.origin.y)).collect();
        v.sort_by_key(|g| g.0);
        v.into_iter().map(|g| (g.1, g.2, g.3)).collect()
    }

    fn same_place(a: &[(char, f64, f64)], b: &[(char, f64, f64)], shift: [f64; 2]) {
        assert_eq!(a.len(), b.len(), "{a:?}\n{b:?}");
        for (x, y) in a.iter().zip(b) {
            assert_eq!(x.0, y.0);
            assert!((x.1 - (y.1 + shift[0])).abs() < 1e-3 && (x.2 - (y.2 + shift[1])).abs() < 1e-3, "{x:?} vs {y:?} + {shift:?}");
        }
    }

    #[test]
    fn paragraph_to_point_breaks_wrapped_lines_and_drops_overflow() {
        // Four words wrapping two per line in a box two lines tall, plus a third line that
        // overflows; a hard break stays a single break.
        let doc =
            TextDoc { text: "alpha beta gamma delta\nzeta".into(), size: 20.0, box_size: Some([130.0, 40.0]), box_pos: [10.0, 5.0], ..Default::default() };
        let l = layout_doc(&doc);
        assert!(l.layout.lines.len() >= 3, "fixture must wrap and overflow: {}", l.layout.lines.len());
        let (p, d) = to_point(&doc).unwrap();
        assert_eq!(p.box_size, None);
        assert_eq!(p.text, "alpha beta\ngamma delta");
        // Every kept character is drawn where it was.
        let before: Vec<_> = origins(&doc).into_iter().take(p.text.chars().filter(|c| !c.is_whitespace()).count()).collect();
        same_place(&before, &origins(&p), d);
        assert!(to_point(&p).is_none());
    }

    #[test]
    fn paragraph_to_point_keeps_character_indices_at_wraps() {
        // Several spaces at a wrap: only the last becomes the break, so every character keeps
        // its index (range selectors and per-character animators pick the same characters).
        let doc = TextDoc { text: "alpha beta     gamma delta".into(), size: 20.0, box_size: Some([130.0, 80.0]), ..Default::default() };
        let (p, d) = to_point(&doc).unwrap();
        assert_eq!(p.text, "alpha beta    \ngamma delta");
        assert_eq!(p.text.chars().count(), doc.text.chars().count());
        same_place(&origins(&doc), &origins(&p), d);
        let (b, i) = (layout_doc(&doc), layout_doc(&p));
        let idx = |l: &TextLayout| {
            let mut v: Vec<(usize, char)> = l.glyphs.iter().filter(|g| !g.is_space).map(|g| (g.char_index, g.ch)).collect();
            v.sort();
            v
        };
        assert_eq!(idx(&b), idx(&i));
        // Centred and right-aligned lines ignore the kept trailing spaces.
        for justify in [assembly_motion_keyframe::Justify::Center, assembly_motion_keyframe::Justify::Right] {
            let doc = TextDoc { justify, ..doc.clone() };
            let (p, d) = to_point(&doc).unwrap();
            same_place(&origins(&doc), &origins(&p), d);
        }
    }

    #[test]
    fn paragraph_to_point_keeps_justify_and_the_lines_that_do_not_stretch() {
        // Justified lines other than the last close up (point text has no width to stretch
        // to); the first character of each line and the whole last line stay put, and the
        // Justify setting is kept for converting back.
        let doc = TextDoc {
            text: "alpha beta gamma delta eps".into(),
            size: 20.0,
            box_size: Some([130.0, 120.0]),
            justify: assembly_motion_keyframe::Justify::JustifyLastLeft,
            ..Default::default()
        };
        let (p, d) = to_point(&doc).unwrap();
        assert_eq!(p.justify, doc.justify);
        let (a, b) = (origins(&doc), origins(&p));
        assert_eq!(a.len(), b.len());
        let starts = [0, "alphabeta".len(), "alphabetagammadelta".len()];
        for i in starts {
            assert!((a[i].1 - (b[i].1 + d[0])).abs() < 1e-3 && (a[i].2 - (b[i].2 + d[1])).abs() < 1e-3, "line start {i}: {:?} vs {:?}", a[i], b[i]);
        }
        same_place(&a[starts[2]..], &b[starts[2]..], d);
        let back = to_paragraph(&p).unwrap();
        assert_eq!(back.justify, doc.justify);
    }

    #[test]
    fn vertical_paragraph_to_point_keeps_every_drawn_column() {
        // Columns past the box's width are still drawn, so none is deleted.
        let doc = TextDoc { text: "alpha beta gamma delta".into(), size: 20.0, vertical: true, box_size: Some([30.0, 130.0]), ..Default::default() };
        assert!(layout_doc(&doc).layout.lines.len() >= 2);
        let (p, d) = to_point(&doc).unwrap();
        assert_eq!(p.text.chars().count(), doc.text.chars().count());
        same_place(&origins(&doc), &origins(&p), d);
    }

    #[test]
    fn point_to_paragraph_keeps_every_character_in_place() {
        for justify in [assembly_motion_keyframe::Justify::Left, assembly_motion_keyframe::Justify::Center, assembly_motion_keyframe::Justify::Right] {
            let doc = TextDoc { text: "Big title\nsmaller second line".into(), size: 30.0, justify, ..Default::default() };
            let b = to_paragraph(&doc).unwrap();
            assert!(b.box_size.is_some());
            assert_eq!(b.text, doc.text);
            same_place(&origins(&doc), &origins(&b), [0.0, 0.0]);
            assert!(to_paragraph(&b).is_none());
            // And back: the same point text, at the same place.
            let (p, d) = to_point(&b).unwrap();
            assert_eq!(p.text, doc.text);
            same_place(&origins(&doc), &origins(&p), d);
        }
    }
}
