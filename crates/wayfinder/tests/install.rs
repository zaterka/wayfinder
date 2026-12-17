//! Harness installation: the configuration a client reads and the instructions
//! a model reads, merged rather than replaced.

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// Run the binary in one project directory with a private home directory.
fn wayfinder(project: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wayfinder"))
        .args(args)
        .current_dir(project)
        .env("HOME", home)
        // Pin the update-check cache: on Windows the cache prefers LOCALAPPDATA
        // over home, so without this the tests would write into the runner's
        // real profile (tests/cli.rs and tests/mcp.rs pin it the same way).
        .env("WAYFINDER_CACHE_DIR", project.join("update-cache"))
        .output()
        .expect("run wayfinder")
}

/// One project with an initialised pool and a private home.
fn project() -> (tempfile::TempDir, tempfile::TempDir) {
    let project = tempfile::tempdir().expect("project");
    let home = tempfile::tempdir().expect("home");
    let init = wayfinder(project.path(), home.path(), &["init"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    (project, home)
}

/// Read one JSON file.
fn json_at(path: &Path) -> Value {
    let text =
        fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).expect("valid json")
}

/// The binary under test, as an absolute path.
fn recorded_command() -> &'static str {
    env!("CARGO_BIN_EXE_wayfinder")
}

/// One path with its symlinks resolved.
///
/// `current_exe()` reports the path with parent directories canonicalized, so a
/// raw string compare against the compiler's copy is only accidentally true
/// (`/var` is a symlink to `/private/var` on macOS).
fn canonical(path: &str) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|error| panic!("canonicalize {path}: {error}"))
        .to_string_lossy()
        .into_owned()
}

/// Assert one entry records a command a harness can resolve: the installing
/// binary's own absolute path.
fn assert_command_is(entry: &Value, expected: &str) {
    let written = entry["command"]
        .as_str()
        .unwrap_or_else(|| panic!("no command in {entry}"));
    assert_eq!(
        canonical(written),
        canonical(expected),
        "recorded {written:?}"
    );
}

