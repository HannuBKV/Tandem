//! Developer-project detection and explicit build actions for Unreal Engine,
//! Rust, Node.js, Python and Blender folders.
//!
//! Detection is deliberately filesystem-only and deterministic: markers in a
//! directory (and optionally its ancestors for "active project" lookups).
//! Every action is a `program + args` pair shown to the user before it runs in
//! the embedded terminal; nothing is executed automatically.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectKind {
    UnrealEngine,
    Rust,
    Node,
    Python,
    Blender,
}

impl ProjectKind {
    pub fn label(self) -> &'static str {
        match self {
            ProjectKind::UnrealEngine => "Unreal Engine",
            ProjectKind::Rust => "Rust",
            ProjectKind::Node => "Node.js",
            ProjectKind::Python => "Python",
            ProjectKind::Blender => "Blender",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            ProjectKind::UnrealEngine => "applications-games-symbolic",
            ProjectKind::Rust => "text-x-generic-symbolic",
            ProjectKind::Node => "text-x-script-symbolic",
            ProjectKind::Python => "text-x-python-symbolic",
            ProjectKind::Blender => "image-x-generic-symbolic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAction {
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
    pub description: String,
}

impl ProjectAction {
    pub fn new(label: &str, program: &str, args: &[&str], description: &str) -> Self {
        ProjectAction {
            label: label.to_string(),
            program: program.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            description: description.to_string(),
        }
    }

    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec![self.program.clone()];
        argv.extend(self.args.iter().cloned());
        argv
    }

    /// POSIX-shell-safe command line used when feeding the command into the
    /// embedded terminal.
    pub fn command_line(&self) -> String {
        std::iter::once(shell_quote(&self.program))
            .chain(self.args.iter().map(|arg| shell_quote(arg)))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub kind: ProjectKind,
    pub root: PathBuf,
    pub name: String,
    pub actions: Vec<ProjectAction>,
    pub notes: Vec<String>,
}

impl ProjectInfo {
    pub fn summary(&self) -> String {
        format!("{} · {}", self.kind.label(), self.name)
    }
}

/// Single-quote a string for a POSIX shell when needed.
pub fn shell_quote(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,^".contains(c))
    {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Detect a project whose root is `dir` itself (no ancestor walk).
pub fn detect_project(dir: &Path) -> Option<ProjectInfo> {
    detect_project_with_engine(dir, find_ue_engine_root().as_deref())
}

/// Detect the nearest project root starting at `dir` and walking up to (but not
/// above) the user's home directory, or 12 levels.
pub fn detect_project_root(dir: &Path) -> Option<ProjectInfo> {
    detect_project_root_with_engine(dir, find_ue_engine_root().as_deref())
}

pub fn detect_project_root_with_engine(
    dir: &Path,
    engine_root: Option<&Path>,
) -> Option<ProjectInfo> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut current = Some(dir);
    for _ in 0..=12 {
        let cur = current?;
        if let Some(info) = detect_project_with_engine(cur, engine_root) {
            return Some(info);
        }
        if home.as_deref() == Some(cur) {
            break;
        }
        current = cur.parent();
    }
    None
}

/// Detection with an explicit Unreal Engine root (used by tests; production
/// calls pass the result of `find_ue_engine_root`).
pub fn detect_project_with_engine(dir: &Path, engine_root: Option<&Path>) -> Option<ProjectInfo> {
    if !dir.is_dir() {
        return None;
    }
    if let Some(info) = detect_unreal(dir, engine_root) {
        return Some(info);
    }
    if dir.join("Cargo.toml").is_file() {
        return Some(detect_rust(dir));
    }
    if dir.join("package.json").is_file() {
        return Some(detect_node(dir));
    }
    if is_python_project(dir) {
        return Some(detect_python(dir));
    }
    detect_blender(dir)
}

/// Locate an Unreal Engine installation by checking `$UE_ROOT` and a few
/// conventional locations for the Linux build script.
pub fn find_ue_engine_root() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = std::env::var_os("UE_ROOT")
        && !root.is_empty()
    {
        candidates.push(PathBuf::from(root));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        candidates.push(home.join("UnrealEngine"));
        candidates.push(home.join("Epic Games/UE_5.8"));
        candidates.push(home.join("Epic Games/UE_5.7"));
        candidates.push(home.join("Epic Games/UE_5.6"));
    }
    candidates.push(PathBuf::from("/opt/UnrealEngine"));
    candidates.push(PathBuf::from("/opt/unreal-engine"));
    candidates.into_iter().find(|candidate| {
        candidate
            .join("Engine/Build/BatchFiles/Linux/Build.sh")
            .is_file()
    })
}

fn dir_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string())
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map(|read| {
            read.filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    paths
}

fn first_file_with_extension(dir: &Path, ext: &str) -> Option<PathBuf> {
    let ext = ext.to_ascii_lowercase();
    sorted_entries(dir).into_iter().find(|path| {
        path.is_file()
            && path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase() == ext)
                .unwrap_or(false)
    })
}

