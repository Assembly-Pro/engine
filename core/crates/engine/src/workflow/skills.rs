//! Text-only skill snapshots. Importing a package never executes its contents.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

const MAX_FILES: usize = 128;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_PACKAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillSource {
    Local { path: String },
    Github { repository: String, commit: String, package_path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseStatus {
    Unknown,
    Declared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillLicense {
    pub status: LicenseStatus,
    pub identifier: Option<String>,
    /// Package-relative paths to included evidence, such as LICENSE or NOTICE.
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillMetadata {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub input_tags: Vec<String>,
    pub goal_tags: Vec<String>,
    pub required_capabilities: Vec<String>,
    #[serde(default)]
    pub optional_capabilities: Vec<String>,
    #[serde(default)]
    pub output_kinds: Vec<String>,
    pub license: SkillLicense,
    /// Explicit inventory; only these references may be read by the assistant.
    pub references: Vec<String>,
}

/// Owned text bytes, independent of the original directory after import.
/// Serialize this record to persist it; call verify_digest after deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPackage {
    pub metadata: SkillMetadata,
    pub digest: String,
    pub files: BTreeMap<String, String>,
}

const MAX_LIBRARY_BYTES: usize = 8 * 1024 * 1024;
const MAX_LIBRARY_PACKAGES: usize = 32;

/// Active skill snapshots, persisted independently of any started workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    pub version: u32,
    pub packages: Vec<SkillPackage>,
}

impl Default for Library {
    fn default() -> Self {
        Self { version: 1, packages: Vec::new() }
    }
}

impl Library {
    fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.packages.len() > MAX_LIBRARY_PACKAGES {
            return Err("Unsupported skill library version or more than 32 active packages".into());
        }
        let mut ids = BTreeSet::new();
        for package in &self.packages {
            package.verify_digest()?;
            if !ids.insert(&package.metadata.id) {
                return Err(format!("Duplicate skill identity in library: {}", package.metadata.id));
            }
        }
        Ok(())
    }

    /// Validate before replacing the active snapshot; existing runs retain their own copies.
    pub fn install(&mut self, package: SkillPackage) -> Result<(), String> {
        self.validate()?;
        package.verify_digest()?;
        if let Some(index) = self.packages.iter().position(|p| p.metadata.id == package.metadata.id) {
            let existing = self.packages.get(index).ok_or("Skill library changed during install")?;
            let same_source = match (&existing.metadata.source, &package.metadata.source) {
                (SkillSource::Local { path: a }, SkillSource::Local { path: b }) => a == b,
                (SkillSource::Github { repository: a, package_path: ap, .. }, SkillSource::Github { repository: b, package_path: bp, .. }) => {
                    a == b && ap == bp
                }
                _ => false,
            };
            if !same_source {
                return Err("A skill with this identity is already installed from a different source".into());
            }
            let slot = self.packages.get_mut(index).ok_or("Skill library changed during install")?;
            *slot = package;
        } else {
            if self.packages.len() >= MAX_LIBRARY_PACKAGES {
                return Err("Skill library already has 32 active packages".into());
            }
            self.packages.push(package);
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let file = fs::File::open(path).map_err(|e| format!("Cannot open skill library: {e}"))?;
        if !file.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("Skill library must be a regular JSON file".into());
        }
        let mut bytes = Vec::new();
        file.take((MAX_LIBRARY_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| format!("Cannot read skill library: {e}"))?;
        if bytes.len() > MAX_LIBRARY_BYTES {
            return Err("Skill library exceeds 8 MiB".into());
        }
        let library: Self = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid skill library JSON: {e}"))?;
        library.validate()?;
        Ok(library)
    }

    /// Publish atomically in the destination directory; failures leave the previous file intact.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_SAVE: AtomicU64 = AtomicU64::new(0);
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_LIBRARY_BYTES {
            return Err("Skill library exceeds 8 MiB; previous file preserved".into());
        }
        let name = path.file_name().ok_or("Skill library path requires a filename")?;
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let mut temporary_name = name.to_os_string();
        temporary_name.push(format!(".{}-{}.tmp", std::process::id(), NEXT_SAVE.fetch_add(1, Ordering::Relaxed)));
        let temporary = parent.join(temporary_name);
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|e| format!("Cannot stage skill library: {e}"))?;
        let result = (|| {
            file.write_all(&bytes).map_err(|e| format!("Cannot write skill library: {e}"))?;
            file.sync_all().map_err(|e| format!("Cannot sync skill library: {e}"))?;
            drop(file);
            fs::rename(&temporary, path).map_err(|e| format!("Cannot publish skill library: {e}"))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

fn valid_path(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 1024
        || value.contains('\\')
        || value.contains('\0')
        || value.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        || Path::new(value).components().any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("Invalid package-relative path: {value:?}"));
    }
    Ok(())
}

fn validate_metadata(metadata: &SkillMetadata) -> Result<(), String> {
    if metadata.id.trim().is_empty() || metadata.name.trim().is_empty() || metadata.description.trim().is_empty() {
        return Err("Skill identity, name and description are required".into());
    }
    let encoded = serde_json::to_vec(metadata).map_err(|e| e.to_string())?;
    if encoded.len() > MAX_METADATA_BYTES {
        return Err("Skill metadata exceeds 64 KiB".into());
    }
    match &metadata.source {
        SkillSource::Local { path } if path.trim().is_empty() => {
            return Err("Local skill provenance requires a source path".into());
        }
        SkillSource::Github { repository, commit, package_path } => {
            let repo = repository.strip_prefix("https://github.com/").ok_or("GitHub provenance requires an https://github.com/ repository URL")?;
            let parts: Vec<_> = repo.split('/').collect();
            if parts.len() != 2
                || parts.iter().any(|part| {
                    part.is_empty() || *part == "." || *part == ".." || !part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
                })
            {
                return Err("GitHub provenance requires an owner/repository URL".into());
            }
            if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("GitHub provenance requires a full 40-character commit pin".into());
            }
            if !package_path.is_empty() {
                valid_path(package_path)?;
            }
        }
        _ => {}
    }
    match metadata.license.status {
        LicenseStatus::Declared if metadata.license.identifier.as_deref().is_none_or(|id| id.trim().is_empty()) => {
            return Err("Declared license requires an identifier".into());
        }
        LicenseStatus::Unknown if metadata.license.identifier.is_some() => {
            return Err("Unknown license must not claim an identifier".into());
        }
        _ => {}
    }
    let mut seen = BTreeSet::new();
    for reference in &metadata.references {
        valid_path(reference)?;
        if !reference.starts_with("references/")
            || !matches!(Path::new(reference).extension().and_then(|s| s.to_str()), Some("md" | "txt"))
            || !seen.insert(reference)
        {
            return Err(format!("Reference must be a unique Markdown/text file under references/: {reference}"));
        }
    }
    if metadata.references.len() > MAX_FILES - 3 {
        return Err("Too many skill reference files".into());
    }
    for evidence in &metadata.license.evidence {
        valid_path(evidence)?;
        if evidence != "LICENSE" && evidence != "NOTICE" && !seen.contains(evidence) {
            return Err(format!("License evidence is not in the package inventory: {evidence}"));
        }
    }
    Ok(())
}

fn read_text(root: &Path, relative: &str) -> Result<String, String> {
    valid_path(relative)?;
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        path.push(component);
        let metadata = fs::symlink_metadata(&path).map_err(|e| format!("Cannot inspect {relative}: {e}"))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("Symlinks are not allowed in skill packages: {relative}"));
        }
    }
    let metadata = fs::metadata(&path).map_err(|e| format!("Cannot inspect {relative}: {e}"))?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(format!("Skill file must be regular text no larger than 256 KiB: {relative}"));
    }
    let file = fs::File::open(&path).map_err(|e| format!("Cannot read {relative}: {e}"))?;
    let mut bytes = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| format!("Cannot read {relative}: {e}"))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!("Skill file exceeds 256 KiB: {relative}"));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("Skill file is not UTF-8: {relative}"))?;
    if text.contains('\0') {
        return Err(format!("Skill file contains binary NUL bytes: {relative}"));
    }
    Ok(text)
}

