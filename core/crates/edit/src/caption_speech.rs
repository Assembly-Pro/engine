//! Speaker colours and swear-word censoring on a caption track (spec 097 items 20, 21).
//!
//! Both work through data only, so no renderer change is needed:
//! - **Speaker colours** put a colour in each caption's own override (`Caption::style.color`) and
//!   remember it per speaker in `CaptionTrack::speaker_colors`. A caption override that still
//!   equals its speaker's remembered colour is one these functions own; any other override is the
//!   user's and is never changed or removed.
//! - **Censoring** masks caption word text ("f***") and keeps the spoken word in
//!   `CaptionWord::uncensored`, so turning it off restores the word exactly. The caption text is
//!   rebuilt from the words (`Caption::sync_text`). The transcript and the audio are never touched
//!   (the audio beeper is the separate podcast censor edit, `podcast_decisions`).

use std::collections::BTreeMap;

use assembly_project::{Caption, CaptionTrack};

/// Default speaker colours: bright, distinct, readable on video with an outline. The first speaker
/// keeps the track's text colour; the next speakers take these in order (skipping colours close to
/// the track's text or active-word colour), cycling when there are more speakers.
pub const SPEAKER_PALETTE: [[u8; 4]; 6] = [
    [0xFF, 0xD4, 0x00, 0xFF], // yellow
    [0x4F, 0xD3, 0xFF, 0xFF], // cyan
    [0x6B, 0xE3, 0x8A, 0xFF], // green
    [0xFF, 0x7E, 0xB6, 0xFF], // pink
    [0xFF, 0x9F, 0x43, 0xFF], // orange
    [0xB7, 0x9C, 0xFF, 0xFF], // violet
];

/// Speakers of a track in order of first appearance (captions are sorted by start).
pub fn speakers(t: &CaptionTrack) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in t.captions.iter().filter_map(|c| c.speaker.as_ref()) {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(&b).take(3).map(|(x, y)| (i32::from(*x) - i32::from(*y)).abs()).sum::<i32>() < 120
}

/// Remove the colours `color_speakers` set (overrides still equal to their speaker's colour) and
/// forget the speaker colours. Returns how many captions changed.
pub fn uncolor_speakers(t: &mut CaptionTrack) -> usize {
    let map = std::mem::take(&mut t.speaker_colors);
    let mut n = 0;
    for c in &mut t.captions {
        if let (Some(sp), Some(col)) = (&c.speaker, c.style.color)
            && map.get(sp) == Some(&col)
        {
            c.style.color = None;
            n += 1;
        }
    }
    n
}

/// Give each speaker on the track its own text colour. Without `palette` the first speaker keeps
/// the track colour and the others take [`SPEAKER_PALETTE`]; with one, speaker k takes
/// `palette[k % len]`. Colours set by an earlier call are replaced; captions the user coloured are
/// left alone, as are styled (baked) captions. Returns (captions coloured, speakers coloured).
pub fn color_speakers(t: &mut CaptionTrack, palette: Option<&[[u8; 4]]>) -> (usize, usize) {
    uncolor_speakers(t);
    let mut map: BTreeMap<String, [u8; 4]> = BTreeMap::new();
    let names = speakers(t);
    match palette.filter(|p| !p.is_empty()) {
        Some(p) => {
            for (k, s) in names.iter().enumerate() {
                if let Some(c) = p.get(k % p.len()) {
                    map.insert(s.clone(), *c);
                }
            }
        }
        None => {
            // the text colour and the colours the look's spoken word and key words draw in
            let avoid: Vec<[u8; 4]> = std::iter::once(t.style.color).chain(t.style.active_look().color).chain(t.style.key.color).collect();
            let mut free: Vec<[u8; 4]> = SPEAKER_PALETTE.iter().copied().filter(|c| !avoid.iter().any(|a| near(*a, *c))).collect();
            if free.is_empty() {
                free = SPEAKER_PALETTE.to_vec();
            }
            for (k, s) in names.iter().enumerate().skip(1) {
                if let Some(c) = free.get((k - 1) % free.len()) {
                    map.insert(s.clone(), *c);
                }
            }
        }
    }
    let mut n = 0;
    for c in t.captions.iter_mut().filter(|c| c.media.is_empty() && c.style.color.is_none()) {
        if let Some(col) = c.speaker.as_ref().and_then(|s| map.get(s)) {
            c.style.color = Some(*col);
            n += 1;
        }
    }
    let speakers = map.len();
    t.speaker_colors = map;
    (n, speakers)
}