#[test]
fn claude_gets_an_mcp_entry_and_an_instruction_block() {
    let (project, home) = project();
    let output = wayfinder(project.path(), home.path(), &["install", "claude"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let config = json_at(&project.path().join(".mcp.json"));
    assert_command_is(&config["mcpServers"]["wayfinder"], recorded_command());
    assert_eq!(config["mcpServers"]["wayfinder"]["args"][0], "mcp");

    let instructions = fs::read_to_string(project.path().join("CLAUDE.md")).expect("CLAUDE.md");
    assert!(instructions.contains("<!-- wayfinder:begin -->"));
    assert!(instructions.contains("Workspace memory (wayfinder)"));
    assert!(instructions.contains("`memory_search`"));
    assert!(instructions.contains("`memory_save`"));
    assert!(instructions.ends_with("<!-- wayfinder:end -->\n"));
}

#[test]
fn a_second_install_changes_nothing() {
    let (project, home) = project();
    assert!(
        wayfinder(project.path(), home.path(), &["install", "claude"])
            .status
            .success()
    );
    let first_config = fs::read_to_string(project.path().join(".mcp.json")).expect("config");
    let first_instructions =
        fs::read_to_string(project.path().join("CLAUDE.md")).expect("instructions");

    let again = wayfinder(project.path(), home.path(), &["install", "claude"]);
    assert!(again.status.success());
    let report = String::from_utf8_lossy(&again.stdout);
    assert!(report.contains("left"), "{report}");
    assert_eq!(
        fs::read_to_string(project.path().join(".mcp.json")).expect("config"),
        first_config
    );
    assert_eq!(
        fs::read_to_string(project.path().join("CLAUDE.md")).expect("instructions"),
        first_instructions
    );
    // The block appears exactly once, whatever the number of installs.
    assert_eq!(
        first_instructions
            .matches("<!-- wayfinder:begin -->")
            .count(),
        1
    );
}

#[test]
fn an_existing_entry_is_left_alone_until_force() {
    let (project, home) = project();
    fs::write(
        project.path().join(".mcp.json"),
        r#"{"mcpServers":{"wayfinder":{"command":"other-binary","args":["serve"]},"keep":{"command":"keep"}}}"#,
    )
    .expect("pre-existing config");

    let refused = wayfinder(project.path(), home.path(), &["install", "claude"]);
    assert!(refused.status.success());
    let report = String::from_utf8_lossy(&refused.stdout);
    assert!(report.contains("already exists"), "{report}");
    let config = json_at(&project.path().join(".mcp.json"));
    assert_eq!(config["mcpServers"]["wayfinder"]["command"], "other-binary");
    assert_eq!(config["mcpServers"]["keep"]["command"], "keep");

    let forced = wayfinder(
        project.path(),
        home.path(),
        &["install", "claude", "--force"],
    );
    assert!(forced.status.success());
    let config = json_at(&project.path().join(".mcp.json"));
    assert_command_is(&config["mcpServers"]["wayfinder"], recorded_command());
    // The forced install keeps the harness's other servers.
    assert_eq!(config["mcpServers"]["keep"]["command"], "keep");
}

#[test]
fn existing_instructions_keep_their_prose_around_the_block() {
    let (project, home) = project();
    fs::write(
        project.path().join("CLAUDE.md"),
        "# House rules\n\nBe brief.\n",
    )
    .expect("preamble");
    assert!(
        wayfinder(project.path(), home.path(), &["install", "claude"])
            .status
            .success()
    );
    let instructions = fs::read_to_string(project.path().join("CLAUDE.md")).expect("instructions");
    assert!(instructions.starts_with("# House rules"));
    assert!(instructions.contains("Be brief."));
    assert!(instructions.contains("Workspace memory (wayfinder)"));

    // A second run replaces the block instead of appending another copy.
    assert!(
        wayfinder(
            project.path(),
            home.path(),
            &["install", "claude", "--force"]
        )
        .status
        .success()
    );
    let instructions = fs::read_to_string(project.path().join("CLAUDE.md")).expect("instructions");
    assert_eq!(instructions.matches("<!-- wayfinder:begin -->").count(), 1);
    assert!(instructions.starts_with("# House rules"));
}

#[test]
fn copilot_cursor_and_gemini_get_their_own_shapes() {
    let (project, home) = project();
    assert!(
        wayfinder(project.path(), home.path(), &["install", "copilot"])
            .status
            .success()
    );
    let vscode = json_at(&project.path().join(".vscode/mcp.json"));
    assert_eq!(vscode["servers"]["wayfinder"]["type"], "stdio");
    assert_eq!(vscode["servers"]["wayfinder"]["args"][0], "mcp");
    assert_command_is(&vscode["servers"]["wayfinder"], recorded_command());
    assert!(
        project
            .path()
            .join(".github/copilot-instructions.md")
            .is_file()
    );

    assert!(
        wayfinder(project.path(), home.path(), &["install", "cursor"])
            .status
            .success()
    );
    let cursor = json_at(&project.path().join(".cursor/mcp.json"));
    assert_command_is(&cursor["mcpServers"]["wayfinder"], recorded_command());
    assert!(project.path().join(".cursor/rules/wayfinder.mdc").is_file());

    assert!(
        wayfinder(project.path(), home.path(), &["install", "gemini"])
            .status
            .success()
    );
    let gemini = json_at(&project.path().join(".gemini/settings.json"));
    assert_command_is(&gemini["mcpServers"]["wayfinder"], recorded_command());
    assert!(project.path().join("GEMINI.md").is_file());
}

#[test]
fn codex_gets_a_toml_table_in_the_home_configuration() {
    let (project, home) = project();
    assert!(
        wayfinder(project.path(), home.path(), &["install", "codex"])
            .status
            .success()
    );
    let config = fs::read_to_string(home.path().join(".codex/config.toml")).expect("config");
    assert!(config.contains("[mcp_servers.wayfinder]"), "{config}");
    // The writer debug-quotes the command, which is the escaping a Windows
    // path with backslashes needs. `current_exe` may canonicalize the path
    // (a symlinked checkout), so either spelling counts.
    let recorded = recorded_command();
    assert!(
        config.contains(&format!("command = {recorded:?}"))
            || config.contains(&format!("command = {:?}", canonical(recorded))),
        "{config}"
    );
    assert!(config.contains("args = [\"mcp\"]"), "{config}");
    assert!(project.path().join("AGENTS.md").is_file());

    // A user's own configuration keeps its other tables.
    let second_project = tempfile::tempdir().expect("project");
    let second_home = tempfile::tempdir().expect("home");
    assert!(
        wayfinder(second_project.path(), second_home.path(), &["init"])
            .status
            .success()
    );
    fs::create_dir_all(second_home.path().join(".codex")).expect("codex dir");
    fs::write(
        second_home.path().join(".codex/config.toml"),
        "[model]\nname = \"qwen3\"\n",
    )
    .expect("preexisting");
    assert!(
        wayfinder(
            second_project.path(),
            second_home.path(),
            &["install", "codex"]
        )
        .status
        .success()
    );
    let config = fs::read_to_string(second_home.path().join(".codex/config.toml")).expect("config");
    assert!(config.contains("[model]"), "{config}");
    assert!(config.contains("[mcp_servers.wayfinder]"), "{config}");
}

#[test]
fn the_generic_harness_gets_commands_not_tools() {
    let (project, home) = project();
    let output = wayfinder(project.path(), home.path(), &["install", "agents"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let instructions = fs::read_to_string(project.path().join("AGENTS.md")).expect("AGENTS.md");
    assert!(
        instructions.contains("`wayfinder search \"<question>\"`"),
        "{instructions}"
    );
    assert!(!instructions.contains("`memory_search`"), "{instructions}");
    assert!(!project.path().join(".mcp.json").exists());
    // No MCP entry is written, so the commit warning has nothing to warn about.
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(!report.contains("records this machine's path"), "{report}");
}

/// This platform's binary file name: `.exe` on Windows only.
fn binary_name() -> &'static str {
    if cfg!(windows) {
        "wayfinder.exe"
    } else {
        "wayfinder"
    }
}

/// Copy the test binary to `destination`, making the copy runnable.
fn copy_binary(destination: &Path) {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).expect("copy destination dir");
    }
    fs::copy(env!("CARGO_BIN_EXE_wayfinder"), destination).expect("copy binary");
    // A `PATH` lookup only accepts a file with an execute bit, and the copy
    // keeps the source's mode only where the platform carries one.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(destination).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(destination, permissions).expect("chmod");
    }
}

