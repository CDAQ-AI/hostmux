//! What a tag needs to become a release, tried in throwaway repositories, and what the release
//! workflow may do.

#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use temp::TempDir;

const WORKFLOW: &str = include_str!("../.github/workflows/release.yml");
const MAKEFILE: &str = include_str!("../Makefile");
const CHANGELOG: &str = "# Changelog\n\n## [Unreleased]\n\n## [1.2.3] - 2027-01-01\n\n- A thing.\n";

fn git(at: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(at)
        .output()
        .expect("git");
    assert!(output.status.success(), "{args:?}: {output:?}");
}

/// A repository whose main has this version and this changelog.
fn repository(version: &str, changelog: &str) -> TempDir {
    let directory = TempDir::new();
    let at = directory.path();
    git(at, &["init", "-q"]);
    let manifest = format!("[package]\nname = \"hostmux\"\nversion = \"{version}\"\n");
    fs::write(at.join("Cargo.toml"), manifest).expect("a manifest");
    fs::write(at.join("CHANGELOG.md"), changelog).expect("a changelog");
    git(at, &["add", "."]);
    git(at, &["commit", "-q", "-m", "one"]);
    git(at, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    directory
}

fn check(at: &Path, tag: &str) -> Result<String, String> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/release/check.sh");
    let output = Command::new(script)
        .arg(tag)
        .current_dir(at)
        .output()
        .expect("the script");
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8(text).expect("text");
    if output.status.success() {
        Ok(text)
    } else {
        Err(text)
    }
}

#[test]
fn a_tag_agrees_with_the_version_and_the_changelog_and_is_on_main() {
    let good = repository("1.2.3", CHANGELOG);
    let at = good.path();
    git(at, &["tag", "-a", "v1.2.3", "-m", "it"]);
    check(at, "v1.2.3").expect("it is good");

    let refused = |at: &Path, tag: &str, why: &str| {
        let text = check(at, tag).expect_err(tag);
        assert!(text.contains(why), "{tag}: {text}");
    };
    refused(at, "v1.2.4", "there is no tag");
    for tag in ["1.2.3", "v1.2", "v1.2.3-rc.1", "v01.2.3", "v1.2.3;id", "-h"] {
        refused(at, tag, "a tag is named v1.2.3");
    }
    git(at, &["tag", "v1.3.0"]);
    refused(at, "v1.3.0", "Cargo.toml has version 1.2.3");

    // A commit that is not on main, though everything else is right.
    git(at, &["commit", "-q", "--allow-empty", "-m", "two"]);
    git(at, &["tag", "-f", "v1.2.3"]);
    refused(at, "v1.2.3", "is not on main");

    for changelog in [
        "# Changelog\n\n## [Unreleased]\n\n- A thing.\n",
        "## [1.2.3] - soon\n\n- A thing.\n",
        "## [1.2.3] - 2027-01-01\n\n## [1.2.2] - 2026-01-01\n\n- A thing.\n",
        "## [11.2.3] - 2027-01-01\n\n- A thing.\n",
    ] {
        let other = repository("1.2.3", changelog);
        git(other.path(), &["tag", "v1.2.3"]);
        refused(other.path(), "v1.2.3", "CHANGELOG.md has no part");
    }
}

/// The workflow prepares and the owner signs and publishes.
#[test]
fn the_release_workflow_publishes_nothing_and_knows_no_key() {
    let permissions: Vec<&str> = WORKFLOW
        .lines()
        .skip_while(|line| *line != "permissions:")
        .skip(1)
        .take_while(|line| line.starts_with(' '))
        .collect();
    assert_eq!(permissions, ["  contents: read"]);
    assert_eq!(WORKFLOW.matches("permissions:").count(), 1);
    for word in [
        "secrets.",
        "gh release",
        "PRIVATE KEY",
        "-sign",
        "pull_request",
    ] {
        assert!(!WORKFLOW.contains(word), "{word}");
    }
    // Every action by its commit, and no text of somebody else's inside a command.
    for line in WORKFLOW.lines() {
        if let Some((_, action)) = line.split_once("uses: ") {
            let (_, commit) = action.split_once('@').expect("a commit");
            let commit = commit.split(' ').next().expect("a commit");
            assert!(commit.len() == 40, "{line}");
            assert!(commit.bytes().all(|it| it.is_ascii_hexdigit()), "{line}");
        }
    }
    for run in WORKFLOW.split("run: ").skip(1) {
        let command = run.split("\n      - ").next().expect("a command");
        assert!(!command.contains("${{"), "{command}");
    }
    // It builds what anybody can build.
    assert!(WORKFLOW.contains("make release\n") && WORKFLOW.contains("make release-check"));
}