/// Read only the entry, explicitly inventoried text references, and LICENSE/NOTICE.
/// Other source files (including scripts) are never copied, read or executed.
pub fn import_local(root: &Path, metadata: SkillMetadata) -> Result<SkillPackage, String> {
    validate_metadata(&metadata)?;
    let root_meta = fs::symlink_metadata(root).map_err(|e| format!("Cannot inspect skill directory: {e}"))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err("Skill root must be a directory, not a symlink".into());
    }
    // Reject symlink ancestors as well as links within the package.
    for ancestor in root.ancestors() {
        if !ancestor.as_os_str().is_empty() && fs::symlink_metadata(ancestor).map_err(|e| e.to_string())?.file_type().is_symlink() {
            return Err("Skill directory must not have symlink ancestors".into());
        }
    }
    let mut inventory = vec!["SKILL.md".to_string()];
    inventory.extend(metadata.references.iter().cloned());
    for name in ["LICENSE", "NOTICE"] {
        match fs::symlink_metadata(root.join(name)) {
            Ok(_) => inventory.push(name.into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Cannot inspect {name}: {error}")),
        }
    }
    let mut files = BTreeMap::new();
    let mut total = 0usize;
    for name in inventory {
        let text = read_text(root, &name)?;
        total = total.checked_add(text.len()).ok_or("Skill byte count overflow")?;
        if total > MAX_PACKAGE_BYTES {
            return Err("Skill package exceeds 2 MiB".into());
        }
        files.insert(name, text);
    }
    SkillPackage::from_text(metadata, files)
}