fn all_files_with_extension(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let ext = ext.to_ascii_lowercase();
    sorted_entries(dir)
        .into_iter()
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase() == ext)
                    .unwrap_or(false)
        })
        .collect()
}

fn detect_unreal(dir: &Path, engine_root: Option<&Path>) -> Option<ProjectInfo> {
    let uproject = first_file_with_extension(dir, "uproject")?;
    let name = uproject
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir_name(dir));
    let uproject_arg = uproject.to_string_lossy().into_owned();
    let mut actions = vec![ProjectAction::new(
        "Open in Unreal Editor",
        "UnrealEditor",
        &[uproject_arg.as_str()],
        "Launch UnrealEditor with this .uproject",
    )];
    let mut notes = Vec::new();
    let build_script = engine_root.map(|root| root.join("Engine/Build/BatchFiles/Linux/Build.sh"));
    if let Some(script) = build_script.filter(|script| script.is_file()) {
        let target = format!("{name}Editor");
        let project_arg = format!("-project={uproject_arg}");
        actions.push(ProjectAction::new(
            &format!("Build {target} (Linux Development)"),
            &script.to_string_lossy(),
            &[
                target.as_str(),
                "Linux",
                "Development",
                project_arg.as_str(),
            ],
            "Run Unreal Automation Tool Build.sh for the editor target",
        ));
    } else {
        notes.push(
            "Unreal Engine was not found (set UE_ROOT to an engine install with Engine/Build/BatchFiles/Linux/Build.sh) — the Build action is unavailable."
                .to_string(),
        );
    }
    Some(ProjectInfo {
        kind: ProjectKind::UnrealEngine,
        root: dir.to_path_buf(),
        name,
        actions,
        notes,
    })
}

fn toml_section_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed.trim_matches(|c| c == '[' || c == ']').trim() == section;
            continue;
        }
        if !in_section || trimmed.starts_with('#') {
            continue;
        }
        if let Some((name, value)) = trimmed.split_once('=')
            && name.trim() == key
        {
            let value = value.split('#').next().unwrap_or("").trim();
            let value = value.trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn detect_rust(dir: &Path) -> ProjectInfo {
    let text = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    let name = toml_section_value(&text, "package", "name").unwrap_or_else(|| dir_name(dir));
    let actions = vec![
        ProjectAction::new(
            "Build (cargo build)",
            "cargo",
            &["build"],
            "Compile this Cargo package in debug mode",
        ),
        ProjectAction::new(
            "Test (cargo test)",
            "cargo",
            &["test"],
            "Run the Cargo test suite",
        ),
        ProjectAction::new(
            "Check & Lint (cargo clippy --all-targets)",
            "cargo",
            &["clippy", "--all-targets"],
            "Type-check all targets with Clippy",
        ),
    ];
    ProjectInfo {
        kind: ProjectKind::Rust,
        root: dir.to_path_buf(),
        name,
        actions,
        notes: Vec::new(),
    }
}

fn node_package_manager(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").is_file() {
        "pnpm"
    } else if dir.join("yarn.lock").is_file() {
        "yarn"
    } else if dir.join("bun.lock").is_file() || dir.join("bun.lockb").is_file() {
        "bun"
    } else {
        "npm"
    }
}

