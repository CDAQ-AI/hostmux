//! No test can change the machine that it runs on, whoever runs it.
//!
//! Setup reaches a real machine through two functions of the library. The one
//! that changes it is not in a build with debug assertions, which is the build
//! that `cargo test` makes, and only the program itself names either.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn code(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            code(&path, files);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            files.push(path);
        }
    }
}

/// Every file of code in the repository, by its path from the root.
fn all_code() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests", "tools"] {
        code(&root.join(dir), &mut files);
    }
    let read = |path: PathBuf| {
        let name = path.strip_prefix(root).expect("under the root");
        let text = fs::read_to_string(&path).expect("readable code");
        (name.to_string_lossy().into_owned(), text)
    };
    files.into_iter().map(read).collect()
}

#[test]
fn only_the_program_itself_reaches_the_real_machine() {
    // Put together, so that this file does not hold what it looks for.
    let way = format!("this_{}", "machine");
    let to_change = format!("{way}_to_change");
    let code = all_code();
    assert!(code.len() > 40, "{}", code.len());
    let naming = |what: &str| -> Vec<&str> {
        let files = code.iter().filter(|(_, text)| text.contains(what));
        let mut names: Vec<&str> = files.map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        names
    };
    let both = ["src/engine/rooted.rs", "src/main.rs"];
    assert_eq!(naming(&format!("{way}()")), both);
    assert_eq!(naming(&to_change), both);
    // Nor under another name.
    let module = format!("rooted{}", "::");
    assert_eq!(naming(&module), ["src/engine/tests.rs", "src/main.rs"]);

    // Each time it is behind the condition that a test build fails.
    for file in both {
        let (_, text) = code.iter().find(|(name, _)| name == file).expect("it");
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            if !line.contains(&to_change) {
                continue;
            }
            let before = lines[at.saturating_sub(4)..at].join("\n");
            assert!(before.contains("#[cfg(not(debug_assertions))]"), "{line}");
        }
    }
}

#[test]
fn a_machine_under_a_directory_gets_no_command_of_the_real_one() {
    let (under, real) = (format!("Rooted::{}", "under"), format!("System{}", "Exec"));
    let code = all_code();
    let users: Vec<&(String, String)> = code
        .iter()
        .filter(|(_, text)| text.contains(&under))
        .collect();
    let names: Vec<&str> = users.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["src/engine/tests.rs"]);
    // No test at all names what runs the real one's commands, but the one that
    // tests it, which runs a shell.
    let is_test = |name: &str| name.starts_with("tests/") || name.ends_with("tests.rs");
    let naming = code.iter().filter(|(_, text)| text.contains(&real));
    let naming: Vec<&str> = naming.map(|(name, _)| name.as_str()).collect();
    let tests: Vec<&&str> = naming.iter().filter(|name| is_test(name)).collect();
    assert_eq!(tests, [&"src/machine/tests.rs"]);
    assert!(naming.len() > 3, "{naming:?}");
}

/// What runs an installer or a package manager is reached through the one place that changes a
/// machine, and tests give it a shell of their own.
#[test]
fn what_runs_an_installer_is_reached_from_one_place() {
    let code = all_code();
    for (way, users) in [
        (
            format!("long::{}(", "run"),
            ["src/machine/exec.rs"].as_slice(),
        ),
        (
            format!("run_{}(", "with_grace"),
            &["src/machine/long.rs", "src/machine/tests.rs"],
        ),
    ] {
        let mut names: Vec<&str> = code
            .iter()
            .filter(|(_, text)| text.contains(&way))
            .map(|(name, _)| name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, users, "{way}");
    }
}

/// A test's files go with it, also if it fails: each is in a directory that removes itself.
#[test]
fn tests_write_only_into_directories_that_remove_themselves() {
    // Put together, so that this file does not hold what it looks for.
    let own = format!("temp_{}()", "dir");
    let code = all_code();
    let naming = code.iter().filter(|(_, text)| text.contains(&own));
    let mut names: Vec<&str> = naming.map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    // The first two only look where it is.
    let known = [
        "src/engine/rooted.rs",
        "src/engine/tests.rs",
        "tests/support/temp.rs",
    ];
    assert_eq!(names, known);
}

/// The manifest may not switch the assertions off for the builds that tests use.
#[test]
fn a_test_build_has_debug_assertions() {
    let manifest = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"));
    assert!(!manifest.expect("Cargo.toml").contains("debug-assertions"));
}

/// The built program, asked to change this machine. Only the build that cannot
/// is ever asked.
#[cfg(debug_assertions)]
#[test]
fn the_program_that_tests_build_refuses_to_change_a_machine() {
    let hostmux = |args: &[&str]| {
        let run = Command::new(env!("CARGO_BIN_EXE_hostmux"))
            .args(args)
            .output()
            .expect("the hostmux binary runs");
        let error = String::from_utf8(run.stderr).expect("text");
        (run.status.code(), run.stdout, error)
    };
    for args in [
        &["uninstall", "--yes"][..],
        &["uninstall"],
        &["setup", "--answers", "/nonexistent", "--yes"],
    ] {
        let (code, out, error) = hostmux(args);
        assert_eq!(code, Some(3), "{args:?}: {error}");
        assert!(out.is_empty());
        assert!(error.contains("this is a development build"), "{error}");
    }
}