impl SkillPackage {
    /// Create an owned snapshot from explicitly supplied text, without filesystem access.
    pub fn from_text(metadata: SkillMetadata, files: BTreeMap<String, String>) -> Result<Self, String> {
        let mut package = Self { metadata, digest: String::new(), files };
        package.validate_contents()?;
        package.digest = package.calculate_digest()?;
        Ok(package)
    }

    fn validate_contents(&self) -> Result<(), String> {
        validate_metadata(&self.metadata)?;
        if !self.files.contains_key("SKILL.md") || self.files.len() > MAX_FILES {
            return Err("Skill snapshot is missing its entry or exceeds the file limit".into());
        }
        let mut total = 0usize;
        for (path, text) in &self.files {
            valid_path(path)?;
            if path != "SKILL.md" && path != "LICENSE" && path != "NOTICE" && !self.metadata.references.contains(path) {
                return Err(format!("Uninventoried snapshot file: {path}"));
            }
            total = total.checked_add(text.len()).ok_or("Skill byte count overflow")?;
            if text.len() > MAX_FILE_BYTES || text.contains('\0') || total > MAX_PACKAGE_BYTES {
                return Err("Skill snapshot exceeds text/byte limits".into());
            }
        }
        for path in self.metadata.references.iter().chain(self.metadata.license.evidence.iter()) {
            if !self.files.contains_key(path) {
                return Err(format!("Missing inventoried skill file: {path}"));
            }
        }
        Ok(())
    }