fn detect_node(dir: &Path) -> ProjectInfo {
    let text = fs::read_to_string(dir.join("package.json")).unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    let name = value
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| dir_name(dir));
    let manager = node_package_manager(dir);
    let mut actions = vec![ProjectAction::new(
        &format!("Install dependencies ({manager})"),
        manager,
        &["install"],
        &format!("Run {manager} install in this folder"),
    )];
    let mut script_names: Vec<String> = value
        .get("scripts")
        .and_then(|v| v.as_object())
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    script_names.sort();
    // Put the common lifecycle scripts first, then the rest alphabetically.
    let preferred = ["build", "test", "start", "dev", "lint", "check"];
    let mut ordered: Vec<String> = Vec::new();
    for script in preferred {
        if script_names.iter().any(|name| name == script) {
            ordered.push(script.to_string());
        }
    }
    for script in script_names {
        if !ordered.contains(&script) {
            ordered.push(script);
        }
    }
    for script in ordered.iter().take(24) {
        let command_preview = value
            .get("scripts")
            .and_then(|scripts| scripts.get(script))
            .and_then(|cmd| cmd.as_str())
            .unwrap_or("");
        let description = if command_preview.is_empty() {
            format!("{manager} run {script}")
        } else {
            format!("{manager} run {script} — {command_preview}")
        };
        actions.push(ProjectAction::new(
            &format!("Run script: {script}"),
            manager,
            &["run", script],
            &description,
        ));
    }
    let mut notes = Vec::new();
    if ordered.is_empty() {
        notes.push("No scripts were found in package.json.".to_string());
    } else if ordered.len() > 24 {
        notes.push(format!(
            "{} scripts in package.json; only the first 24 are listed.",
            ordered.len()
        ));
    }
    ProjectInfo {
        kind: ProjectKind::Node,
        root: dir.to_path_buf(),
        name,
        actions,
        notes,
    }
}

fn is_python_project(dir: &Path) -> bool {
    const MARKERS: &[&str] = &[
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "requirements.txt",
        "Pipfile",
        "pytest.ini",
        "tox.ini",
    ];
    MARKERS.iter().any(|marker| dir.join(marker).is_file())
}

fn detect_python(dir: &Path) -> ProjectInfo {
    let name = fs::read_to_string(dir.join("pyproject.toml"))
        .ok()
        .and_then(|text| {
            toml_section_value(&text, "project", "name")
                .or_else(|| toml_section_value(&text, "tool.poetry", "name"))
        })
        .unwrap_or_else(|| dir_name(dir));
    let mut actions = Vec::new();
    if dir.join("requirements.txt").is_file() {
        actions.push(ProjectAction::new(
            "Install dependencies (requirements.txt)",
            "python3",
            &["-m", "pip", "install", "-r", "requirements.txt"],
            "Install requirements with pip",
        ));
    }
    if dir.join("pyproject.toml").is_file() || dir.join("setup.py").is_file() {
        actions.push(ProjectAction::new(
            "Install package (pip editable)",
            "python3",
            &["-m", "pip", "install", "-e", "."],
            "Editable install of this package with pip",
        ));
    }
    if dir.join("Pipfile").is_file() {
        actions.push(ProjectAction::new(
            "Install with Pipenv",
            "pipenv",
            &["install"],
            "Create/update the Pipenv environment",
        ));
    }
    let has_pytest_config = dir.join("pytest.ini").is_file()
        || dir.join("tox.ini").is_file()
        || fs::read_to_string(dir.join("pyproject.toml"))
            .map(|text| text.contains("[tool.pytest"))
            .unwrap_or(false);
    let has_tests_dir = dir.join("tests").is_dir();
    let has_test_files = fs::read_dir(dir)
        .map(|read| {
            read.filter_map(|entry| entry.ok()).any(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                entry.path().is_file()
                    && ((name.starts_with("test_") && name.ends_with(".py"))
                        || name.ends_with("_test.py"))
            })
        })
        .unwrap_or(false);
    if has_pytest_config || has_tests_dir || has_test_files {
        actions.push(ProjectAction::new(
            "Run tests (pytest)",
            "python3",
            &["-m", "pytest", "-q"],
            "Run pytest in this folder",
        ));
    }
    let mut notes = Vec::new();
    if actions.is_empty() {
        notes.push(
            "Python markers found, but there are no requirements, packaging metadata or pytest tests to act on."
                .to_string(),
        );
    }
    ProjectInfo {
        kind: ProjectKind::Python,
        root: dir.to_path_buf(),
        name,
        actions,
        notes,
    }
}

