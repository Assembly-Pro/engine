//! Number normalisation for caption text (display only: the transcript is never changed).
//!
//! Spoken numbers become one displayed token spanning the source words, e.g. "five thousand
//! dollars" → "$5,000", "twenty five percent" → "25%", "three point five" → "3.5",
//! "nineteen ninety nine" → "1999", "March twenty first" → "March 21st". Rules are conservative:
//!
//! - a lone number word below ten stays a word ("one of the", "no one", "five reasons"), unless a
//!   percent/dollar word or a decimal point follows;
//! - single ordinals ("first", "second") stay words; compound ordinals ("twenty first") and
//!   ordinals from "eleventh" up become "21st"/"15th" only in a date context (after a month name,
//!   before "century", or before "of" + month);
//! - a teen/twenty pair ("nineteen ninety nine", "twenty twenty one") reads as a year; it needs a
//!   year word before it ("in", "since", …) unless it starts with eighteen, nineteen or twenty, and
//!   it is left alone when money/percent follows ("nineteen ninety nine dollars");
//! - a run of numbers that does not form one number ("nine eleven", "twenty four seven") is left
//!   alone; punctuation inside a number ("five, thousand") or a speaker change ends it;
//! - "a" counts as one only before "hundred"/"thousand" ("a million" stays words);
//! - "N million/billion/trillion" keeps the scale word ("$5 million", "2.5 billion");
//! - digits a transcriber already wrote are kept, and only merged when a scale, percent or dollar
//!   word follows ("5 thousand" → "5,000", "25 percent" → "25%").
//!
//! English only: the caller decides with [`is_english`].

use std::ops::Range;

use assembly_time::Tick;

use super::SeqWord;

/// One displayed caption token: a word, or several source words merged (a normalised number).
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionToken {
    pub text: String,
    /// Sequence time: first source word's start to last source word's end.
    pub start: Tick,
    pub end: Tick,
    /// The source word index range it shows.
    pub words: Range<usize>,
}

/// Whether a transcript language code is English (`"en"`, `"en-US"`, `"english"`).
pub fn is_english(lang: &str) -> bool {
    let l = lang.trim().to_ascii_lowercase();
    l == "en" || l.starts_with("en-") || l.starts_with("en_") || l == "english"
}

