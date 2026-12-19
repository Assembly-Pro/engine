//! The default social caption (`vertical`) reads as a finished caption on a 9:16 frame: big (text at
//! least 5 % of the frame height), a full phrase of up to five words on two lines, and inside the frame
//! clear of the app's top bar and bottom caption/handle lines.

use assembly_captions::burn::render_caption;
use assembly_captions::presets;
use assembly_project::Caption;
use assembly_time::Tick;

fn cap(text: &str) -> Caption {
    serde_json::from_value(serde_json::json!({"id": 1, "start": 0, "duration": Tick::from_seconds_f64(2.0).0, "text": text})).unwrap()
}

#[test]
fn vertical_preset_is_big_phrase_sized_and_on_screen() {
    let style = presets::look("vertical", None).unwrap();
    let g = style.group;
    assert!(g.max_words.unwrap_or(0) >= 4, "a page holds a phrase, not a 2-3 word fragment: {g:?}");
    // text height as a share of a 1920 frame (size is pixels at 1080 lines)
    assert!(style.size / 1080.0 >= 0.05, "size {}", style.size);
    // pages as the preset's grouping makes them: up to 12 characters a line, two lines
    for text in ["hi", "nobody tells\nyou about it", "this is how\nwe changed it", "I just wanna\nsay thanks", "MOMENTARILY"] {
        let o = render_caption(&cap(text), &style, 1080, 1920).expect("draws");
        let (x0, y0, x1, y1) = (o.x as f32, o.y as f32, (o.x + o.w as i32) as f32, (o.y + o.h as i32) as f32);
        eprintln!("{text:?}: [{x0},{y0} - {x1},{y1}] size {}", style.size);
        // the box includes the outline and shadow margin; the text wraps inside 90 % of the width
        assert!(x0 >= 0.0 && x1 <= 1080.0, "{text:?} runs off the frame: {x0}..{x1}");
        assert!(y0 >= 0.10 * 1920.0 && y1 <= 0.80 * 1920.0, "{text:?} under the app's bars: {y0}..{y1}");
        assert!(y0 >= 0.5 * 1920.0, "{text:?} sits over the speaker's face: {y0}");
    }
}
