//! Filename filtering and sorting logic (pure, UI-independent).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

/// Instant type-to-filter: every whitespace-separated term must appear in the
/// file name, case-insensitively. An empty query matches everything.
pub fn matches_filter(name: &str, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    let name_lower = name.to_lowercase();
    query
        .split_whitespace()
        .all(|term| name_lower.contains(&term.to_lowercase()))
}

/// Natural, case-insensitive comparison: digit runs compare numerically, so
/// `shot2.png` sorts before `shot10.png`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let av: Vec<char> = a.chars().collect();
    let bv: Vec<char> = b.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < av.len() && j < bv.len() {
        let ca = av[i];
        let cb = bv[j];
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let si = i;
            while i < av.len() && av[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bv.len() && bv[j].is_ascii_digit() {
                j += 1;
            }
            let ra = &av[si..i];
            let rb = &bv[sj..j];
            let ta: Vec<char> = ra.iter().copied().skip_while(|c| *c == '0').collect();
            let tb: Vec<char> = rb.iter().copied().skip_while(|c| *c == '0').collect();
            let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(&tb));
            if ord != Ordering::Equal {
                return ord;
            }
            // Same numeric value: fewer leading zeros first.
            let ord = ra.len().cmp(&rb.len());
            if ord != Ordering::Equal {
                return ord;
            }
            continue;
        }
        let la = ca.to_lowercase().next().unwrap_or(ca);
        let lb = cb.to_lowercase().next().unwrap_or(cb);
        if la != lb {
            return la.cmp(&lb);
        }
        i += 1;
        j += 1;
    }
    if i < av.len() {
        return Ordering::Greater;
    }
    if j < bv.len() {
        return Ordering::Less;
    }
    // Deterministic total order when case/digit forms differ but compare equal.
    a.cmp(b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

impl SortKey {
    pub fn as_str(&self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Modified => "modified",
            SortKey::Type => "type",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "name" => Some(SortKey::Name),
            "size" => Some(SortKey::Size),
            "modified" => Some(SortKey::Modified),
            "type" => Some(SortKey::Type),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SortSpec {
    pub key: SortKey,
    pub ascending: bool,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        SortSpec {
            key: SortKey::Name,
            ascending: true,
            folders_first: true,
        }
    }
}

/// The metadata the comparator needs from a directory entry.
#[derive(Debug, Clone)]
pub struct SortEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
    pub content_type: String,
}

pub fn cmp_entries(a: &SortEntry, b: &SortEntry, spec: &SortSpec) -> Ordering {
    if spec.folders_first && a.is_dir != b.is_dir {
        return if a.is_dir {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let primary = match spec.key {
        SortKey::Name => natural_cmp(&a.name, &b.name),
        SortKey::Size => a.size.cmp(&b.size),
        SortKey::Modified => a.mtime.cmp(&b.mtime),
        SortKey::Type => a
            .content_type
            .to_lowercase()
            .cmp(&b.content_type.to_lowercase()),
    };
    if primary != Ordering::Equal {
        return if spec.ascending {
            primary
        } else {
            primary.reverse()
        };
    }
    natural_cmp(&a.name, &b.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_is_case_insensitive_and_multi_term() {
        assert!(matches_filter("Hero_Mesh.fbx", ""));
        assert!(matches_filter("Hero_Mesh.fbx", "  "));
        assert!(matches_filter("Hero_Mesh.fbx", "hero"));
        assert!(matches_filter("Hero_Mesh.fbx", "MESH hero"));
        assert!(matches_filter("Hero_Mesh.fbx", "fbx"));
        assert!(!matches_filter("Hero_Mesh.fbx", "rock"));
        assert!(!matches_filter("Hero_Mesh.fbx", "hero rock"));
    }

    #[test]
    fn natural_ordering_handles_numbers() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("file10", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("file02", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("File", "file"), Ordering::Less); // tie-break bytes: 'F' < 'f'
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
        assert_eq!(natural_cmp("shot_9.png", "shot_10.png"), Ordering::Less);
    }

    #[test]
    fn sort_specs() {
        let dir = SortEntry {
            name: "zeta".into(),
            is_dir: true,
            size: 0,
            mtime: 1,
            content_type: "inode/directory".into(),
        };
        let small = SortEntry {
            name: "a".into(),
            is_dir: false,
            size: 10,
            mtime: 5,
            content_type: "text/plain".into(),
        };
        let big = SortEntry {
            name: "b".into(),
            is_dir: false,
            size: 1000,
            mtime: 2,
            content_type: "image/png".into(),
        };
        let spec = SortSpec::default();
        assert_eq!(cmp_entries(&dir, &small, &spec), Ordering::Less);
        let by_size = SortSpec {
            key: SortKey::Size,
            ascending: false,
            folders_first: true,
        };
        assert_eq!(cmp_entries(&small, &big, &by_size), Ordering::Greater);
        assert_eq!(cmp_entries(&dir, &big, &by_size), Ordering::Less);
        let by_mtime = SortSpec {
            key: SortKey::Modified,
            ascending: true,
            folders_first: false,
        };
        assert_eq!(cmp_entries(&small, &big, &by_mtime), Ordering::Greater);
        let by_type = SortSpec {
            key: SortKey::Type,
            ascending: true,
            folders_first: false,
        };
        assert_eq!(cmp_entries(&small, &big, &by_type), Ordering::Greater); // "image/..." < "text/..."
    }
}