/// Displayed tokens of `words`: one per word, or (with `numbers`) spoken numbers merged into one
/// token each (see the module docs). Every word is covered exactly once, in order.
pub fn caption_tokens(words: &[SeqWord], numbers: bool) -> Vec<CaptionToken> {
    let plain = |i: usize| CaptionToken { text: words[i].text.clone(), start: words[i].start, end: words[i].end, words: i..i + 1 };
    if !numbers {
        return (0..words.len()).map(plain).collect();
    }
    let ws: Vec<W> = words.iter().map(W::new).collect();
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < ws.len() {
        let (n, text) = number_at(&ws, i);
        let n = n.clamp(1, ws.len() - i);
        match text {
            Some(text) => out.push(CaptionToken { text, start: words[i].start, end: words[i + n - 1].end.max(words[i].start), words: i..i + n }),
            None => out.extend((i..i + n).map(plain)),
        }
        i += n;
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
enum Lex {
    Unit(u64),
    Teen(u64),
    Tens(u64),
    Hundred,
    Scale(u64, &'static str),
    Ord(u64),
    Digits { int: u64, frac: Option<String>, dollar: bool },
    A,
    And,
    Point,
    Percent,
    Per,
    Cent,
    Dollars,
    Other,
}

impl Lex {
    /// A number word (what may not directly follow a finished number).
    fn numeric(&self) -> bool {
        matches!(self, Lex::Unit(_) | Lex::Teen(_) | Lex::Tens(_) | Lex::Hundred | Lex::Scale(..) | Lex::Ord(_) | Lex::Digits { .. })
    }
}

/// A word split for matching: leading/trailing punctuation and its lexemes.
struct W {
    pre: String,
    core: String,
    post: String,
    speaker: Option<String>,
    lex: Vec<Lex>,
}

impl W {
    fn new(w: &SeqWord) -> W {
        let t = w.text.trim();
        let core_start = t.find(|c: char| c.is_alphanumeric() || c == '$').unwrap_or(t.len());
        let core_end = t.rfind(|c: char| c.is_alphanumeric()).map_or(core_start, |i| i + t[i..].chars().next().map_or(1, char::len_utf8));
        let core_end = core_end.max(core_start);
        let core = t[core_start..core_end].to_lowercase();
        W { pre: t[..core_start].to_string(), post: t[core_end..].to_string(), lex: lex_word(&core), core, speaker: w.speaker.clone() }
    }
}

fn lex_word(core: &str) -> Vec<Lex> {
    if let Some(d) = digits(core) {
        return vec![d];
    }
    let parts: Vec<&str> = core.split('-').collect();
    match parts.as_slice() {
        [p] => vec![lex_part(p)],
        [a, b] => match (lex_part(a), lex_part(b)) {
            (Lex::Tens(t), Lex::Unit(u)) if u > 0 => vec![Lex::Tens(t), Lex::Unit(u)],
            (Lex::Tens(t), Lex::Ord(o)) if (1..=9).contains(&o) => vec![Lex::Tens(t), Lex::Ord(o)],
            _ => vec![Lex::Other],
        },
        _ => vec![Lex::Other],
    }
}

const UNITS: [&str; 10] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
const TEENS: [&str; 10] = ["ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
const ORDS: [&str; 19] = [
    "first",
    "second",
    "third",
    "fourth",
    "fifth",
    "sixth",
    "seventh",
    "eighth",
    "ninth",
    "tenth",
    "eleventh",
    "twelfth",
    "thirteenth",
    "fourteenth",
    "fifteenth",
    "sixteenth",
    "seventeenth",
    "eighteenth",
    "nineteenth",
];
const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
/// Words after which a number reads as a year.
const YEAR_CONTEXT: [&str; 10] = ["in", "since", "by", "until", "till", "from", "year", "circa", "of", "around"];

fn pos(list: &[&str], w: &str) -> Option<u64> {
    list.iter().position(|x| *x == w).map(|i| i as u64)
}

fn lex_part(p: &str) -> Lex {
    if let Some(v) = pos(&UNITS, p) {
        return Lex::Unit(v);
    }
    if let Some(v) = pos(&TEENS, p) {
        return Lex::Teen(10 + v);
    }
    if let Some(v) = pos(&TENS, p) {
        return Lex::Tens(20 + 10 * v);
    }
    if let Some(v) = pos(&ORDS, p) {
        return Lex::Ord(1 + v);
    }
    match p {
        "twentieth" => Lex::Ord(20),
        "thirtieth" => Lex::Ord(30),
        "hundred" => Lex::Hundred,
        "thousand" => Lex::Scale(1_000, "thousand"),
        "million" => Lex::Scale(1_000_000, "million"),
        "billion" => Lex::Scale(1_000_000_000, "billion"),
        "trillion" => Lex::Scale(1_000_000_000_000, "trillion"),
        "a" => Lex::A,
        "and" => Lex::And,
        "point" => Lex::Point,
        "percent" => Lex::Percent,
        "per" => Lex::Per,
        "cent" => Lex::Cent,
        "dollars" | "dollar" => Lex::Dollars,
        _ => Lex::Other,
    }
}

/// `5`, `5000`, `5,000`, `3.5`, `$5` (at most 15 integer digits).
fn digits(s: &str) -> Option<Lex> {
    let (dollar, s) = match s.strip_prefix('$') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let (int, frac) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let all_digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    if frac.is_some_and(|f| !all_digits(f)) {
        return None;
    }
    let groups: Vec<&str> = int.split(',').collect();
    let ok = match groups.as_slice() {
        [g] => all_digits(g),
        [first, rest @ ..] => all_digits(first) && first.len() <= 3 && rest.iter().all(|g| all_digits(g) && g.len() == 3),
        [] => false,
    };
    let joined: String = groups.concat();
    if !ok || joined.len() > 15 {
        return None;
    }
    Some(Lex::Digits { int: joined.parse().ok()?, frac: frac.map(str::to_string), dollar })
}

#[derive(Clone, Copy, PartialEq)]
enum Last {
    Start,
    A,
    Unit,
    Teen,
    Tens,
    TensUnit,
    Hundred,
    Scale,
    And,
    Digits,
}

/// What a finished number shows.
struct Num {
    /// Lexemes used.
    used: usize,
    value: u64,
    frac: Option<String>,
    /// "N million": the multiplier and scale word when the number ends on a big scale word.
    tail: Option<(u64, &'static str)>,
    ordinal: bool,
    dollar: bool,
    /// "nineteen hundred"-style group (reads as a year when nothing follows).
    teen_hundred: bool,
    /// Only digits a transcriber wrote, nothing merged.
    bare_digits: bool,
}

fn cardinal(l: &[Lex]) -> Option<Num> {
    let (mut total, mut cur, mut k) = (0u64, 0u64, 0usize);
    let mut last = Last::Start;
    let mut last_scale = u64::MAX;
    let mut tail = None;
    let mut ordinal = false;
    let (mut frac, mut dollar) = (None, false);
    let mut teen_hundred = false;
    let opens = |x: Option<&Lex>| matches!(x, Some(Lex::Hundred | Lex::Scale(1_000, _)));
    let word_after_and = |x: Option<&Lex>| matches!(x, Some(Lex::Teen(_) | Lex::Tens(_))) || matches!(x, Some(Lex::Unit(u)) if *u > 0);
    while let Some(x) = l.get(k) {
        let group_start = matches!(last, Last::Start | Last::Hundred | Last::Scale | Last::And);
        let next = match (last, x) {
            (Last::Start, Lex::A) if opens(l.get(k + 1)) => {
                cur = 1;
                Last::A
            }
            (Last::Start, Lex::Digits { int, frac: f, dollar: d }) => {
                cur = *int;
                frac = f.clone();
                dollar = *d;
                Last::Digits
            }
            (_, Lex::Unit(v)) if group_start && (last == Last::Start || *v > 0) => {
                cur += v;
                Last::Unit
            }
            (_, Lex::Teen(v)) if group_start => {
                cur += v;
                Last::Teen
            }
            (_, Lex::Tens(v)) if group_start => {
                cur += v;
                Last::Tens
            }
            (Last::Tens, Lex::Unit(v)) if *v > 0 => {
                cur += v;
                Last::TensUnit
            }
            (Last::Tens, Lex::Ord(v)) if (1..=9).contains(v) => {
                cur += v;
                ordinal = true;
                k += 1;
                break;
            }
            (Last::A | Last::Unit | Last::Teen | Last::Tens | Last::TensUnit, Lex::Hundred) if cur > 0 && cur < 100 => {
                teen_hundred = total == 0 && last == Last::Teen;
                cur *= 100;
                Last::Hundred
            }
            (Last::A | Last::Unit | Last::Teen | Last::Tens | Last::TensUnit | Last::Hundred | Last::Digits, Lex::Scale(s, name))
                if *s < last_scale && cur > 0 && (frac.is_none() || *s >= 1_000_000) =>
            {
                tail = (total == 0 && *s >= 1_000_000).then_some((cur, *name));
                total = total.saturating_add(cur.saturating_mul(*s));
                cur = 0;
                last_scale = *s;
                Last::Scale
            }
            (Last::Hundred | Last::Scale, Lex::And) if word_after_and(l.get(k + 1)) => Last::And,
            (Last::Unit | Last::Teen | Last::Tens | Last::TensUnit, Lex::Point) if total == 0 && matches!(l.get(k + 1), Some(Lex::Unit(_))) => {
                let mut f = String::new();
                k += 1;
                while let Some(Lex::Unit(d)) = l.get(k) {
                    f.push(char::from(b'0' + *d as u8));
                    k += 1;
                }
                frac = Some(f);
                // a big scale may still follow ("two point five million")
                last = Last::Digits;
                continue;
            }
            _ => break,
        };
        if next != Last::Scale && next != Last::And {
            tail = None;
        }
        last = next;
        k += 1;
    }
    if k == 0 || last == Last::A || last == Last::And {
        return None;
    }
    let bare_digits = k == 1 && matches!(l[0], Lex::Digits { .. });
    Some(Num { used: k, value: total.saturating_add(cur), frac, tail, ordinal, dollar, teen_hundred, bare_digits })
}

/// "nineteen ninety nine", "twenty twenty one", "twenty ten": (year, lexemes used, starts with
/// eighteen/nineteen/twenty).
fn year_pair(l: &[Lex]) -> Option<(u64, usize, bool)> {
    let a = match l.first()? {
        Lex::Teen(v) if *v >= 11 => *v,
        Lex::Tens(20) => 20,
        _ => return None,
    };
    let (b, used) = match (l.get(1)?, l.get(2)) {
        (Lex::Tens(t), Some(Lex::Unit(u))) if *u > 0 => (t + u, 3),
        (Lex::Tens(t), _) => (*t, 2),
        (Lex::Teen(t), _) if a == 20 => (*t, 2),
        _ => return None,
    };
    if matches!(l.get(used), Some(Lex::Hundred | Lex::Scale(..))) {
        return None;
    }
    Some((a * 100 + b, used, (18..=20).contains(&a)))
}

fn group(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn ordinal_suffix(v: u64) -> &'static str {
    match (v % 10, v % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    }
}

/// The number starting at word `i`: (words used, merged text). `None` text keeps those words as
/// they are.
fn number_at(ws: &[W], i: usize) -> (usize, Option<String>) {
    // lexemes of the candidate run, each with its word index
    let mut l: Vec<Lex> = Vec::new();
    let mut at: Vec<usize> = Vec::new();
    for (j, w) in ws.iter().enumerate().skip(i) {
        if j > i && (w.speaker != ws[i].speaker || !w.pre.is_empty()) || w.lex == [Lex::Other] {
            break;
        }
        for x in &w.lex {
            l.push(x.clone());
            at.push(j);
        }
        if !w.post.is_empty() {
            break;
        }
    }
    let words_of = |lexes: usize| if lexes == 0 { 1 } else { at[lexes - 1] + 1 - i };
    let prev = i.checked_sub(1).map(|p| ws[p].core.as_str());
    let year_ctx = prev.is_some_and(|p| YEAR_CONTEXT.contains(&p));
    let month_before = prev.is_some_and(|p| MONTHS.contains(&p));
    let date_after = |n: usize| {
        let w = |k: usize| ws.get(i + n + k).map(|w| w.core.as_str());
        w(0) == Some("century") || (w(0) == Some("of") && w(1).is_some_and(|m| MONTHS.contains(&m)))
    };
    let money_or_percent = |k: usize| matches!(l.get(k), Some(Lex::Percent | Lex::Per | Lex::Dollars | Lex::Point));

    if let Some((year, used, strong)) = year_pair(&l) {
        let n = words_of(used);
        if money_or_percent(used) || !(strong || year_ctx) || l.get(used).is_some_and(Lex::numeric) {
            return (n, None);
        }
        return (n, Some(format!("{}{}{}", ws[i].pre, year, ws[i + n - 1].post)));
    }
    if let Some(Lex::Ord(v)) = l.first() {
        return match *v >= 11 && (month_before || date_after(1)) {
            true => (1, Some(format!("{}{}{}{}", ws[i].pre, v, ordinal_suffix(*v), ws[i].post))),
            false => (1, None),
        };
    }
    let Some(num) = cardinal(&l) else { return (1, None) };
    let mut k = num.used;
    // a run of numbers that is not one number ("nine eleven") stays as it is
    if l.get(k).is_some_and(Lex::numeric) {
        let run = l.iter().take_while(|x| x.numeric() || matches!(x, Lex::A | Lex::And | Lex::Point)).count();
        return (words_of(run.max(k)), None);
    }
    let n_core = words_of(k);
    if num.ordinal {
        let text = format!("{}{}{}{}", ws[i].pre, num.value, ordinal_suffix(num.value), ws[i + n_core - 1].post);
        return (n_core, (month_before || date_after(n_core)).then_some(text));
    }
    let mut suffix = "";
    let mut dollar = num.dollar;
    match (l.get(k), l.get(k + 1)) {
        (Some(Lex::Percent), _) => {
            suffix = "%";
            k += 1;
        }
        (Some(Lex::Per), Some(Lex::Cent)) => {
            suffix = "%";
            k += 2;
        }
        (Some(Lex::Dollars), _) if !dollar => {
            dollar = true;
            k += 1;
        }
        _ => {}
    }
    let n = words_of(k);
    let merged = suffix.is_empty() && dollar == num.dollar;
    if merged && (num.bare_digits || (n == 1 && num.frac.is_none() && num.value < 10)) {
        return (n, None);
    }
    let mut frac = num.frac.clone();
    if dollar
        && suffix.is_empty()
        && num.tail.is_none()
        && let Some(f) = frac.as_mut().filter(|f| f.len() == 1)
    {
        f.push('0');
    }
    let body = match num.tail {
        Some((m, word)) => {
            let m = match &frac {
                Some(f) => format!("{m}.{f}"),
                None => group(m),
            };
            format!("{m} {word}")
        }
        None => {
            let year = merged && (1000..2100).contains(&num.value) && frac.is_none() && (num.teen_hundred || year_ctx);
            let int = if year || num.value < 1000 { num.value.to_string() } else { group(num.value) };
            match &frac {
                Some(f) => format!("{int}.{f}"),
                None => int,
            }
        }
    };
    let cash = if dollar { "$" } else { "" };
    (n, Some(format!("{}{cash}{body}{suffix}{}", ws[i].pre, ws[i + n - 1].post)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::{ClipId, ItemId};

    fn words(s: &str) -> Vec<SeqWord> {
        s.split(' ')
            .enumerate()
            .map(|(i, t)| SeqWord {
                text: t.to_string(),
                start: Tick(i as i64 * 100),
                end: Tick(i as i64 * 100 + 80),
                clip: ClipId(1),
                item: ItemId(1),
                index: i,
                track: 0,
                speaker: None,
                confidence: 1.0,
            })
            .collect()
    }

    fn norm(s: &str) -> String {
        caption_tokens(&words(s), true).iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn money_percent_and_decimals() {
        assert_eq!(norm("it cost five thousand dollars."), "it cost $5,000.");
        assert_eq!(norm("about twenty five percent of us"), "about 25% of us");
        assert_eq!(norm("twenty-five per cent"), "25%");
        assert_eq!(norm("three point five"), "3.5");
        assert_eq!(norm("pi is three point one four"), "pi is 3.14");
        assert_eq!(norm("five percent"), "5%");
        assert_eq!(norm("zero point five"), "0.5");
        assert_eq!(norm("two point five million dollars"), "$2.5 million");
        assert_eq!(norm("five million users"), "5 million users");
        assert_eq!(norm("three point five dollars"), "$3.50");
        assert_eq!(norm("one hundred percent"), "100%");
        assert_eq!(norm("fifteen hundred dollars"), "$1,500");
    }

    #[test]
    fn cardinals() {
        assert_eq!(norm("a hundred reasons"), "100 reasons");
        assert_eq!(norm("one hundred and five people"), "105 people");
        assert_eq!(norm("two hundred fifty thousand"), "250,000");
        assert_eq!(norm("five million two hundred thousand"), "5,200,000");
        assert_eq!(norm("a thousand and one nights"), "1,001 nights");
        assert_eq!(norm("twenty people"), "20 people");
        assert_eq!(norm("I turned forty."), "I turned 40.");
        assert_eq!(norm("ten"), "10");
        assert_eq!(norm("three hundred and counting"), "300 and counting");
    }

    #[test]
    fn years_and_dates() {
        assert_eq!(norm("back in nineteen ninety nine"), "back in 1999");
        assert_eq!(norm("nineteen ninety-nine was wild"), "1999 was wild");
        assert_eq!(norm("twenty twenty one"), "2021");
        assert_eq!(norm("since twenty ten"), "since 2010");
        assert_eq!(norm("in fifteen twenty"), "in 1520");
        assert_eq!(norm("in two thousand five"), "in 2005");
        assert_eq!(norm("in nineteen hundred"), "in 1900");
        assert_eq!(norm("March twenty first"), "March 21st");
        assert_eq!(norm("the twenty-second of may"), "the 22nd of may");
        assert_eq!(norm("the twenty first century"), "the 21st century");
        assert_eq!(norm("June fifteenth"), "June 15th");
        assert_eq!(norm("May thirtieth"), "May 30th");
    }

    #[test]
    fn digits_from_the_transcriber() {
        assert_eq!(norm("$5,000 is a lot"), "$5,000 is a lot");
        assert_eq!(norm("25 percent"), "25%");
        assert_eq!(norm("5 thousand dollars"), "$5,000");
        assert_eq!(norm("$5 thousand"), "$5,000");
        assert_eq!(norm("5000 dollars"), "$5,000");
        assert_eq!(norm("in 2019 we"), "in 2019 we");
        assert_eq!(norm("3.5 million"), "3.5 million");
        assert_eq!(norm("5 6 7"), "5 6 7");
    }

    #[test]
    fn normal_words_are_not_mangled() {
        for s in [
            "one of the best",
            "no one knows",
            "the one thing",
            "five reasons",
            "first of all",
            "a second chance",
            "the twenty first time",
            "a million reasons",
            "thousands of people",
            "a lot of hundreds",
            "the point is",
            "nine eleven",
            "twenty four seven",
            "one two three four",
            "one and only",
            "someone said one-off",
            "five, thousand",
            "fifteen twenty",
            "nineteen ninety nine dollars",
            "ten fifteen",
            "eight",
            "first",
            "per cent",
        ] {
            assert_eq!(norm(s), s, "{s}");
        }
    }

    #[test]
    fn merged_token_spans_its_words_and_everything_is_covered_once() {
        let w = words("I paid five thousand dollars today");
        let t = caption_tokens(&w, true);
        assert_eq!(t.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["I", "paid", "$5,000", "today"]);
        assert_eq!(t[2].words, 2..5);
        assert_eq!((t[2].start, t[2].end), (w[2].start, w[4].end));
        let all: Vec<usize> = t.iter().flat_map(|t| t.words.clone()).collect();
        assert_eq!(all, (0..w.len()).collect::<Vec<_>>());
        // off: one token per word, text untouched
        let off = caption_tokens(&w, false);
        assert_eq!(off.len(), w.len());
        assert_eq!(off[2].text, "five");
    }

    #[test]
    fn a_speaker_change_or_capital_punctuation_ends_a_number() {
        let mut w = words("five thousand");
        w[1].speaker = Some("B".into());
        let t: Vec<String> = caption_tokens(&w, true).into_iter().map(|t| t.text).collect();
        assert_eq!(t, ["five", "thousand"]);
        assert_eq!(norm("(twenty five percent)"), "(25%)");
        assert_eq!(norm("Twenty-five."), "25.");
    }

    #[test]
    fn english_gate() {
        assert!(is_english("en") && is_english("EN-us") && is_english("english"));
        assert!(!is_english("es") && !is_english("") && !is_english("de"));
    }
}