fn detect_blender(dir: &Path) -> Option<ProjectInfo> {
    let mut blends = all_files_with_extension(dir, "blend");
    if blends.is_empty() {
        return None;
    }
    // Most recently modified .blend first (ties broken by name).
    blends.sort_by(|a, b| {
        let modified = |path: &Path| {
            fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs())
                .unwrap_or(0)
        };
        modified(b).cmp(&modified(a)).then_with(|| a.cmp(b))
    });
    let newest = blends[0].clone();
    let file_name = newest
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| newest.display().to_string());
    let newest_arg = newest.to_string_lossy().into_owned();
    let mut actions = vec![ProjectAction::new(
        &format!("Open {file_name} in Blender"),
        "blender",
        &[newest_arg.as_str()],
        "Open the most recently modified .blend file in Blender",
    )];
    if file_name != "untitled.blend" {
        actions.push(ProjectAction::new(
            "Open Blender",
            "blender",
            &[],
            "Start Blender without a file",
        ));
    }
    let notes = if blends.len() > 1 {
        vec![format!(
            "{} .blend files in this folder; the newest is offered for opening.",
            blends.len()
        )]
    } else {
        Vec::new()
    };
    Some(ProjectInfo {
        kind: ProjectKind::Blender,
        root: dir.to_path_buf(),
        name: dir_name(dir),
        actions,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, data: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    #[test]
    fn shell_quote_handles_spaces_and_quotes() {
        assert_eq!(shell_quote("cargo"), "cargo");
        assert_eq!(
            shell_quote("-project=/tmp/My Game/Game.uproject"),
            "'-project=/tmp/My Game/Game.uproject'"
        );
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
        let action = ProjectAction::new("Run", "echo", &["hello world"], "test");
        assert_eq!(action.command_line(), "echo 'hello world'");
        assert_eq!(action.argv(), vec!["echo", "hello world"]);
    }

    #[test]
    fn detects_rust_and_reads_package_name() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("Cargo.toml"),
            "[package]\nname = \"my_crate\"\nversion = \"0.1.0\"\n",
        );
        let info = detect_project(tmp.path()).unwrap();
        assert_eq!(info.kind, ProjectKind::Rust);
        assert_eq!(info.name, "my_crate");
        assert!(
            info.actions
                .iter()
                .any(|a| a.command_line() == "cargo build")
        );
        assert!(
            info.actions
                .iter()
                .any(|a| a.command_line() == "cargo test")
        );
        assert!(
            info.actions
                .iter()
                .any(|a| a.command_line() == "cargo clippy --all-targets")
        );
        assert_eq!(info.summary(), "Rust · my_crate");

        // Ancestor lookup finds the project from a subfolder.
        let sub = tmp.path().join("src/deep");
        fs::create_dir_all(&sub).unwrap();
        let root_info = detect_project_root(&sub).unwrap();
        assert_eq!(root_info.root, tmp.path());
    }

    #[test]
    fn detects_node_scripts_and_package_managers() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("package.json"),
            r#"{"name":"ui-app","scripts":{"test":"vitest","build":"vite build","dev":"vite"}}"#,
        );
        let info = detect_project(tmp.path()).unwrap();
        assert_eq!(info.kind, ProjectKind::Node);
        assert_eq!(info.name, "ui-app");
        let lines: Vec<String> = info.actions.iter().map(|a| a.command_line()).collect();
        assert_eq!(lines[0], "npm install");
        assert!(lines.contains(&"npm run build".to_string()));
        assert!(lines.contains(&"npm run test".to_string()));
        assert!(lines.contains(&"npm run dev".to_string()));
        // build/test/dev come before other scripts.
        let build_idx = lines.iter().position(|l| l == "npm run build").unwrap();
        let dev_idx = lines.iter().position(|l| l == "npm run dev").unwrap();
        assert!(build_idx < dev_idx);

        fs::write(tmp.path().join("pnpm-lock.yaml"), "lockfileVersion: 9").unwrap();
        let info = detect_project(tmp.path()).unwrap();
        assert_eq!(info.actions[0].command_line(), "pnpm install");
        assert!(
            info.actions
                .iter()
                .any(|a| a.command_line() == "pnpm run build")
        );

        fs::write(tmp.path().join("yarn.lock"), "").unwrap();
        fs::remove_file(tmp.path().join("pnpm-lock.yaml")).unwrap();
        assert_eq!(
            detect_project(tmp.path()).unwrap().actions[0].command_line(),
            "yarn install"
        );

        write(&tmp.path().join("package.json"), r#"{"name":"plain"}"#);
        let info = detect_project(tmp.path()).unwrap();
        assert_eq!(info.kind, ProjectKind::Node);
        assert!(info.notes.iter().any(|n| n.contains("No scripts")));
        assert_eq!(info.actions.len(), 1);
    }

    #[test]
    fn detects_python_projects_and_actions() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("pyproject.toml"),
            "[project]\nname = \"widgets\"\n",
        );
        write(&tmp.path().join("requirements.txt"), "pytest\n");
        write(
            &tmp.path().join("tests/test_widgets.py"),
            "def test_ok():\n    assert True\n",
        );
        let info = detect_project(tmp.path()).unwrap();
        assert_eq!(info.kind, ProjectKind::Python);
        assert_eq!(info.name, "widgets");
        let lines: Vec<String> = info.actions.iter().map(|a| a.command_line()).collect();
        assert!(lines.contains(&"python3 -m pip install -r requirements.txt".to_string()));
        assert!(lines.contains(&"python3 -m pip install -e .".to_string()));
        assert!(lines.contains(&"python3 -m pytest -q".to_string()));

        // A bare python marker without deps/tests still detects (notes explain).
        let empty = tempfile::tempdir().unwrap();
        write(&empty.path().join("setup.cfg"), "[metadata]\nname = x\n");
        let info = detect_project(empty.path()).unwrap();
        assert_eq!(info.kind, ProjectKind::Python);
        assert!(info.actions.is_empty());
        assert!(info.notes.iter().any(|n| n.contains("no requirements")));
    }

    #[test]
    fn detects_blender_folders_and_newest_blend() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("old blend.blend"), "old");
        write(&tmp.path().join("new.blend"), "new");
        write(&tmp.path().join("notes.txt"), "x");
        // Make new.blend newer to verify ordering.
        let now = std::time::SystemTime::now();
        fs::File::options()
            .write(true)
            .open(tmp.path().join("new.blend"))
            .unwrap()
            .set_modified(now)
            .unwrap();
        let old_time = now - std::time::Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(tmp.path().join("old blend.blend"))
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let info = detect_project(tmp.path()).unwrap();
        assert_eq!(info.kind, ProjectKind::Blender);
        assert!(info.actions[0].label.contains("new.blend"));
        let argv = info.actions[0].argv();
        assert_eq!(argv[0], "blender");
        assert!(argv[1].ends_with("new.blend"));
        assert!(info.actions.iter().any(|a| a.command_line() == "blender"));
        assert!(info.notes.iter().any(|n| n.contains("2 .blend files")));
    }

    #[test]
    fn detects_unreal_with_and_without_engine() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("MyGame.uproject"), "{}");
        let info = detect_project_with_engine(tmp.path(), None).unwrap();
        assert_eq!(info.kind, ProjectKind::UnrealEngine);
        assert_eq!(info.name, "MyGame");
        assert_eq!(info.actions.len(), 1);
        assert_eq!(info.actions[0].program, "UnrealEditor");
        assert!(info.notes.iter().any(|n| n.contains("UE_ROOT")));

        let engine = tempfile::tempdir().unwrap();
        write(
            &engine.path().join("Engine/Build/BatchFiles/Linux/Build.sh"),
            "#!/bin/sh\n",
        );
        let info = detect_project_with_engine(tmp.path(), Some(engine.path())).unwrap();
        assert_eq!(info.actions.len(), 2);
        let build = &info.actions[1];
        assert!(build.label.contains("Build MyGameEditor"));
        assert!(build.program.ends_with("Build.sh"));
        assert!(build.args.iter().any(|a| a == "MyGameEditor"));
        assert!(build.args.iter().any(|a| a == "Linux"));
        let command = build.command_line();
        assert!(command.contains("MyGameEditor Linux Development -project="));
    }

    #[test]
    fn unknown_folder_has_no_project() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("readme.txt"), "hello");
        assert!(detect_project(tmp.path()).is_none());
        assert!(
            detect_project_root_with_engine(tmp.path(), None).is_none()
                || detect_project_root_with_engine(tmp.path(), None)
                    .map(|info| info.root != tmp.path())
                    .unwrap_or(true)
        );
    }
}
