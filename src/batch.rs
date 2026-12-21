//! Batch rename planning: rules, generated names, and collision detection.
//!
//! The planner is UI-free and deterministic so it can be unit-tested and so
//! the dialog can show a live diff before anything touches the filesystem.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchRule {
    /// Name pattern with `{name}` (stem), `{ext}` (extension without dot) and
    /// `{n}` (1-based counter). The original extension is appended when the
    /// pattern does not mention `{ext}`.
    Pattern { pattern: String },
    /// Plain case-sensitive substring replacement on the file stem; the
    /// extension is preserved.
    Replace { find: String, replace: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanIssue {
    Unchanged,
    InvalidName,
    Duplicate,
    Collision,
}

#[derive(Debug, Clone)]
pub struct BatchItem {
    pub source: PathBuf,
    pub old_name: String,
    pub new_name: String,
    pub issue: Option<PlanIssue>,
}

impl BatchItem {
    pub fn has_error(&self) -> bool {
        matches!(
            self.issue,
            Some(PlanIssue::InvalidName | PlanIssue::Duplicate | PlanIssue::Collision)
        )
    }
}

/// Name a single file would receive under `rule`.
pub fn computed_name(rule: &BatchRule, old: &str, index: usize) -> String {
    let path = Path::new(old);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| old.to_string());
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned());
    match rule {
        BatchRule::Replace { find, replace } => {
            if find.is_empty() {
                return old.to_string();
            }
            let new_stem = stem.replace(find.as_str(), replace.as_str());
            match ext {
                Some(ext) => format!("{new_stem}.{ext}"),
                None => new_stem,
            }
        }
        BatchRule::Pattern { pattern } => {
            let mut out = pattern
                .replace("{name}", &stem)
                .replace("{n}", &index.to_string());
            if pattern.contains("{ext}") {
                out = out.replace("{ext}", ext.as_deref().unwrap_or(""));
                if ext.is_none() && out.ends_with('.') {
                    out.pop();
                }
            } else if let Some(ext) = ext {
                if !out.is_empty() && !out.ends_with('.') {
                    out.push('.');
                }
                out.push_str(&ext);
            }
            out
        }
    }
}

/// Plan a batch rename for `sources` (in display order). `exists` reports
/// whether a sibling name already exists on disk.
pub fn plan(
    rule: &BatchRule,
    sources: &[PathBuf],
    exists: impl Fn(&str) -> bool,
) -> Vec<BatchItem> {
    let mut items: Vec<BatchItem> = sources
        .iter()
        .enumerate()
        .map(|(i, source)| {
            let old_name = source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let new_name = computed_name(rule, &old_name, i + 1);
            BatchItem {
                source: source.clone(),
                old_name,
                new_name,
                issue: None,
            }
        })
        .collect();

    let old_names: HashSet<String> = items.iter().map(|i| i.old_name.clone()).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for item in &items {
        *counts.entry(item.new_name.clone()).or_default() += 1;
    }

    for item in &mut items {
        if item.new_name.is_empty() || crate::ops::validate_name(&item.new_name).is_err() {
            item.issue = Some(PlanIssue::InvalidName);
        } else if counts.get(&item.new_name).copied().unwrap_or(0) > 1 {
            item.issue = Some(PlanIssue::Duplicate);
        } else if item.new_name == item.old_name {
            item.issue = Some(PlanIssue::Unchanged);
        } else if exists(&item.new_name) && !old_names.contains(&item.new_name) {
            item.issue = Some(PlanIssue::Collision);
        }
    }
    items
}

/// Only the items that would actually change (no issues).
pub fn changes(items: &[BatchItem]) -> Vec<(PathBuf, String)> {
    items
        .iter()
        .filter(|item| item.issue.is_none())
        .map(|item| (item.source.clone(), item.new_name.clone()))
        .collect()
}