/// How a censored word is masked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CensorMode {
    /// Every letter a star: `****`.
    Stars,
    /// First letter kept (with its case), the rest stars: `F***`.
    #[default]
    First,
    /// A grawlix: `$#!%`.
    Symbol,
}

impl CensorMode {
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "stars" => Some(Self::Stars),
            "first" => Some(Self::First),
            "symbol" => Some(Self::Symbol),
            _ => None,
        }
    }
}

/// Endings a listed word may take ("fucking", "asses", "pissed").
const SUFFIXES: [&str; 9] = ["", "s", "es", "ed", "er", "ers", "ing", "in", "y"];

/// A swear-word list (see `censor_words.txt` for the format).
#[derive(Clone, Debug, Default)]
pub struct CensorList {
    whole: Vec<String>,
    inside: Vec<String>,
    never: Vec<String>,
}

impl CensorList {
    /// The default list (spec 008's beeper list plus a few compounds).
    pub fn default_words() -> Self {
        let mut l = Self::default();
        for line in include_str!("censor_words.txt").lines() {
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') {
                let _ = l.add(line);
            }
        }
        l
    }

    /// Add one entry: `word`, `*word*` (anywhere inside a word) or `!word` (never censor it).
    /// Letters only; case does not matter.
    pub fn add(&mut self, entry: &str) -> Result<(), String> {
        let e = entry.trim().to_lowercase();
        let (list, w) = if let Some(w) = e.strip_prefix('!') {
            (&mut self.never, w)
        } else if let Some(w) = e.strip_prefix('*').and_then(|w| w.strip_suffix('*')) {
            (&mut self.inside, w)
        } else {
            (&mut self.whole, e.as_str())
        };
        if w.is_empty() || !w.chars().all(char::is_alphabetic) {
            return Err(format!("`{entry}`: a censor word is letters only (`word`, `*word*` or `!word`)"));
        }
        let w = w.to_string();
        if !list.contains(&w) {
            list.push(w);
        }
        Ok(())
    }

    /// Whether a run of letters (any case) is a listed word.
    pub fn matches(&self, run: &str) -> bool {
        let r = run.to_lowercase();
        if self.never.contains(&r) {
            return false;
        }
        if self.inside.iter().any(|w| r.contains(w.as_str())) {
            return true;
        }
        self.whole.iter().any(|w| {
            let doubled = w.chars().last().map(|c| format!("{w}{c}"));
            [Some(w.clone()), doubled].into_iter().flatten().any(|base| r.strip_prefix(base.as_str()).is_some_and(|rest| SUFFIXES.contains(&rest)))
        })
    }

    /// `word` with each listed run of letters masked; None when nothing matched. Punctuation and
    /// other characters stay ("Shit," -> "S***,", "fuck-ups" -> "f***-ups").
    pub fn mask(&self, word: &str, mode: CensorMode) -> Option<String> {
        let mut out = String::with_capacity(word.len());
        let mut run = String::new();
        let mut hit = false;
        let mut flush = |run: &mut String, out: &mut String| {
            if !run.is_empty() && self.matches(run) {
                hit = true;
                out.push_str(&mask_run(run, mode));
            } else {
                out.push_str(run);
            }
            run.clear();
        };
        for ch in word.chars() {
            if ch.is_alphabetic() {
                run.push(ch);
            } else {
                flush(&mut run, &mut out);
                out.push(ch);
            }
        }
        flush(&mut run, &mut out);
        hit.then_some(out)
    }
}

fn mask_run(run: &str, mode: CensorMode) -> String {
    const GRAWLIX: [char; 6] = ['$', '#', '!', '%', '&', '@'];
    run.chars()
        .enumerate()
        .map(|(i, ch)| match mode {
            CensorMode::Stars => '*',
            CensorMode::First if i == 0 => ch,
            CensorMode::First => '*',
            CensorMode::Symbol => GRAWLIX.get(i % GRAWLIX.len()).copied().unwrap_or('*'),
        })
        .collect()
}

