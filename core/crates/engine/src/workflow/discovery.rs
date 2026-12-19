//! Metadata-only matching. Selection grants no execution authority and loads no skill bodies.
use super::skills::SkillMetadata;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DiscoveryRequest {
    pub objective: String,
    pub content_kinds: Vec<String>,
    pub include_skills: Vec<String>,
    pub exclude_skills: Vec<String>,
    pub include_capabilities: Vec<String>,
    pub exclude_capabilities: Vec<String>,
    pub required_output_kinds: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CapabilityKind {
    Preparation,
    Native,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Availability {
    Available,
    Unavailable,
    Unknown,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeCapability {
    pub id: String,
    pub version: String,
    pub kind: CapabilityKind,
    pub availability: Availability,
    pub reason: Option<String>,
    pub proposal_allowed: bool,
    pub output_kinds: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillMatch {
    pub id: String,
    pub eligible: bool,
    pub pinned: bool,
    pub score: usize,
    pub matched_tags: Vec<String>,
    pub blockers: Vec<String>,
    pub omissions: Vec<String>,
    pub capability_versions: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DiscoveryResult {
    pub selected: Option<String>,
    pub shortlist: Vec<SkillMatch>,
    pub diagnostics: Vec<String>,
}
fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).map(str::to_lowercase).collect()
}
fn capability_problem(id: &str, capabilities: &[RuntimeCapability], request: &DiscoveryRequest) -> Option<String> {
    if request.exclude_capabilities.iter().any(|v| v == id) {
        return Some(format!("Capability {id} is excluded by the user"));
    }
    let mut entries = capabilities.iter().filter(|c| c.id == id);
    let Some(cap) = entries.next() else {
        return Some(format!("Required capability {id} is missing"));
    };
    if entries.next().is_some() {
        return Some(format!("Capability {id} has ambiguous runtime entries"));
    }
    if cap.availability != Availability::Available {
        return Some(format!("{:?} capability {id} is {:?}: {}", cap.kind, cap.availability, cap.reason.as_deref().unwrap_or("availability not established")));
    }
    if cap.kind == CapabilityKind::Native && !cap.proposal_allowed {
        return Some(format!("Native capability {id} is visible but not permitted for proposals"));
    }
    None
}
/// Lexical tag overlap ranks eligible guidance; it does not infer semantic content.
pub fn discover(skills: &[SkillMetadata], capabilities: &[RuntimeCapability], request: &DiscoveryRequest) -> DiscoveryResult {
    let objective = tokens(&request.objective);
    let mut result = DiscoveryResult::default();
    for id in request.include_skills.iter().chain(request.exclude_skills.iter()) {
        if !skills.iter().any(|s| &s.id == id) {
            result.diagnostics.push(format!("Unknown skill choice: {id}"));
        }
    }
    for skill in skills {
        let pinned = request.include_skills.contains(&skill.id);
        let mut row = SkillMatch {
            id: skill.id.clone(),
            eligible: true,
            pinned,
            score: 0,
            matched_tags: vec![],
            blockers: vec![],
            omissions: vec![],
            capability_versions: BTreeMap::new(),
        };
        if skills.iter().filter(|s| s.id == skill.id).count() != 1 {
            row.blockers.push("Duplicate skill identity".into());
        }
        if request.exclude_skills.contains(&skill.id) {
            row.blockers.push("Skill excluded by the user".into());
        }
        if !skill.input_tags.is_empty() && !skill.input_tags.iter().any(|k| request.content_kinds.contains(k)) {
            row.blockers.push(format!("Guidance requires one of these content kinds: {}", skill.input_tags.join(", ")));
        }
        for tag in &skill.goal_tags {
            let words = tokens(tag);
            if !words.is_empty() && words.is_subset(&objective) {
                row.matched_tags.push(tag.clone());
            }
        }
        row.matched_tags.sort();
        row.matched_tags.dedup();
        row.score = row.matched_tags.len();
        let required: BTreeSet<_> = skill.required_capabilities.iter().chain(request.include_capabilities.iter()).collect();
        for id in required {
            if let Some(reason) = capability_problem(id, capabilities, request) {
                row.blockers.push(reason);
            } else if let Some(cap) = capabilities.iter().find(|c| &c.id == id) {
                row.capability_versions.insert(id.clone(), cap.version.clone());
            }
        }
        for id in &skill.optional_capabilities {
            if let Some(reason) = capability_problem(id, capabilities, request) {
                row.omissions.push(format!("Optional step omitted: {reason}"));
            } else if let Some(cap) = capabilities.iter().find(|c| &c.id == id) {
                row.capability_versions.insert(id.clone(), cap.version.clone());
            }
        }
        for output in &request.required_output_kinds {
            if !skill.output_kinds.contains(output) {
                row.blockers.push(format!("Guidance does not support requested output kind {output}"));
            }
            let native = capabilities
                .iter()
                .filter(|c| c.kind == CapabilityKind::Native && c.output_kinds.contains(output))
                .find(|c| capability_problem(&c.id, capabilities, request).is_none());
            if let Some(cap) = native {
                row.capability_versions.insert(cap.id.clone(), cap.version.clone());
            } else {
                row.blockers
                    .push(format!("No available permitted native capability produces {output}; preparation artifacts do not establish native editability"));
            }
        }
        row.eligible = row.blockers.is_empty();
        result.shortlist.push(row);
    }
    result.shortlist.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.eligible.cmp(&a.eligible)).then(b.score.cmp(&a.score)).then(a.id.cmp(&b.id)));
    // An incompatible explicit pin remains blocked instead of silently picking another method.
    let pins = !request.include_skills.is_empty();
    result.selected = result.shortlist.iter().find(|m| m.eligible && if pins { m.pinned } else { m.score > 0 }).map(|m| m.id.clone());
    if result.selected.is_none() {
        result.diagnostics.push("No eligible guidance selected; refine the objective or resolve the reported requirements".into());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::skills::{LicenseStatus, SkillLicense, SkillSource};
    use super::*;
    fn skill(id: &str, inputs: &[&str], goals: &[&str]) -> SkillMetadata {
        SkillMetadata {
            id: id.into(),
            name: id.into(),
            description: "Fixture guidance".into(),
            source: SkillSource::Local { path: "fixture".into() },
            input_tags: inputs.iter().map(|s| (*s).into()).collect(),
            goal_tags: goals.iter().map(|s| (*s).into()).collect(),
            required_capabilities: vec![],
            optional_capabilities: vec![],
            output_kinds: vec![],
            license: SkillLicense { status: LicenseStatus::Declared, identifier: Some("MIT".into()), evidence: vec![] },
            references: vec![],
        }
    }
    fn cap(id: &str, kind: CapabilityKind) -> RuntimeCapability {
        RuntimeCapability {
            id: id.into(),
            version: "v1".into(),
            kind,
            availability: Availability::Available,
            reason: None,
            proposal_allowed: true,
            output_kinds: vec![],
        }
    }
    #[test]
    fn format_eligibility_does_not_assume_podcast_or_transcript() {
        let skills = vec![skill("stills", &["still", "text"], &["explain"]), skill("dialogue", &["transcript"], &["explain"])];
        for input in ["text", "still"] {
            let request = DiscoveryRequest { objective: "Explain this process".into(), content_kinds: vec![input.into()], ..Default::default() };
            assert_eq!(discover(&skills, &[], &request).selected.as_deref(), Some("stills"));
        }
        let request = DiscoveryRequest { objective: "Explain".into(), content_kinds: vec!["video".into()], ..Default::default() };
        assert_eq!(discover(&skills, &[], &request).selected, None);
        let request = DiscoveryRequest { content_kinds: vec!["transcript".into()], ..request };
        assert_eq!(discover(&skills, &[], &request).selected.as_deref(), Some("dialogue"));
    }
    #[test]
    fn missing_preparation_forbidden_native_and_unknown_are_distinct() {
        let mut s = skill("diagram", &[], &["diagram"]);
        s.required_capabilities = vec!["fetch".into(), "native".into(), "uncertain".into()];
        let mut native = cap("native", CapabilityKind::Native);
        native.proposal_allowed = false;
        let mut unknown = cap("uncertain", CapabilityKind::Preparation);
        unknown.availability = Availability::Unknown;
        let result = discover(&[s], &[native, unknown], &DiscoveryRequest { objective: "diagram".into(), ..Default::default() });
        assert!(result.selected.is_none());
        let reasons = result.shortlist[0].blockers.join(";");
        assert!(reasons.contains("fetch is missing"));
        assert!(reasons.contains("not permitted"));
        assert!(reasons.contains("Unknown"));
    }
    #[test]
    fn optional_missing_steps_do_not_block_and_choices_override_ranking() {
        let mut first = skill("a", &[], &["chart", "explain"]);
        first.optional_capabilities = vec!["stock".into()];
        let second = skill("b", &[], &["explain"]);
        let mut request = DiscoveryRequest { objective: "Explain chart".into(), ..Default::default() };
        let result = discover(&[first.clone(), second.clone()], &[], &request);
        assert_eq!(result.selected.as_deref(), Some("a"));
        assert_eq!(result.shortlist[0].omissions.len(), 1);
        request.include_skills = vec!["b".into()];
        assert_eq!(discover(&[first.clone(), second.clone()], &[], &request).selected.as_deref(), Some("b"));
        request.exclude_skills = vec!["b".into()];
        assert!(discover(&[first.clone(), second.clone()], &[], &request).selected.is_none());
        request.include_skills.clear();
        request.exclude_skills = vec!["a".into()];
        assert_eq!(discover(&[first, second], &[], &request).selected.as_deref(), Some("b"));
    }
    #[test]
    fn preparation_output_does_not_prove_native_editability() {
        let mut s = skill("title", &[], &["title"]);
        s.output_kinds = vec!["editable_text".into()];
        let mut prep = cap("render", CapabilityKind::Preparation);
        prep.output_kinds = vec!["editable_text".into()];
        let request = DiscoveryRequest { objective: "title".into(), required_output_kinds: vec!["editable_text".into()], ..Default::default() };
        assert!(discover(std::slice::from_ref(&s), &[prep], &request).selected.is_none());
        let mut native = cap("scene", CapabilityKind::Native);
        native.output_kinds = vec!["editable_text".into()];
        let result = discover(&[s], &[native], &request);
        assert_eq!(result.selected.as_deref(), Some("title"));
        assert_eq!(result.shortlist[0].capability_versions.get("scene").map(String::as_str), Some("v1"));
    }
    #[test]
    fn explicit_capability_requirement_and_exclusion_are_authoritative() {
        let s = skill("craft", &[], &["explain"]);
        let mut request = DiscoveryRequest { objective: "explain".into(), include_capabilities: vec!["fetch".into()], ..Default::default() };
        assert!(discover(std::slice::from_ref(&s), &[], &request).selected.is_none());
        let capabilities = [cap("fetch", CapabilityKind::Preparation)];
        assert!(discover(std::slice::from_ref(&s), &capabilities, &request).selected.is_some());
        request.exclude_capabilities.push("fetch".into());
        assert!(discover(&[s], &capabilities, &request).selected.is_none());
    }
    #[test]
    fn metadata_only_matching_cannot_load_excluded_bodies_or_fake_semantics() {
        let excluded = skill("excluded", &[], &["chart"]);
        let plain = skill("plain", &[], &["chart"]);
        let request = DiscoveryRequest { objective: "A diagram about revenue".into(), exclude_skills: vec!["excluded".into()], ..Default::default() };
        // No package, body, filesystem path resolver or loader is accepted by discover.
        let result = discover(&[excluded, plain], &[], &request);
        assert!(result.selected.is_none()); // diagram is not transparently a lexical match for chart
        assert!(result.shortlist.iter().find(|m| m.id == "excluded").is_some_and(|m| !m.eligible));
    }
}
