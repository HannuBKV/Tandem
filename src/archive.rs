//! Archive browsing helpers on top of the GVFS archive backend.
//!
//! An archive is mounted through GIO using a location URI of the form
//! `archive://<percent-encoded file URI>`; after mounting, GIO exposes the
//! archive contents at a URI with the file URI percent-encoded twice, e.g.
//! `archive://file%253A%252F%252F%252Ftmp%252Ftest.zip/`. These helpers build
//! the mount spec from a local file and parse the mounted URIs back into
//! breadcrumb data.

use gio::prelude::FileExt;

/// Percent-encode a string (RFC 3986 unreserved characters are kept).
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        let c = byte as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Decode percent escapes; invalid escapes are kept verbatim.
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Location URI that mounts `file` as an archive (`archive://` spec).
pub fn archive_mount_uri(file: &gio::File) -> String {
    format!("archive://{}", percent_encode(file.uri().as_str()))
}

pub fn is_archive_name(name: &str, content_type: &str) -> bool {
    let lower = name.to_lowercase();
    const SUFFIXES: &[&str] = &[
        ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz", ".tar.zst",
        ".7z", ".rar", ".iso", ".cpio", ".jar", ".war", ".apk", ".cab", ".lha", ".lzh",
    ];
    if SUFFIXES.iter().any(|suffix| lower.ends_with(suffix)) {
        return true;
    }
    matches!(
        content_type,
        "application/zip"
            | "application/x-tar"
            | "application/x-7z-compressed"
            | "application/vnd.rar"
            | "application/x-rar"
            | "application/x-cd-image"
            | "application/java-archive"
    )
}

/// Parsed view of a mounted archive URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveLocation {
    /// Display name of the archive file (e.g. `assets.zip`).
    pub archive_name: String,
    /// Root URI of the mounted archive (with trailing slash).
    pub root_uri: String,
    /// Inner path segments as `(label, uri)` pairs, outermost first.
    pub segments: Vec<(String, String)>,
}

/// Parse the URI of a mounted archive (or a location inside it).
pub fn parse_archive_uri(uri: &str) -> Option<ArchiveLocation> {
    let rest = uri.strip_prefix("archive://")?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (encoded, inner_raw) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    if encoded.is_empty() {
        return None;
    }
    // GIO stores the percent-encoded file URI once; older GVFS paths use a
    // single encoding. Decode until the underlying URI is readable.
    let mut decoded = percent_decode(encoded);
    let mut guard = 0;
    while !decoded.contains("://") && guard < 3 {
        decoded = percent_decode(&decoded);
        guard += 1;
    }
    let path_part = decoded
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(&decoded);
    let archive_name = path_part
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Archive")
        .to_string();
    let root_uri = format!("archive://{encoded}/");
    let mut segments = Vec::new();
    let mut current = root_uri.trim_end_matches('/').to_string();
    for raw in inner_raw.split('/').filter(|s| !s.is_empty()) {
        current.push('/');
        current.push_str(raw);
        segments.push((percent_decode(raw), current.clone()));
    }
    Some(ArchiveLocation {
        archive_name,
        root_uri,
        segments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_roundtrip() {
        let uri = "file:///tmp/My Spaces/tëst#1.zip";
        let encoded = percent_encode(uri);
        assert!(!encoded.contains('/'));
        assert!(!encoded.contains('#'));
        assert_eq!(percent_decode(&encoded), uri);
        assert_eq!(percent_decode("bad%zz"), "bad%zz");
        assert_eq!(percent_decode("%E2%9C%93"), "✓");
    }

    #[test]
    fn mount_uri_encodes_file_uri() {
        let file = gio::File::for_path("/tmp/My Assets/test.zip");
        let spec = archive_mount_uri(&file);
        assert_eq!(
            spec,
            format!("archive://{}", percent_encode(file.uri().as_str()))
        );
        assert!(spec.starts_with("archive://file%3A%2F%2F%2Ftmp%2FMy%2520Assets%2Ftest.zip"));
    }

    #[test]
    fn parses_double_encoded_mount_uri() {
        // This is the shape GIO hands back after mounting archive://file%3A...
        let inner = percent_encode("file:///tmp/archtest/test.zip");
        let root = format!("archive://{}/", percent_encode(&inner));
        let loc = parse_archive_uri(&root).unwrap();
        assert_eq!(loc.archive_name, "test.zip");
        assert_eq!(loc.root_uri, root);
        assert!(loc.segments.is_empty());

        let sub = format!("{root}sub/hello%20world.txt");
        let loc = parse_archive_uri(&sub).unwrap();
        assert_eq!(loc.archive_name, "test.zip");
        assert_eq!(
            loc.segments,
            vec![
                ("sub".to_string(), format!("{root}sub")),
                (
                    "hello world.txt".to_string(),
                    format!("{root}sub/hello%20world.txt")
                ),
            ]
        );
    }

    #[test]
    fn parses_single_encoded_mount_uri() {
        let root = format!(
            "archive://{}/",
            percent_encode("file:///home/hannu/a.tar.gz")
        );
        let loc = parse_archive_uri(&root).unwrap();
        assert_eq!(loc.archive_name, "a.tar.gz");
        assert!(loc.segments.is_empty());
        assert!(parse_archive_uri("file:///tmp/x.zip").is_none());
        assert!(parse_archive_uri("archive:///tmp/x.zip").is_none());
    }

    #[test]
    fn detects_archives() {
        assert!(is_archive_name("assets.zip", "application/zip"));
        assert!(is_archive_name("backup.tar.gz", "application/gzip"));
        assert!(is_archive_name("bundle.tgz", ""));
        assert!(is_archive_name("noext", "application/zip"));
        assert!(!is_archive_name("image.png", "image/png"));
        assert!(!is_archive_name("notes.txt", "text/plain"));
        assert!(!is_archive_name("archive.zip.txt", "text/plain"));
    }
}
