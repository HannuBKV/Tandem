//! Presentation helpers: sizes, dates, permissions, breadcrumbs.

use std::path::{Path, PathBuf};

use gio::prelude::*;

/// Human-readable size using GNOME's decimal units (1 kB = 1000 bytes).
pub fn human_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} byte{}", if bytes == 1 { "" } else { "s" });
    }
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut idx = 0usize;
    while value >= 1000.0 && idx < UNITS.len() - 1 {
        value /= 1000.0;
        idx += 1;
    }
    let unit = UNITS[idx - 1];
    if value >= 100.0 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

fn local_dt(unix_secs: i64) -> Option<glib::DateTime> {
    if unix_secs <= 0 {
        return None;
    }
    glib::DateTime::from_unix_local(unix_secs).ok()
}

/// GNOME-style modified stamp: "Today 14:32", "Yesterday 09:10", "12 Mar 2025".
pub fn format_mtime(unix_secs: i64) -> String {
    let Some(dt) = local_dt(unix_secs) else {
        return "—".to_string();
    };
    let now = glib::DateTime::now_local().ok();
    if let Some(now) = now {
        let same_year = dt.year() == now.year();
        if same_year
            && dt.day_of_year() == now.day_of_year()
            && let Ok(hm) = dt.format("%H:%M")
        {
            return format!("Today {hm}");
        }
        if same_year
            && dt.day_of_year() + 1 == now.day_of_year()
            && let Ok(hm) = dt.format("%H:%M")
        {
            return format!("Yesterday {hm}");
        }
        let fmt = if same_year { "%e %b" } else { "%e %b %Y" };
        if let Ok(text) = dt.format(fmt) {
            return text.trim().to_string();
        }
    }
    dt.format("%e %b %Y")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "—".to_string())
}

/// Unix mode (e.g. 0o100644) to `ls`-style `-rw-r--r--`.
pub fn format_mode(mode: u32, is_dir: bool, is_symlink: bool) -> String {
    let mut out = String::with_capacity(10);
    out.push(if is_symlink {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    });
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (bit, ch) in bits {
        if mode & bit != 0 {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    out
}

/// Size of a file, tolerating backends that omit `standard::size` (e.g. some
/// WebDAV/archive entries) without triggering GLib criticals.
pub fn file_size(info: &gio::FileInfo) -> u64 {
    if info.has_attribute("standard::size") {
        info.size().max(0) as u64
    } else {
        0
    }
}

pub fn home_dir() -> PathBuf {
    glib::home_dir()
}

/// Replace the home prefix with `~` for compact display.
pub fn shorten_home(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rest) = path.strip_prefix(&home) {
        if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.display())
        }
    } else {
        path.display().to_string()
    }
}

fn scheme_display_name(uri: &str, scheme: &str) -> String {
    match scheme {
        "trash" => "Trash".to_string(),
        "recent" => "Recent".to_string(),
        "computer" => "Computer".to_string(),
        "network" => "Network".to_string(),
        "admin" => "System".to_string(),
        "starred" => "Starred".to_string(),
        _ => {
            let trimmed = uri.trim_end_matches('/');
            if let Some(seg) = trimmed.rsplit('/').next() {
                let seg = seg.rsplit(':').next().unwrap_or(seg);
                if !seg.is_empty() && !seg.contains(':') && seg != scheme {
                    return String::from_utf8_lossy(
                        &gio::File::for_uri(uri)
                            .basename()
                            .map(|b| b.to_string_lossy().into_owned().into_bytes())
                            .unwrap_or_else(|| seg.as_bytes().to_vec()),
                    )
                    .into_owned();
                }
            }
            scheme.to_string()
        }
    }
}

/// Short name for a location (tab title, window subtitle).
pub fn display_name_for_file(file: &gio::File) -> String {
    let uri = file.uri();
    if uri.starts_with("archive://")
        && let Some(location) = crate::archive::parse_archive_uri(uri.as_str())
    {
        if let Some((label, _)) = location.segments.last() {
            return label.clone();
        }
        return location.archive_name;
    }
    let home = home_dir();
    if let Some(path) = file.path() {
        if path == home {
            return "Home".to_string();
        }
        if path == Path::new("/") {
            return "/".to_string();
        }
        if let Some(name) = path.file_name() {
            return name.to_string_lossy().into_owned();
        }
        return path.display().to_string();
    }
    let scheme = file.uri_scheme().map(|s| s.to_string()).unwrap_or_default();
    scheme_display_name(uri.as_str(), &scheme)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    pub uri: String,
}

/// Breadcrumb trail for a location. Local folders show Home or / then each
/// component; other schemes show a single crumb.
pub fn breadcrumbs_for_file(file: &gio::File) -> Vec<Crumb> {
    if file.uri().as_str().starts_with("archive://")
        && let Some(location) = crate::archive::parse_archive_uri(file.uri().as_str())
    {
        let mut crumbs = vec![Crumb {
            label: location.archive_name,
            uri: location.root_uri,
        }];
        for (label, uri) in location.segments {
            crumbs.push(Crumb { label, uri });
        }
        return crumbs;
    }
    let home = home_dir();
    if let Some(path) = file.path() {
        let mut crumbs = Vec::new();
        let path = path.as_path();
        if path == Path::new("/") {
            crumbs.push(Crumb {
                label: "/".to_string(),
                uri: gio::File::for_path("/").uri().to_string(),
            });
            return crumbs;
        }
        if let Ok(rel) = path.strip_prefix(&home) {
            crumbs.push(Crumb {
                label: "Home".to_string(),
                uri: gio::File::for_path(&home).uri().to_string(),
            });
            let mut cur = home.clone();
            for comp in rel.components() {
                cur.push(comp.as_os_str());
                crumbs.push(Crumb {
                    label: comp.as_os_str().to_string_lossy().into_owned(),
                    uri: gio::File::for_path(&cur).uri().to_string(),
                });
            }
        } else {
            crumbs.push(Crumb {
                label: "/".to_string(),
                uri: gio::File::for_path("/").uri().to_string(),
            });
            let mut cur = PathBuf::from("/");
            for comp in path.components() {
                if let std::path::Component::Normal(part) = comp {
                    cur.push(part);
                    crumbs.push(Crumb {
                        label: part.to_string_lossy().into_owned(),
                        uri: gio::File::for_path(&cur).uri().to_string(),
                    });
                }
            }
        }
        return crumbs;
    }
    vec![Crumb {
        label: display_name_for_file(file),
        uri: file.uri().to_string(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(human_size(0), "0 bytes");
        assert_eq!(human_size(1), "1 byte");
        assert_eq!(human_size(999), "999 bytes");
        assert_eq!(human_size(1000), "1.0 kB");
        assert_eq!(human_size(1500), "1.5 kB");
        assert_eq!(human_size(1_260_000), "1.3 MB");
        assert_eq!(human_size(150_000_000), "150 MB");
    }

    #[test]
    fn modes() {
        assert_eq!(format_mode(0o100644, false, false), "-rw-r--r--");
        assert_eq!(format_mode(0o040755, true, false), "drwxr-xr-x");
        assert_eq!(format_mode(0o120777, false, true), "lrwxrwxrwx");
    }
}
