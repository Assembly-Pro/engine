//! The plan for the next review round (the "quiz", Assembly Pro app design notes: review-vision-20261120.md step 3):
//! after Done reviewing, the AI turns a round's notes and flags into items the user checks, picks, answers and
//! approves. Every change an item makes is real engine commands, checked and dry-run before they are shown.
//!
//! A plan lives on the sequence that was reviewed (`Sequence::plans`, one per round, so reopening the quiz does not
//! ask the AI again). The version Approve makes records what changed (`Sequence::changes`) for the round screen.
//! Rules the user made from repeated answers are visible project settings (`Project::review_rules`).
//! All optional and skipped when unused, so files without them save byte-for-byte as before.

use assembly_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What kind of answer an item needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum PlanKind {
    /// A clear fix: it will be done unless unchecked.
    #[default]
    Do,
    /// A matter of taste: pick one of the options (or set it by hand).
    Pick,
    /// A vague note: answer the question.
    Ask,
    /// A structural change: pick how far to go, each with its cost.
    Big,
}

impl PlanKind {
    pub fn name(self) -> &'static str {
        match self {
            PlanKind::Do => "do",
            PlanKind::Pick => "pick",
            PlanKind::Ask => "ask",
            PlanKind::Big => "big",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "do" => PlanKind::Do,
            "pick" => PlanKind::Pick,
            "ask" => PlanKind::Ask,
            "big" => PlanKind::Big,
            _ => return None,
        })
    }
}

/// One option of a Pick, Ask or Big item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlanOption {
    pub label: String,
    /// A short tag for what kind of choice this is ("calm"), to notice a repeated preference.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
    /// `[{id, params}]`, checked and dry-run when the plan was made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Value>,
    /// Estimated cost in thousands of tokens.
    #[serde(default)]
    pub cost: u32,
    /// Why it cannot run (its commands failed the check), when it cannot.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub problem: String,
    /// A note option with no commands: the picture that shows the idea ({at_s?, show: camera|program, box?,
    /// missing?}, engine `review_note_visual::clean_still`). Null when none.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub still: Value,
    /// A note option's words that must be heard once it is made ("the GT3 RS"): the app checks the sequence
    /// transcript on the trial copy before offering it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heard: Vec<String>,
    /// A note option that takes material out on purpose (the edit gets shorter).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removes: bool,
}

/// One item of the plan, and the user's answer to it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlanItem {
    /// "i1", "i2"... unique in the plan.
    pub id: String,
    pub kind: PlanKind,
    /// The notes it answers (revision note ids).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_ids: Vec<u64>,
    /// The AI flags it answers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flag_ids: Vec<u64>,
    /// Where it is (sequence ticks); `whole` = the whole video.
    pub at: Tick,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// What will change, or what it is about.
    pub what: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// The question (Ask).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub question: String,
    /// What it is about, for repeated preferences ("lower third entrance").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub topic: String,
    /// The kind of object, plural ("Lower thirds"), for a rule's reach.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub object_kind: String,
    /// The change of a Do item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PlanOption>,
    /// Estimated cost in thousands of tokens (Do / Pick / Ask).
    #[serde(default)]
    pub cost: u32,
    /// Why a Do cannot run (its commands failed the check).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub problem: String,
    // The user's answer.
    /// A Do item is checked (on by default unless it cannot run).
    #[serde(default)]
    pub on: bool,
    /// The option picked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<usize>,
    /// "Or say it in your own words".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// "None of these": the user sets it by hand with the real control; the plan changes nothing for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
    /// How big a Chat note's change is (engine `review_plan::triage`, product decision 2026-11-30): "fix" (applied straight to the
    /// open timeline as one undo step), "direction" (scene alternatives to compare) or "version" (a new version of the
    /// edit). Empty for review-round items.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tier: String,
}

impl PlanItem {
    /// Still waiting for the user (Pick, Ask and Big need an answer).
    pub fn needs_answer(&self) -> bool {
        self.kind != PlanKind::Do && self.choice.is_none() && self.text.trim().is_empty() && !self.by_hand
    }
}

/// The plan for the round after `round`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ReviewPlan {
    /// Unique in the project (a version copy keeps it, so repeated answers are counted once).
    pub id: u64,
    /// The round it plans from (the next round is `round + 1`).
    pub round: u32,
    /// Unix seconds when it was made.
    #[serde(default)]
    pub made_at: i64,
    pub items: Vec<PlanItem>,
    /// The version Approve made, once approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_in: Option<u32>,
    /// The one follow-up request for what failed the check was made.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retried: bool,
    /// Its estimated cost in thousands of tokens (counted in the plan's estimate).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retry_cost: u32,
    /// Rule offers the user said "Not now" to (by topic).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declined: Vec<String>,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// One change a round made, kept on the version it made (for the round screen).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RoundChange {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flag_ids: Vec<u64>,
    pub at: Tick,
    pub label: String,
    /// The version it is in.
    pub version: u32,
    /// What happened: "changed", "failed" (with why), "byHand", "answered" (words for the next plan).
    pub outcome: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// How far a rule reaches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum RuleReach {
    /// This video (edit) only.
    #[default]
    Video,
    /// This kind of object, everywhere in the project.
    Kind,
    /// Everything in the project.
    All,
}

impl RuleReach {
    pub fn name(self) -> &'static str {
        match self {
            RuleReach::Video => "video",
            RuleReach::Kind => "kind",
            RuleReach::All => "all",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "video" => RuleReach::Video,
            "kind" => RuleReach::Kind,
            "all" => RuleReach::All,
            _ => return None,
        })
    }
}

/// A preference the user made a rule ("Lower third entrance: Fade and rise"), a visible project setting the plan
/// follows. Never written without the user's "Make it a rule".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ReviewRule {
    pub id: u64,
    pub topic: String,
    /// The option chosen, as it was labelled.
    pub choice: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
    pub reach: RuleReach,
    /// The object kind (reach Kind), plural.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub object_kind: String,
    /// The edit it belongs to (reach Video).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub edit: String,
    #[serde(default)]
    pub made_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_needs_an_answer_until_picked_answered_or_set_by_hand() {
        let mut i = PlanItem { kind: PlanKind::Pick, ..Default::default() };
        assert!(i.needs_answer());
        i.choice = Some(1);
        assert!(!i.needs_answer());
        let mut a = PlanItem { kind: PlanKind::Ask, text: "  ".into(), ..Default::default() };
        assert!(a.needs_answer());
        a.text = "Shorter".into();
        assert!(!a.needs_answer());
        let b = PlanItem { kind: PlanKind::Big, by_hand: true, ..Default::default() };
        assert!(!b.needs_answer());
        assert!(!PlanItem::default().needs_answer(), "a Do never waits");
    }

    #[test]
    fn a_plan_round_trips_and_skips_what_is_unused() {
        let plan =
            ReviewPlan { id: 7, round: 3, items: vec![PlanItem { id: "i1".into(), what: "x".into(), on: true, ..Default::default() }], ..Default::default() };
        let v = serde_json::to_value(&plan).unwrap();
        assert!(v.get("approved_in").is_none() && v["items"][0].get("options").is_none() && v["items"][0].get("by_hand").is_none());
        assert_eq!(serde_json::from_value::<ReviewPlan>(v).unwrap(), plan);
        assert_eq!(PlanKind::from_name("big"), Some(PlanKind::Big));
        assert_eq!(RuleReach::from_name("kind").map(RuleReach::name), Some("kind"));
    }
}
