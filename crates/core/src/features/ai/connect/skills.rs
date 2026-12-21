//! The Claude Code plugin's five skills, installed as personal skills in
//! `~/.claude/skills/teambrew-<name>/`. Each folder Teambrew writes holds a
//! marker file with the version; Teambrew updates or removes only folders
//! with that marker, never one a person made.

use std::path::Path;

use serde::Serialize;

pub const MARKER_FILE: &str = ".teambrew-managed";

/// (name, SKILL.md) from packaging/claude/plugin/skills.
pub const SKILLS: [(&str, &str); 5] = [
    ("plan-a-project", include_str!("../../../../../../packaging/claude/plugin/skills/plan-a-project/SKILL.md")),
    (
        "weekly-status-report",
        include_str!("../../../../../../packaging/claude/plugin/skills/weekly-status-report/SKILL.md"),
    ),
    ("reschedule", include_str!("../../../../../../packaging/claude/plugin/skills/reschedule/SKILL.md")),
    ("whats-slipping", include_str!("../../../../../../packaging/claude/plugin/skills/whats-slipping/SKILL.md")),
    ("triage-my-work", include_str!("../../../../../../packaging/claude/plugin/skills/triage-my-work/SKILL.md")),
];

pub fn folder(name: &str) -> String {
    format!("teambrew-{name}")
}

/// The SKILL.md as installed: its `name:` becomes `teambrew-<name>`, so
/// it reads as Teambrew's in Claude Code's list.
pub fn installed_text(name: &str, text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut in_head = false;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let bare = line.trim_end();
        if i == 0 && bare == "---" {
            in_head = true;
        } else if in_head && bare == "---" {
            in_head = false;
        } else if in_head && bare.starts_with("name:") {
            out.push_str(&format!("name: {}\n", folder(name)));
            continue;
        }
        out.push_str(line);
    }
    out
}

fn marker_text(version: &str) -> String {
    format!(
        "Installed by Teambrew {version}. Teambrew updates and removes this folder; delete this file to keep it as your own.\nversion={version}\n"
    )
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct SkillsState {
    /// Ours and current.
    pub installed: Vec<String>,
    /// Ours, from another version.
    pub outdated: Vec<String>,
    /// A folder of that name that is not ours: left alone.
    pub foreign: Vec<String>,
    pub missing: Vec<String>,
}

impl SkillsState {
    pub fn all_current(&self) -> bool {
        self.outdated.is_empty() && self.missing.is_empty()
    }
}

fn marker_version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(MARKER_FILE)).ok()?;
    Some(text.lines().find_map(|l| l.strip_prefix("version=")).unwrap_or("").to_string())
}

pub fn state(skills_dir: &Path, version: &str) -> SkillsState {
    let mut s = SkillsState::default();
    for (name, text) in SKILLS {
        let d = skills_dir.join(folder(name));
        let n = name.to_string();
        if !d.exists() {
            s.missing.push(n);
            continue;
        }
        match marker_version(&d) {
            None => s.foreign.push(n),
            Some(v) => {
                let same = std::fs::read_to_string(d.join("SKILL.md")).is_ok_and(|t| t == installed_text(name, text));
                if v == version && same { s.installed.push(n) } else { s.outdated.push(n) }
            }
        }
    }
    s
}

/// Writes or refreshes the skills. Folders that are not ours are skipped.
pub fn install(skills_dir: &Path, version: &str) -> Result<SkillsState, String> {
    for (name, text) in SKILLS {
        let d = skills_dir.join(folder(name));
        if std::fs::symlink_metadata(&d).is_ok() && marker_version(&d).is_none() {
            continue;
        }
        super::files::write_atomic(&d.join("SKILL.md"), &installed_text(name, text))?;
        super::files::write_atomic(&d.join(MARKER_FILE), &marker_text(version))?;
    }
    Ok(state(skills_dir, version))
}

/// The skills whose folders Teambrew wrote (any version).
pub fn ours(skills_dir: &Path) -> Vec<String> {
    SKILLS
        .iter()
        .filter(|(n, _)| marker_version(&skills_dir.join(folder(n))).is_some())
        .map(|(n, _)| n.to_string())
        .collect()
}

/// Removes Teambrew's skill folders (only files Teambrew wrote; a folder
/// that holds anything else stays, with the rest of its files).
pub fn remove(skills_dir: &Path) -> Vec<String> {
    let mut removed = Vec::new();
    for (name, _) in SKILLS {
        let d = skills_dir.join(folder(name));
        if std::fs::symlink_metadata(&d).is_ok_and(|m| m.file_type().is_symlink()) || marker_version(&d).is_none() {
            continue;
        }
        let _ = std::fs::remove_file(d.join("SKILL.md"));
        let _ = std::fs::remove_file(d.join(MARKER_FILE));
        let _ = std::fs::remove_dir(&d);
        removed.push(name.to_string());
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_update_and_remove_leave_others_alone() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("skills");
        // Someone's own skill with one of our names, and an unrelated one.
        std::fs::create_dir_all(dir.join("teambrew-reschedule")).unwrap();
        std::fs::write(dir.join("teambrew-reschedule/SKILL.md"), "mine").unwrap();
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::write(dir.join("notes/SKILL.md"), "notes").unwrap();

        let s = state(&dir, "1.0");
        assert_eq!(s.missing.len(), 4);
        assert_eq!(s.foreign, vec!["reschedule"]);
        let s = install(&dir, "1.0").unwrap();
        assert_eq!(s.installed.len(), 4);
        assert_eq!(s.foreign, vec!["reschedule"]);
        assert_eq!(std::fs::read_to_string(dir.join("teambrew-reschedule/SKILL.md")).unwrap(), "mine");
        let text = std::fs::read_to_string(dir.join("teambrew-plan-a-project/SKILL.md")).unwrap();
        assert!(text.starts_with("---\nname: teambrew-plan-a-project\n"), "{text}");

        // A new version is outdated until installed again.
        let s = state(&dir, "1.1");
        assert_eq!(s.outdated.len(), 4);
        assert!(install(&dir, "1.1").unwrap().all_current() || state(&dir, "1.1").outdated.is_empty());

        // A person adds a file to one of ours: removal keeps that file.
        std::fs::write(dir.join("teambrew-whats-slipping/extra.md"), "x").unwrap();
        let removed = remove(&dir);
        assert_eq!(removed.len(), 4);
        assert!(!dir.join("teambrew-plan-a-project").exists());
        assert!(dir.join("teambrew-whats-slipping/extra.md").exists());
        assert!(!dir.join("teambrew-whats-slipping/SKILL.md").exists());
        assert_eq!(std::fs::read_to_string(dir.join("teambrew-reschedule/SKILL.md")).unwrap(), "mine");
        assert!(dir.join("notes/SKILL.md").exists());
    }

    #[test]
    fn every_skill_has_a_name_line() {
        for (name, text) in SKILLS {
            assert!(text.starts_with("---\n"), "{name}");
            assert!(installed_text(name, text).contains(&format!("\nname: teambrew-{name}\n")), "{name}");
        }
    }
}