/// Censor one caption. Words censored earlier are masked again from their spoken text (so a new
/// mode applies to them); words already censored that no longer match stay censored. Returns how
/// many words changed.
pub fn censor_caption(c: &mut Caption, list: &CensorList, mode: CensorMode) -> usize {
    if !c.media.is_empty() {
        return 0;
    }
    let mut work = c.clone();
    work.ensure_words();
    let mut n = 0;
    for w in &mut work.words {
        let spoken = w.uncensored.clone().unwrap_or_else(|| w.text.clone());
        let Some(masked) = list.mask(&spoken, mode) else { continue };
        if masked != w.text {
            w.text = masked;
            w.uncensored = Some(spoken);
            n += 1;
        }
    }
    if n > 0 {
        work.sync_text();
        *c = work;
    }
    n
}

/// Censor every caption on a track. Returns (captions changed, words changed).
pub fn censor_track(t: &mut CaptionTrack, list: &CensorList, mode: CensorMode) -> (usize, usize) {
    let (mut cs, mut ws) = (0, 0);
    for c in &mut t.captions {
        let n = censor_caption(c, list, mode);
        if n > 0 {
            cs += 1;
            ws += n;
        }
    }
    (cs, ws)
}

/// Put every censored word on a track back. Returns (captions changed, words restored).
pub fn uncensor_track(t: &mut CaptionTrack) -> (usize, usize) {
    let (mut cs, mut ws) = (0, 0);
    for c in &mut t.captions {
        let mut n = 0;
        for w in &mut c.words {
            if let Some(s) = w.uncensored.take() {
                w.text = s;
                n += 1;
            }
        }
        if n > 0 {
            c.sync_text();
            cs += 1;
            ws += n;
        }
    }
    (cs, ws)
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::{CaptionFormat, ClipId, TrackId};
    use assembly_time::Tick;

    fn cap(id: u64, start: i64, text: &str, speaker: Option<&str>) -> Caption {
        let mut c = Caption {
            id: ClipId(id),
            start: Tick(start),
            duration: Tick(90),
            text: text.into(),
            speaker: speaker.map(Into::into),
            cue_id: None,
            settings: String::new(),
            media: Vec::new(),
            style: Default::default(),
            words: Vec::new(),
            untimed: false,
        };
        c.ensure_words();
        c.untimed = false;
        c
    }

    fn track(caps: Vec<Caption>) -> CaptionTrack {
        let mut t = CaptionTrack::new(TrackId(1), "C".into(), CaptionFormat::Subtitle);
        t.captions = caps;
        t
    }

    fn colors(t: &CaptionTrack) -> Vec<Option<[u8; 4]>> {
        t.captions.iter().map(|c| c.style.color).collect()
    }

    #[test]
    fn two_speakers_first_keeps_the_track_colour() {
        let mut t = track(vec![cap(1, 0, "hi", Some("Ana")), cap(2, 100, "yo", Some("Ben")), cap(3, 200, "ok", Some("Ana")), cap(4, 300, "x", None)]);
        let before = t.clone();
        assert_eq!(color_speakers(&mut t, None), (1, 1));
        assert_eq!(colors(&t), [None, Some(SPEAKER_PALETTE[0]), None, None]);
        assert_eq!(uncolor_speakers(&mut t), 1);
        assert_eq!(t, before, "off puts the track back exactly");
    }

    #[test]
    fn three_speakers_with_a_palette_and_user_colours_kept() {
        let red = [255, 0, 0, 255];
        let mut t = track(vec![cap(1, 0, "a", Some("S1")), cap(2, 100, "b", Some("S2")), cap(3, 200, "c", Some("S3")), cap(4, 300, "d", Some("S2"))]);
        t.captions[3].style.color = Some(red); // the user's own colour
        let p = [[1, 1, 1, 255], [2, 2, 2, 255]];
        assert_eq!(color_speakers(&mut t, Some(&p)), (3, 3));
        assert_eq!(colors(&t), [Some(p[0]), Some(p[1]), Some(p[0]), Some(red)]);
        // a second call replaces its own colours, never the user's
        assert_eq!(color_speakers(&mut t, None), (2, 2));
        assert_eq!(colors(&t), [None, Some(SPEAKER_PALETTE[0]), Some(SPEAKER_PALETTE[1]), Some(red)]);
        uncolor_speakers(&mut t);
        assert_eq!(colors(&t), [None, None, None, Some(red)]);
        assert!(t.speaker_colors.is_empty());
    }

    #[test]
    fn default_palette_skips_the_highlight_colour() {
        let mut t = track(vec![cap(1, 0, "a", Some("S1")), cap(2, 100, "b", Some("S2"))]);
        t.style.highlight = Some([255, 212, 0, 255]); // karaoke yellow
        color_speakers(&mut t, None);
        assert_eq!(colors(&t), [None, Some(SPEAKER_PALETTE[1])]);
    }

    fn m(s: &str) -> Option<String> {
        CensorList::default_words().mask(s, CensorMode::First)
    }

    #[test]
    fn censor_matches_whole_words_with_punctuation_and_endings() {
        assert_eq!(m("shit,").as_deref(), Some("s***,"));
        assert_eq!(m("Fuck!").as_deref(), Some("F***!"));
        assert_eq!(m("fucking").as_deref(), Some("f******"));
        assert_eq!(m("motherfucker.").as_deref(), Some("m***********."));
        assert_eq!(m("bullshit").as_deref(), Some("b*******"));
        assert_eq!(m("shitty").as_deref(), Some("s*****"));
        assert_eq!(m("asses").as_deref(), Some("a****"));
        assert_eq!(m("fuck-ups").as_deref(), Some("f***-ups"));
        assert_eq!(m("shit/fuck").as_deref(), Some("s***/f***"));
        assert_eq!(m("\"Bitch\"").as_deref(), Some("\"B****\""));
        for ok in ["Scunthorpe", "class", "assess", "hello", "passing", "cocky", "Dickens", "assassin", "pissarro", "$5,000.", ""] {
            assert_eq!(m(ok), None, "{ok}");
        }
        let l = CensorList::default_words();
        assert_eq!(l.mask("Shit", CensorMode::Stars).as_deref(), Some("****"));
        assert_eq!(l.mask("fuck?", CensorMode::Symbol).as_deref(), Some("$#!%?"));
    }

    #[test]
    fn custom_words_extend_and_exempt() {
        let mut l = CensorList::default_words();
        l.add("Damn").unwrap();
        l.add("!ass").unwrap();
        l.add("*crap*").unwrap();
        assert_eq!(l.mask("damned", CensorMode::First).as_deref(), Some("d*****"));
        assert_eq!(l.mask("ass", CensorMode::First), None);
        assert_eq!(l.mask("supercrappy", CensorMode::First).as_deref(), Some("s**********"));
        assert!(l.add("two words").is_err());
        assert!(l.add("f*ck").is_err());
        assert!(l.add("").is_err());
    }

    #[test]
    fn censor_track_and_off_restore_exactly() {
        let mut t = track(vec![cap(1, 0, "Oh shit, that's\nfucking great", None), cap(2, 100, "hello class", None)]);
        let before = t.clone();
        let l = CensorList::default_words();
        assert_eq!(censor_track(&mut t, &l, CensorMode::First), (1, 2));
        assert_eq!(t.captions[0].text, "Oh s***, that's\nf****** great");
        assert_eq!(t.captions[0].words[1].uncensored.as_deref(), Some("shit,"));
        assert_eq!(t.captions[1], before.captions[1], "nothing to censor: untouched");
        // a new mode re-masks from the spoken word; a repeat call changes nothing
        assert_eq!(censor_track(&mut t, &l, CensorMode::Symbol), (1, 2));
        assert_eq!(t.captions[0].text, "Oh $#!%, that's\n$#!%&@$ great");
        assert_eq!(censor_track(&mut t, &l, CensorMode::Symbol), (0, 0));
        assert_eq!(uncensor_track(&mut t), (1, 2));
        assert_eq!(t, before);
    }

    #[test]
    fn editing_a_censored_word_drops_its_original() {
        let mut c = cap(1, 0, "shit happens", None);
        censor_caption(&mut c, &CensorList::default_words(), CensorMode::First);
        c.set_text("stuff happens");
        assert_eq!(c.words[0].uncensored, None);
        let mut t = track(vec![c]);
        assert_eq!(uncensor_track(&mut t), (0, 0));
        assert_eq!(t.captions[0].text, "stuff happens");
    }
}
