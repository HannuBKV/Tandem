//! Linked tabs: browsing one tab mirrors the relative path in the other.
//!
//! Two tabs (one per pane) are linked at a pair of root folders. When the
//! user navigates inside one root, the linked tab follows to the equivalent
//! relative path under its root. Navigating outside the linked root breaks
//! the link (handled by the caller).

use std::path::{Path, PathBuf};

use crate::location::normalize_path;

/// Compute the mirrored destination in `root_b` for `target` inside `root_a`.
///
/// Returns `None` when `target` is not inside `root_a` (component-wise, so
/// `/a/bc` is not considered inside `/a/b`).
pub fn linked_target(root_a: &Path, root_b: &Path, target: &Path) -> Option<PathBuf> {
    let relative = target.strip_prefix(root_a).ok()?;
    if relative.as_os_str().is_empty() {
        Some(root_b.to_path_buf())
    } else {
        Some(normalize_path(&root_b.join(relative)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors_relative_path() {
        let a = Path::new("/data/BlenderAssets");
        let b = Path::new("/data/GameProject");
        assert_eq!(
            linked_target(a, b, Path::new("/data/BlenderAssets")),
            Some(PathBuf::from("/data/GameProject"))
        );
        assert_eq!(
            linked_target(a, b, Path::new("/data/BlenderAssets/Textures/rock")),
            Some(PathBuf::from("/data/GameProject/Textures/rock"))
        );
    }

    #[test]
    fn rejects_outside_and_sibling_prefix() {
        let a = Path::new("/data/BlenderAssets");
        let b = Path::new("/data/GameProject");
        assert_eq!(linked_target(a, b, Path::new("/data")), None);
        assert_eq!(linked_target(a, b, Path::new("/tmp/elsewhere")), None);
        assert_eq!(
            linked_target(Path::new("/data/a"), b, Path::new("/data/ab/file")),
            None
        );
    }

    #[test]
    fn normalizes_dot_segments() {
        let a = Path::new("/data/a");
        let b = Path::new("/data/b");
        assert_eq!(
            linked_target(a, b, Path::new("/data/a/sub/../other")),
            Some(PathBuf::from("/data/b/other"))
        );
    }
}