/// The owner decides on these before they are in a release.
#[test]
fn a_released_program_leaves_out_what_is_not_decided() {
    let features = MAKEFILE
        .lines()
        .find_map(|line| line.strip_prefix("RELEASE := "));
    let features: Vec<&str> = features.expect("the features").split(',').collect();
    assert!(features.contains(&"upgrade"));
    for feature in features {
        assert!(
            !["priority", "vast-listing", "clore", "lium", "usage"].contains(&feature),
            "{feature}"
        );
    }
}

/// What is said of the first release is what its build has.
#[test]
fn the_changelog_promises_no_command_that_a_release_leaves_out() {
    let released = include_str!("../CHANGELOG.md");
    let features = MAKEFILE
        .lines()
        .find_map(|line| line.strip_prefix("RELEASE := "));
    let features = features.expect("the features");
    for (feature, says) in [("priority", "set priority"), ("usage", "`usage`")] {
        assert!(
            features.contains(feature) || !released.contains(says),
            "{says}"
        );
    }
}

/// The build with doubles of the compiler and of `readelf`: the last says what the program is.
fn build(readelf: &str) -> (bool, String) {
    let directory = TempDir::new();
    let at = directory.path();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let script = |name: &str, text: &str| {
        let path = at.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{text}\n")).expect("a double");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("a mode");
    };
    let target = "x86_64-unknown-linux-musl";
    let libraries = at.join("rust/lib/rustlib").join(target);
    for directory in [at.join("bin"), libraries] {
        fs::create_dir_all(directory).expect("a directory");
    }
    fs::write(at.join("Cargo.toml"), "version = \"1.2.3\"\n").expect("a manifest");
    fs::write(at.join("rust-toolchain.toml"), "channel = \"1.0\"\n").expect("a toolchain");
    fs::write(at.join("install.sh"), "#!/bin/sh\n").expect("an installer");
    let built = format!("target/dist-build/{target}/release");
    script(
        "uname",
        "case $1 in -s) echo Linux ;; -m) echo x86_64 ;; esac",
    );
    script("rustc", &format!("echo {}/rust", at.display()));
    script(
        "cargo",
        &format!(
            "mkdir -p {built} && printf '#!/bin/sh\\necho hostmux 1.2.3\\n' >{built}/hostmux && \
             chmod 755 {built}/hostmux"
        ),
    );
    script("readelf", readelf);
    if cfg!(target_os = "macos") {
        script("sha256sum", "exec shasum -a 256 \"$@\"");
    }
    let path = std::env::var("PATH").expect("a path");
    let output = Command::new("bash")
        .arg(root.join("scripts/release/build.sh"))
        .arg("vast,upgrade")
        .current_dir(at)
        .env("PATH", format!("{}:{path}", at.join("bin").display()))
        .output()
        .expect("bash");
    let is_there = at.join("target/dist/SHA256SUMS").exists();
    assert_eq!(output.status.success(), is_there);
    let text = [output.stdout, output.stderr].concat();
    (is_there, String::from_utf8(text).expect("text"))
}

#[test]
fn only_a_program_that_was_seen_to_be_static_is_released() {
    let (is_there, text) = build("echo '  LOAD 0x0 0x0'");
    assert!(is_there, "{text}");
    for (readelf, why) in [
        ("exit 127", "readelf cannot read the program"),
        (
            "echo '  LOAD 0x0'; exit 1",
            "readelf cannot read the program",
        ),
        ("exit 0", "readelf shows nothing of the program"),
        (
            "echo '  LOAD 0x0'; echo '  INTERP 0x1'",
            "the program is not static",
        ),
        (
            "echo '  LOAD 0x0'; echo ' (NEEDED) libc.so.6'",
            "the program is not static",
        ),
    ] {
        let (is_there, text) = build(readelf);
        assert!(!is_there && text.contains(why), "{readelf}: {text}");
    }
}