#[cfg(not(debug_assertions))]
#[test]
fn a_release_build_is_not_asked() {
    let _: Option<Command> = None;
}

/// To start a thread can fail, and `thread::spawn` ends the process then. That could be in the
/// middle of a run, or while GPUs are held.
#[test]
fn a_thread_that_cannot_start_ends_nothing() {
    let code = all_code();
    let ours = code
        .iter()
        .filter(|(name, _)| name.starts_with("src/") && !name.ends_with("tests.rs"));
    for (name, text) in ours {
        for ending in ["thread::spawn(", "scope.spawn("] {
            assert!(!text.contains(ending), "{name} has {ending}");
        }
    }
}

/// The end of the call whose bracket opens here, as far as brackets in texts let it be seen.
fn end_of_call(text: &str, open: usize) -> usize {
    let mut depth = 0;
    for (at, sign) in text[open..].char_indices() {
        match sign {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return open + at + 1;
        }
    }
    text.len()
}

/// The lines on which a thread is started and its handle is dropped, which detaches it.
fn detaches(text: &str) -> Vec<usize> {
    // A comment is taken out, and its line stays.
    let lines = text.lines().map(|line| match line.trim_start() {
        it if it.starts_with("//") => "",
        _ => line,
    });
    let text = &lines.collect::<Vec<_>>().join("\n");
    let calls = ["spawn(", "spawn_scoped("];
    let calls = calls.iter().flat_map(|call| {
        let found = text.match_indices(call);
        found.map(|(at, _)| (at, at + call.len() - 1))
    });
    let is_dropped = |&(at, open): &(usize, usize)| {
        let before = text[..at].chars().next_back();
        let mut rest = &text[end_of_call(text, open)..];
        // A process is started without anything in the brackets, and `respawn` is another word.
        if text[open..].starts_with("()") || !matches!(before, Some('.' | ':')) {
            return false;
        }
        // What gives the handle, or the reason why there is none.
        loop {
            rest = rest.trim_start();
            let calls = [".expect(", ".unwrap(", ".map_err("];
            let call = calls.iter().find(|call| rest.starts_with(**call));
            rest = match (call, rest.strip_prefix('?')) {
                (Some(call), _) => &rest[end_of_call(rest, call.len() - 1)..],
                (None, Some(rest)) => rest,
                (None, None) => break,
            };
        }
        let start = text[..at].rfind([';', '{', '}']).map_or(0, |at| at + 1);
        let statement = text[start..at].trim_start();
        let is_kept = statement.contains('=') && !statement.starts_with("let _");
        let asks_only = [".is_ok()", ".is_err()"];
        statement.contains("drop(")
            || ((rest.starts_with(';') || rest.starts_with(".ok();")) && !is_kept)
            || (statement.starts_with("let _") && !rest.starts_with(".join()"))
            || asks_only.iter().any(|asks| rest.starts_with(asks))
    };
    calls
        .filter(is_dropped)
        .map(|(at, _)| text[..at].matches('\n').count() + 1)
        .collect()
}

/// A thread whose handle is dropped is detached, and `src/threads.rs` says what is wrong with
/// that. A handle that has a name and is dropped later is not seen here. `make check` sees it on
/// Linux, where scripts/ci/no-detach.sh notes each thread that a program detaches.
#[test]
fn no_thread_is_detached() {
    let word = "sp\u{61}wn";
    for (text, is_wrong) in [
        ("thread::SPAWN(move || f(1));", true),
        (
            "let a = 1;\n thread::Builder::new().name(n()).SPAWN(|| ())?;",
            true,
        ),
        ("b.SPAWN(|| { f(); })\n .map_err(E::T)?;", true),
        ("let _ = b.SPAWN_scoped(scope, work);", true),
        ("let _kept = thread::SPAWN(work);", true),
        ("drop(thread::SPAWN(work));", true),
        ("if b.SPAWN(work).is_err() { f() }", true),
        ("b.SPAWN(work).ok();", true),
        ("for _ in 0..4 { scope.SPAWN(|| f()); }", true),
        ("let a = thread::SPAWN(work);", false),
        ("let a = Builder::new().SPAWN(work)?;", false),
        ("thread::SPAWN(work).join();", false),
        ("all.map(|it| scope.SPAWN(move || f(it))).collect()", false),
        ("let start = |a| { scope.SPAWN(work) };", false),
        ("self.command().SPAWN();", false),
        ("// thread::SPAWN(work);", false),
    ] {
        let found = detaches(&text.replace("SPAWN", word));
        assert_eq!(!found.is_empty(), is_wrong, "{text}");
    }
    let code = all_code();
    let found = code.iter().flat_map(|(name, text)| {
        let lines = detaches(text).into_iter();
        lines.map(move |line| format!("{name}:{line}"))
    });
    let found: Vec<_> = found.collect();
    assert!(found.is_empty(), "detached: {found:?}");
}