pub fn has_errors(items: &[BatchItem]) -> bool {
    items.iter().any(BatchItem::has_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|n| PathBuf::from("/d").join(n)).collect()
    }

    #[test]
    fn pattern_tokens_and_extension() {
        let rule = BatchRule::Pattern {
            pattern: "shot_{n}".into(),
        };
        assert_eq!(computed_name(&rule, "hero.png", 1), "shot_1.png");
        assert_eq!(computed_name(&rule, "README", 2), "shot_2");
        assert_eq!(computed_name(&rule, "a.tar.gz", 3), "shot_3.gz");

        let with_ext = BatchRule::Pattern {
            pattern: "{name}_{n}.{ext}".into(),
        };
        assert_eq!(computed_name(&with_ext, "hero.png", 4), "hero_4.png");
        assert_eq!(computed_name(&with_ext, "Makefile", 5), "Makefile_5");
    }

    #[test]
    fn replace_only_touches_stem() {
        let rule = BatchRule::Replace {
            find: "png".into(),
            replace: "jpg".into(),
        };
        // The extension is preserved even when the find text appears in it.
        assert_eq!(computed_name(&rule, "png_hero.png", 1), "jpg_hero.png");
        assert_eq!(computed_name(&rule, ".bashrc", 1), ".bashrc");
        let rule2 = BatchRule::Replace {
            find: "bash".into(),
            replace: "zsh".into(),
        };
        assert_eq!(computed_name(&rule2, ".bashrc", 1), ".zshrc");
    }

    #[test]
    fn flags_invalid_unchanged_duplicate_and_collision() {
        let existing = |name: &str| matches!(name, "taken.png");
        let rule = BatchRule::Pattern {
            pattern: "{name}".into(),
        };
        let items = plan(
            &rule,
            &paths(&["same.png", "other.png", "taken.png"]),
            existing,
        );
        assert_eq!(items[0].issue, Some(PlanIssue::Unchanged));
        assert_eq!(items[1].issue, Some(PlanIssue::Unchanged));
        assert_eq!(items[2].issue, Some(PlanIssue::Unchanged));

        // A pattern that produces a slash is rejected as an invalid name.
        let slash_rule = BatchRule::Pattern {
            pattern: "bad/{name}".into(),
        };
        let items = plan(&slash_rule, &paths(&["a.png"]), |_| false);
        assert_eq!(items[0].issue, Some(PlanIssue::InvalidName));

        // Collision with an existing file that is not part of the batch.
        let rule = BatchRule::Pattern {
            pattern: "taken".into(),
        };
        let items = plan(&rule, &paths(&["a.png"]), existing);
        assert_eq!(items[0].issue, Some(PlanIssue::Collision));
        assert!(has_errors(&items));
        assert!(changes(&items).is_empty());

        // Duplicate generated names.
        let rule = BatchRule::Pattern {
            pattern: "same".into(),
        };
        let items = plan(&rule, &paths(&["a.png", "b.png"]), |_| false);
        assert_eq!(items[0].issue, Some(PlanIssue::Duplicate));
        assert_eq!(items[1].issue, Some(PlanIssue::Duplicate));
    }

    #[test]
    fn swap_via_explicit_replace_rules_is_allowed() {
        // a.txt -> b.txt and b.txt -> a.txt should not be treated as collisions
        // with each other; the planner only sees one rule, so test the rule
        // logic with a pattern that numbers files and allows existing source
        // names to move away.
        let rule = BatchRule::Pattern {
            pattern: "{name}_x".into(),
        };
        let sources = paths(&["a.txt", "b_x.txt"]);
        let items = plan(&rule, &sources, |name| name == "b_x.txt");
        // b_x.txt is a source name, so creating it is allowed (it moves to b_x_x.txt).
        assert_eq!(items[0].new_name, "a_x.txt");
        assert_eq!(items[0].issue, None);
        assert_eq!(items[1].new_name, "b_x_x.txt");
        assert_eq!(items[1].issue, None);
        assert_eq!(changes(&items).len(), 2);
    }
}
