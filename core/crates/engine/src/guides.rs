//! The AI's "start here" guides (docs/agents.md): `guide.editing` (timeline editing) and `guide.motion`
//! (2D motion graphics). Each is a short text (under ~2.5k tokens) with the commands that cover most work, their
//! units, gotchas and one worked example, read before the long catalogs (`command.list`, `podcast.graphic.commands`).
use serde_json::json;

use crate::commands::{CommandSpec, always};

pub(crate) const EDITING: &str = include_str!("guides/editing.md");
pub(crate) const MOTION: &str = include_str!("guides/motion.md");
/// `guide.motion {topic}`: sub-guides read only when the task needs them.
/// `guide.editing {topic}`: the job router and one page per job (each ends with the shared basics).
const ROUTER: &str = include_str!("guides/jobs/router.md");
const BASICS: &str = include_str!("guides/jobs/basics.md");
const JOBS: &[(&str, &str)] = &[
    ("cut", include_str!("guides/jobs/cut.md")),
    ("interview", include_str!("guides/jobs/interview.md")),
    ("clips", include_str!("guides/jobs/clips.md")),
    ("shorts", include_str!("guides/jobs/shorts.md")),
    ("narration", include_str!("guides/jobs/narration.md")),
    ("revise", include_str!("guides/jobs/revise.md")),
    ("looks", include_str!("guides/jobs/looks.md")),
    ("graphics", include_str!("guides/jobs/graphics.md")),
];
const HANDCUT: &str = include_str!("guides/jobs/handcut.md");
/// The text of `guide.editing {topic}`: `jobs` = the router, a job name = its page + the basics.
pub fn editing_topic(t: &str) -> Option<String> {
    let t = t.to_ascii_lowercase();
    match t.as_str() {
        "jobs" | "router" | "start" => Some(ROUTER.to_string()),
        "handcut" => Some(HANDCUT.to_string()),
        _ => JOBS.iter().find(|(k, _)| *k == t).map(|(_, g)| format!("{g}{BASICS}")),
    }
}
/// The job names `guide.editing {topic}` knows.
pub fn job_names() -> Vec<&'static str> {
    JOBS.iter().map(|(k, _)| *k).collect()
}
const MOTION_TOPICS: &[(&str, &str)] = &[("webpage", include_str!("guides/motion-webpage.md")), ("3d", include_str!("guides/motion-3d.md"))];

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "guide.editing",
            label: "Editing Guide",
            menu: &[],
            shortcut: None,
            params: "{topic?: jobs (the job list) | cut | interview | clips | shorts | narration | revise | looks | graphics | handcut} -> {guide}; read-only. Start here for editing footage: copy-paste recipes (tight cut, best takes, two-camera switch, 9:16, captions, titles, stills), the checks, revising in place",
            enabled: always,
            run: |_, p| match p.get("topic").and_then(|t| t.as_str()) {
                None => Ok(json!({"guide": EDITING})),
                Some(t) => editing_topic(t)
                    .map(|g| json!({"guide": g}))
                    .ok_or_else(|| crate::commands::bad("guide.editing", format!("unknown topic `{t}` (jobs, {}, handcut)", job_names().join(", ")))),
            },
            journal: false,
        },
        CommandSpec {
            id: "guide.motion",
            label: "Motion Graphics Guide",
            menu: &[],
            shortcut: None,
            params: "{topic?: webpage (rebuild an HTML/CSS/SVG page as layers) | 3d (cameras, lights, depth)} -> {guide}; read-only. Start here for motion graphics: make, batch layer commands, property paths, easing, nested comps, the still check, one worked example, revising in place",
            enabled: always,
            run: |_, p| match p.get("topic").and_then(|t| t.as_str()) {
                None => Ok(json!({"guide": MOTION})),
                Some(t) => MOTION_TOPICS
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(t))
                    .map(|(_, g)| json!({"guide": g}))
                    .ok_or_else(|| crate::commands::bad("guide.motion", format!("unknown topic `{t}` (webpage, 3d)"))),
            },
            journal: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    /// Agents design every title, card, lower third, hook and end card as code (`replay`); the editor Chat's
    /// one-step `graphics.make.*` looks stay in Chat's own action tree, never in the guides (product decision, 2026-11-30).
    #[test]
    fn agent_guides_route_graphics_to_code_not_make_commands() {
        let pages = [super::EDITING, super::ROUTER, super::BASICS, super::HANDCUT].into_iter().chain(super::JOBS.iter().map(|(_, g)| *g));
        for page in pages {
            let agent_part = page.split("## In Chat").next().unwrap();
            assert!(
                !agent_part.contains("graphics.make.") && !agent_part.contains("style=auto"),
                "a guide sends agents to a built-in title look:\n{agent_part}"
            );
        }
        let page = super::editing_topic("graphics").unwrap();
        assert!(page.contains("renderAt(t)") && page.contains(" page /abs/"), "the graphics page has the code + page example");
        // the example starts safe (10% in, a shaded backdrop) so a first design passes the check; sound is set once
        assert!(page.contains("left:192px;right:192px") && page.contains("id=\"shade\"") && page.contains("sound dialogue="), "{page}");
        assert!(super::editing_topic("looks").unwrap().contains("exec guide graphics"), "looks points to the graphics page");
        for id in ["graphics.make.title", "graphics.make.lowerThird", "graphics.make.endCard", "graphics.style"] {
            assert!(crate::deprecated::instead(id).is_some(), "{id} is still offered to agents");
            assert!(crate::commands::find(id).is_some(), "{id} must keep running for the editor's Chat");
        }
    }

    /// Chat reads these guides (assistant-prompt.js), so each has an "In Chat" section, and every command it
    /// names there runs in Chat without leaving the app (no `outward` kind, which always asks the user).
    #[test]
    fn chat_section_names_only_in_app_commands() {
        for (name, text) in [("editing", super::EDITING), ("motion", super::MOTION)] {
            let chat = text.split("## In Chat").nth(1).unwrap_or_else(|| panic!("guide.{name} has no In Chat section"));
            let chat = chat.split("\n## ").next().unwrap();
            assert!(chat.contains("assistant.frameGrab"), "guide.{name}: Chat looks with assistant.frameGrab");
            for id in chat.split('`').skip(1).step_by(2).map(|t| t.split([' ', '{']).next().unwrap_or("")) {
                assert_ne!(crate::podcast_assistant::kinds::kind(id), Some("outward"), "guide.{name} sends Chat to `{id}`");
            }
        }
    }
}