    fn calculate_digest(&self) -> Result<String, String> {
        let bytes = serde_json::to_vec(&(&self.metadata, &self.files)).map_err(|e| e.to_string())?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    pub fn verify_digest(&self) -> Result<(), String> {
        self.validate_contents()?;
        if self.digest != self.calculate_digest()? {
            return Err("Skill snapshot digest mismatch".into());
        }
        Ok(())
    }

    pub fn read_entry(&self, max_bytes: usize) -> Result<&str, String> {
        self.read_file("SKILL.md", max_bytes)
    }

    pub fn read_reference(&self, path: &str, max_bytes: usize) -> Result<&str, String> {
        valid_path(path)?;
        if !self.metadata.references.iter().any(|reference| reference == path) {
            return Err("Reference is not in the selected skill inventory".into());
        }
        self.read_file(path, max_bytes)
    }

    fn read_file(&self, path: &str, max_bytes: usize) -> Result<&str, String> {
        self.verify_digest()?;
        let text = self.files.get(path).ok_or("Skill file is missing")?;
        if text.len() > max_bytes {
            return Err(format!("Skill text exceeds requested byte budget ({max_bytes}); no text returned"));
        }
        Ok(text)
    }
}

/// Original first-party guidance bundled as text; this performs no installation or I/O.
pub fn composition_guidance() -> Result<SkillPackage, String> {
    let metadata = SkillMetadata {
        id: "editable-composition-v1".into(),
        name: "Editable composition".into(),
        description: "Create and revise native editable compositions from text, images, video and existing transcripts".into(),
        source: SkillSource::Local { path: "bundled:editable-composition-v1".into() },
        input_tags: ["text", "image", "video", "transcript"].map(String::from).to_vec(),
        goal_tags: ["composition", "title", "explain", "diagram"].map(String::from).to_vec(),
        required_capabilities: vec!["podcast.graphic.importScene".into()],
        optional_capabilities: vec![],
        output_kinds: vec!["editable_composition".into()],
        license: SkillLicense { status: LicenseStatus::Declared, identifier: Some("MIT".into()), evidence: vec!["LICENSE".into()] },
        references: vec!["references/manual-edits.md".into()],
    };
    SkillPackage::from_text(
        metadata,
        BTreeMap::from([
            ("SKILL.md".into(), include_str!("bundled/SKILL.md").into()),
            ("references/manual-edits.md".into(), include_str!("bundled/references/manual-edits.md").into()),
            ("LICENSE".into(), include_str!("bundled/LICENSE").into()),
        ]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            // Canonical temp path avoids macOS /var -> /private/var aliases.
            let base = fs::canonicalize(std::env::temp_dir()).unwrap();
            let path = base.join(format!("appa-skill-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            fs::create_dir(path.join("references")).unwrap();
            fs::write(path.join("SKILL.md"), "Entry instructions").unwrap();
            fs::write(path.join("references/timing.md"), "Reference detail").unwrap();
            Self(path)
        }
        fn metadata(&self) -> SkillMetadata {
            SkillMetadata {
                id: "timing".into(),
                name: "Timing".into(),
                description: "Timing guidance".into(),
                source: SkillSource::Local { path: self.0.to_string_lossy().into_owned() },
                input_tags: vec!["transcript".into()],
                goal_tags: vec!["composition".into()],
                required_capabilities: vec!["assistant_preview".into()],
                optional_capabilities: vec![],
                output_kinds: vec!["editable_composition".into()],
                license: SkillLicense { status: LicenseStatus::Unknown, identifier: None, evidence: vec![] },
                references: vec!["references/timing.md".into()],
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn snapshot_is_pinned_serializable_and_references_are_on_demand() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("ignored.sh"), "exit 99").unwrap();
        let package = import_local(&fixture.0, fixture.metadata()).unwrap();
        assert_eq!(package.read_entry(100).unwrap(), "Entry instructions");
        assert!(!package.read_entry(100).unwrap().contains("Reference detail"));
        assert_eq!(package.read_reference("references/timing.md", 100).unwrap(), "Reference detail");
        assert!(package.read_reference("ignored.sh", 100).is_err());
        assert!(package.read_entry(3).is_err());
        assert_eq!(package.metadata.license.status, LicenseStatus::Unknown);
        fs::write(fixture.0.join("SKILL.md"), "Changed original").unwrap();
        assert_eq!(package.read_entry(100).unwrap(), "Entry instructions");
        let decoded: SkillPackage = serde_json::from_str(&serde_json::to_string(&package).unwrap()).unwrap();
        decoded.verify_digest().unwrap();
        let mut altered = decoded;
        altered.files.insert("SKILL.md".into(), "Tampered".into());
        assert!(altered.read_entry(100).is_err());
    }
    #[test]
    fn traversal_and_non_text_references_are_rejected() {
        let fixture = Fixture::new();
        for path in ["../secret", "/absolute", "references/../secret.md", "references//x.md", "references/code.sh", "references/./x.md", "references\\x.md"] {
            let mut metadata = fixture.metadata();
            metadata.references = vec![path.into()];
            assert!(import_local(&fixture.0, metadata).is_err(), "{path}");
        }
        let package = import_local(&fixture.0, fixture.metadata()).unwrap();
        assert!(package.read_reference("../SKILL.md", 100).is_err());
        assert!(package.read_reference("references/missing.md", 100).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn symlink_files_directories_and_roots_are_rejected() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        symlink(fixture.0.join("SKILL.md"), fixture.0.join("references/link.md")).unwrap();
        let mut metadata = fixture.metadata();
        metadata.references = vec!["references/link.md".into()];
        assert!(import_local(&fixture.0, metadata).is_err());
        symlink(fixture.0.join("references"), fixture.0.join("linked")).unwrap();
        assert!(import_local(&fixture.0.join("linked"), fixture.metadata()).is_err());
        fs::remove_file(fixture.0.join("references/timing.md")).unwrap();
        fs::remove_file(fixture.0.join("references/link.md")).unwrap();
        fs::remove_dir(fixture.0.join("references")).unwrap();
        symlink(&fixture.0, fixture.0.join("references")).unwrap();
        assert!(import_local(&fixture.0, fixture.metadata()).is_err());
    }
    #[test]
    fn github_pins_and_license_evidence_are_validated() {
        let fixture = Fixture::new();
        let mut metadata = fixture.metadata();
        metadata.source =
            SkillSource::Github { repository: "https://github.com/owner/repo".into(), commit: "main".into(), package_path: "skills/timing".into() };
        assert!(import_local(&fixture.0, metadata.clone()).is_err());
        if let SkillSource::Github { commit, .. } = &mut metadata.source {
            *commit = "a".repeat(40);
        }
        fs::write(fixture.0.join("LICENSE"), "License text").unwrap();
        metadata.license = SkillLicense { status: LicenseStatus::Declared, identifier: Some("MIT".into()), evidence: vec!["LICENSE".into()] };
        let package = import_local(&fixture.0, metadata.clone()).unwrap();
        assert_eq!(package.files.get("LICENSE").unwrap(), "License text");
        metadata.license.evidence = vec!["NOTICE".into()];
        assert!(import_local(&fixture.0, metadata).is_err());
    }
    #[test]
    fn invalid_utf8_and_oversized_input_fail_without_partial_snapshot() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("SKILL.md"), [0xff]).unwrap();
        assert!(import_local(&fixture.0, fixture.metadata()).is_err());
        fs::write(fixture.0.join("SKILL.md"), vec![b'x'; MAX_FILE_BYTES + 1]).unwrap();
        assert!(import_local(&fixture.0, fixture.metadata()).is_err());
    }
    #[test]
    fn total_byte_cap_and_missing_inventory_are_enforced() {
        let fixture = Fixture::new();
        let mut metadata = fixture.metadata();
        metadata.references = vec!["references/absent.md".into()];
        assert!(import_local(&fixture.0, metadata.clone()).is_err());
        metadata.references.clear();
        for index in 0..9 {
            let path = format!("references/large-{index}.md");
            fs::write(fixture.0.join(&path), vec![b'x'; MAX_FILE_BYTES]).unwrap();
            metadata.references.push(path);
        }
        assert!(import_local(&fixture.0, metadata).is_err());
    }
    #[test]
    fn bundled_guidance_is_valid_and_preservation_reference_is_on_demand() {
        let package = composition_guidance().unwrap();
        package.verify_digest().unwrap();
        assert_eq!(package.metadata.id, "editable-composition-v1");
        assert_eq!(package.metadata.required_capabilities, ["podcast.graphic.importScene"]);
        let entry = package.read_entry(16 * 1024).unwrap();
        assert!(entry.contains("existing imported media"));
        assert!(!entry.contains("Do not request discardManualEdits"));
        assert!(package.read_reference("references/manual-edits.md", 16 * 1024).unwrap().contains("Do not request discardManualEdits"));
        assert!(SkillPackage::from_text(package.metadata.clone(), BTreeMap::new()).is_err());
        let rebuilt = SkillPackage::from_text(package.metadata.clone(), package.files.clone()).unwrap();
        assert_eq!(rebuilt.digest, package.digest);
    }
    #[test]
    fn library_persists_import_before_any_workflow_run_and_rejects_corruption() {
        let fixture = Fixture::new();
        let package = import_local(&fixture.0, fixture.metadata()).unwrap();
        let mut library = Library::default();
        library.install(package.clone()).unwrap();
        let path = fixture.0.join("library.json");
        library.save(&path).unwrap();
        fs::remove_file(fixture.0.join("SKILL.md")).unwrap();
        assert_eq!(Library::load(&path).unwrap(), library);
        let mut broken = library.clone();
        broken.packages.get_mut(0).unwrap().files.insert("SKILL.md".into(), "corrupt".into());
        fs::write(&path, serde_json::to_vec(&broken).unwrap()).unwrap();
        assert!(Library::load(&path).is_err());
        assert!(Library::default().install(broken.packages.remove(0)).is_err());
    }

    #[test]
    fn library_source_collision_preserves_previous_and_same_source_can_update() {
        let original = composition_guidance().unwrap();
        let mut library = Library::default();
        library.install(original.clone()).unwrap();
        let mut metadata = original.metadata.clone();
        metadata.source = SkillSource::Local { path: "another-source".into() };
        let collision = SkillPackage::from_text(metadata, original.files.clone()).unwrap();
        assert!(library.install(collision).is_err());
        assert_eq!(library.packages.as_slice(), std::slice::from_ref(&original));
        let mut files = original.files.clone();
        files.insert("SKILL.md".into(), "Updated original instructions".into());
        let updated = SkillPackage::from_text(original.metadata.clone(), files).unwrap();
        library.install(updated.clone()).unwrap();
        assert_eq!(library.packages, [updated]);
        assert_ne!(library.packages.first().unwrap().digest, original.digest);
        original.verify_digest().unwrap();
    }

    #[test]
    fn oversized_library_publish_preserves_existing_file() {
        let fixture = Fixture::new();
        let path = fixture.0.join("library.json");
        let mut library = Library::default();
        library.install(composition_guidance().unwrap()).unwrap();
        library.save(&path).unwrap();
        let previous = fs::read(&path).unwrap();
        for index in 0..5 {
            let mut metadata = fixture.metadata();
            metadata.id = format!("large-{index}");
            metadata.references.clear();
            let mut files = BTreeMap::from([("SKILL.md".into(), "Entry".into())]);
            for reference in 0..7 {
                let name = format!("references/{reference}.md");
                metadata.references.push(name.clone());
                files.insert(name, "x".repeat(MAX_FILE_BYTES));
            }
            library.install(SkillPackage::from_text(metadata, files).unwrap()).unwrap();
        }
        assert!(library.save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), previous);
        assert_eq!(Library::load(&path).unwrap().packages.len(), 1);
    }
}