/// Run one copy of the binary in a project directory with a private home, a
/// pinned cache, no `WAYFINDER_ROOT`, and `PATH` set to exactly one directory.
fn run_copy(exe: &Path, project: &Path, home: &Path, path: &Path, args: &[&str]) -> Output {
    Command::new(exe)
        .args(args)
        .current_dir(project)
        .env("HOME", home)
        .env("WAYFINDER_CACHE_DIR", project.join("update-cache"))
        .env("PATH", path)
        .env_remove("WAYFINDER_ROOT")
        .output()
        .expect("run wayfinder")
}

#[test]
fn a_wheel_installed_binary_records_the_path_entry_point() {
    // The `uv`/`pip` layout: the running binary sits inside a version-specific
    // venv that moves on the next upgrade, so the entry must name the stable
    // entry point on `PATH` instead.
    let base = tempfile::tempdir().expect("base");
    let project = tempfile::tempdir().expect("project");
    let home = tempfile::tempdir().expect("home");

    let venv_copy = base
        .path()
        .join("venv/lib/python3.13/site-packages/wayfinder_cli/bin")
        .join(binary_name());
    copy_binary(&venv_copy);
    let entry_point = base.path().join("bin").join(binary_name());
    copy_binary(&entry_point);

    let output = run_copy(
        &venv_copy,
        project.path(),
        home.path(),
        &base.path().join("bin"),
        &["install", "claude"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let config = json_at(&project.path().join(".mcp.json"));
    assert_command_is(
        &config["mcpServers"]["wayfinder"],
        &entry_point.to_string_lossy(),
    );
}

#[test]
fn a_renamed_binary_falls_back_to_the_path_entry_point_and_then_to_itself() {
    // A renamed binary is not ours to advertise, so the entry falls back to the
    // name on `PATH`, and to the renamed copy itself when nothing is.
    let base = tempfile::tempdir().expect("base");
    let project = tempfile::tempdir().expect("project");
    let home = tempfile::tempdir().expect("home");

    let renamed = base.path().join(if cfg!(windows) {
        "renamed_wayfinder.exe"
    } else {
        "renamed_wayfinder"
    });
    copy_binary(&renamed);
    let entry_point = base.path().join("bin").join(binary_name());
    copy_binary(&entry_point);

    // With the real name on `PATH`, the entry names it.
    let output = run_copy(
        &renamed,
        project.path(),
        home.path(),
        &base.path().join("bin"),
        &["install", "claude"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let config = json_at(&project.path().join(".mcp.json"));
    assert_command_is(
        &config["mcpServers"]["wayfinder"],
        &entry_point.to_string_lossy(),
    );

    // With nothing on `PATH`, the renamed copy's own path is the best answer
    // left, and the entry records it.
    let output = run_copy(
        &renamed,
        project.path(),
        home.path(),
        Path::new(""),
        &["install", "claude", "--force"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let config = json_at(&project.path().join(".mcp.json"));
    assert_command_is(
        &config["mcpServers"]["wayfinder"],
        &renamed.to_string_lossy(),
    );
}

#[test]
fn install_command_override_writes_the_requested_command() {
    let (project, home) = project();
    let installed = wayfinder(
        project.path(),
        home.path(),
        &["install", "claude", "--command", "wayfinder"],
    );
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    // The override is written verbatim, so a shell-resolved name survives for a
    // project whose configuration is shared.
    let config = json_at(&project.path().join(".mcp.json"));
    assert_eq!(config["mcpServers"]["wayfinder"]["command"], "wayfinder");

    let again = wayfinder(
        project.path(),
        home.path(),
        &["install", "claude", "--command", "wayfinder"],
    );
    assert!(again.status.success());
    let report = String::from_utf8_lossy(&again.stdout);
    assert!(report.contains("already installed"), "{report}");
}

#[test]
fn a_bare_name_entry_is_kept_and_explained() {
    let (project, home) = project();
    fs::write(
        project.path().join(".mcp.json"),
        r#"{"mcpServers":{"wayfinder":{"command":"wayfinder","args":["mcp"]},"keep":{"command":"keep"}}}"#,
    )
    .expect("pre-existing config");

    // An entry written before this change keeps working, and the report says
    // what it costs: a GUI-launched harness cannot resolve the bare name.
    let kept = wayfinder(project.path(), home.path(), &["install", "claude"]);
    assert!(
        kept.status.success(),
        "{}",
        String::from_utf8_lossy(&kept.stderr)
    );
    let report = String::from_utf8_lossy(&kept.stdout);
    assert!(report.contains("cannot resolve"), "{report}");
    assert!(
        report.contains(recorded_command()) || report.contains(&canonical(recorded_command())),
        "{report}"
    );
    let config = json_at(&project.path().join(".mcp.json"));
    assert_eq!(config["mcpServers"]["wayfinder"]["command"], "wayfinder");
    assert_eq!(config["mcpServers"]["keep"]["command"], "keep");

    // `--force` is the caller's decision, and then the entry is rewritten.
    let forced = wayfinder(
        project.path(),
        home.path(),
        &["install", "claude", "--force"],
    );
    assert!(forced.status.success());
    let config = json_at(&project.path().join(".mcp.json"));
    assert_command_is(&config["mcpServers"]["wayfinder"], recorded_command());
    assert_eq!(config["mcpServers"]["keep"]["command"], "keep");
}

#[test]
fn global_install_follows_userprofile_when_home_is_absent() {
    // Windows sets no HOME; the home chain must fall through to USERPROFILE
    // instead of resolving to `.` and writing the user config into the current
    // directory. On macOS/Linux USERPROFILE is simply another variable the same
    // code reads, so the test holds on every platform. A missing HOME and an
    // empty HOME are both "no HOME" to the chain, so both are exercised.
    for empty_home in [false, true] {
        let project = tempfile::tempdir().expect("project");
        let profile = tempfile::tempdir().expect("profile");
        let mut command = Command::new(env!("CARGO_BIN_EXE_wayfinder"));
        command
            .args(["install", "claude", "--global"])
            .current_dir(project.path())
            .env("USERPROFILE", profile.path())
            // Keep the update-check cache out of every real home.
            .env("WAYFINDER_CACHE_DIR", project.path().join("update-cache"));
        if empty_home {
            command.env("HOME", "");
        } else {
            command.env_remove("HOME");
        }
        let output = command.output().expect("run wayfinder");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );

        // The configuration landed under the profile directory …
        let config = json_at(&profile.path().join(".claude.json"));
        assert_command_is(&config["mcpServers"]["wayfinder"], recorded_command());
        assert!(profile.path().join(".claude/CLAUDE.md").is_file());
        // … and nowhere in the directory the command ran in.
        assert!(!project.path().join(".claude.json").exists());
        assert!(!project.path().join(".claude").exists());
        assert!(!project.path().join("CLAUDE.md").exists());
    }
}
