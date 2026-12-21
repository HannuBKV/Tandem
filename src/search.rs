//! Content search powered by ripgrep (`rg`) and the vimgrep line parser.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const MAX_MATCHES: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub path: PathBuf,
    pub line: u64,
    pub column: u64,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct SearchOutcome {
    pub matches: Vec<SearchMatch>,
    pub error: Option<String>,
    pub truncated: bool,
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Locate a usable `rg` binary: `$TANDEM_RG`, common install paths, `$PATH`.
pub fn find_rg() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("TANDEM_RG") {
        let candidate = PathBuf::from(explicit);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    let mut candidates = vec![
        PathBuf::from("/usr/bin/rg"),
        PathBuf::from("/usr/local/bin/rg"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".local/bin/rg"));
    }
    for candidate in candidates {
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("rg");
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// ripgrep arguments for a folder content search.
pub fn build_args(query: &str, dir: &Path, show_hidden: bool) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "--vimgrep".into(),
        "--color".into(),
        "never".into(),
        "--no-heading".into(),
        "--max-count".into(),
        "2".into(),
        "--max-columns".into(),
        "240".into(),
        "--max-columns-preview".into(),
        "--smart-case".into(),
        "--no-messages".into(),
    ];
    if show_hidden {
        args.push("--hidden".into());
    }
    args.push("--".into());
    args.push(query.into());
    args.push(dir.as_os_str().to_os_string());
    args
}

/// Parse one `path:line:column:text` line from `rg --vimgrep`.
pub fn parse_vimgrep_line(line: &str) -> Option<SearchMatch> {
    let parts: Vec<&str> = line.split(':').collect();
    if parts.len() < 4 {
        return None;
    }
    for i in 1..parts.len().saturating_sub(2) {
        if let (Ok(line_no), Ok(col_no)) = (parts[i].parse::<u64>(), parts[i + 1].parse::<u64>()) {
            let path = parts[..i].join(":");
            if path.is_empty() {
                return None;
            }
            let text = parts[i + 2..].join(":");
            return Some(SearchMatch {
                path: PathBuf::from(path),
                line: line_no,
                column: col_no,
                text,
            });
        }
    }
    None
}

/// Run `rg` over `dir`. Never panics; returns errors from `rg` (e.g. invalid
/// regex) in `SearchOutcome::error`. Blocks the calling thread, so callers
/// run it on a worker.
pub fn run_content_search(query: &str, dir: &Path, show_hidden: bool) -> SearchOutcome {
    let Some(rg) = find_rg() else {
        return SearchOutcome {
            error: Some(
                "ripgrep (rg) was not found. Install ripgrep or place it at ~/.local/bin/rg."
                    .to_string(),
            ),
            ..Default::default()
        };
    };
    let child = Command::new(&rg)
        .args(build_args(query, dir, show_hidden))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => {
            return SearchOutcome {
                error: Some(format!("Couldn't start ripgrep: {err}")),
                ..Default::default()
            };
        }
    };

    let mut outcome = SearchOutcome::default();
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if let Some(found) = parse_vimgrep_line(&line) {
                outcome.matches.push(found);
                if outcome.matches.len() >= MAX_MATCHES {
                    outcome.truncated = true;
                    let _ = child.kill();
                    break;
                }
            }
        }
    }
    if let Ok(output) = child.wait_with_output() {
        let code = output.status.code().unwrap_or(-1);
        if code == 2 || (code != 0 && code != 1 && outcome.matches.is_empty()) {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = stderr.trim().to_string();
            outcome.error = Some(if message.is_empty() {
                format!("ripgrep failed (exit {code})")
            } else {
                message.lines().take(3).collect::<Vec<_>>().join(" ")
            });
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vimgrep_lines() {
        let parsed = parse_vimgrep_line("/tmp/proj/main.rs:12:5:let x = needle;").unwrap();
        assert_eq!(parsed.path, PathBuf::from("/tmp/proj/main.rs"));
        assert_eq!(parsed.line, 12);
        assert_eq!(parsed.column, 5);
        assert_eq!(parsed.text, "let x = needle;");

        // Colons in path and in text survive.
        let parsed = parse_vimgrep_line("/tmp/a:b/file.txt:3:1:url: http://x").unwrap();
        assert_eq!(parsed.path, PathBuf::from("/tmp/a:b/file.txt"));
        assert_eq!(parsed.line, 3);
        assert_eq!(parsed.text, "url: http://x");

        assert!(parse_vimgrep_line("not a match").is_none());
        assert!(parse_vimgrep_line("/tmp/a:only:three").is_none());
    }

    #[test]
    fn args_include_hidden_when_requested() {
        let visible = build_args("needle", Path::new("/tmp"), false);
        assert!(!visible.iter().any(|a| a == "--hidden"));
        assert_eq!(visible[visible.len() - 3], "--");
        assert_eq!(visible[visible.len() - 2], "needle");
        assert_eq!(visible[visible.len() - 1], "/tmp");

        let hidden = build_args("needle", Path::new("/tmp"), true);
        assert!(hidden.iter().any(|a| a == "--hidden"));
    }

    #[test]
    fn searches_real_folder_when_rg_exists() {
        if find_rg().is_none() {
            eprintln!("skipping: rg not found");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.txt"), "hello\nneedle here\n").unwrap();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub/b.txt"), "needle again\n").unwrap();
        fs::write(tmp.path().join(".hidden.txt"), "needle hidden\n").unwrap();

        let outcome = run_content_search("needle", tmp.path(), false);
        assert!(outcome.error.is_none(), "error: {:?}", outcome.error);
        assert_eq!(outcome.matches.len(), 2);
        assert!(outcome.matches.iter().any(|m| m.text == "needle here"));
        assert!(
            outcome
                .matches
                .iter()
                .any(|m| m.path.ends_with("sub/b.txt"))
        );

        let hidden = run_content_search("needle", tmp.path(), true);
        assert_eq!(hidden.matches.len(), 3);

        let none = run_content_search("zzzz-not-there", tmp.path(), false);
        assert!(none.matches.is_empty());
        assert!(none.error.is_none());

        let bad = run_content_search("(", tmp.path(), false);
        assert!(bad.matches.is_empty());
        assert!(
            bad.error
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .contains("regex")
                || bad.error.is_some(),
            "invalid regex should surface an error"
        );
    }
}
