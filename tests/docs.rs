//! Guards that keep the documents true.
//!
//! Each guard sweeps the tree instead of naming files, and proves that it
//! found something to check.

use std::fs;
use std::path::{Path, PathBuf};

use hostmux::commands::{COMMANDS, Status};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every Markdown file of the repository: hidden directories other than
/// `.github`, build output, vendored code and symbolic links are left out.
fn markdown_files() -> Vec<PathBuf> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        for entry in entries {
            let entry = entry.expect("a directory entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type().expect("a file type");
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                let hidden = name.starts_with('.') && name != ".github";
                if !hidden && name != "target" && name != "vendor" {
                    walk(&entry.path(), found);
                }
            } else if name.ends_with(".md") {
                found.push(entry.path());
            }
        }
    }
    let mut found = Vec::new();
    walk(&root(), &mut found);
    found.sort();
    found
}

/// The lines of a document that are not inside a fenced code block.
fn prose(text: &str) -> Vec<&str> {
    let mut fenced = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced {
            lines.push(line);
        }
    }
    lines
}

/// The targets of the links and images on one line.
fn targets(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for (opening, closing) in [
        ("](", ')'),
        ("src=\"", '"'),
        ("srcset=\"", '"'),
        ("href=\"", '"'),
    ] {
        let mut rest = line;
        while let Some(start) = rest.find(opening) {
            rest = &rest[start + opening.len()..];
            let Some(end) = rest.find(closing) else { break };
            found.push(&rest[..end]);
            rest = &rest[end..];
        }
    }
    found
}

#[test]
fn every_link_to_a_file_in_the_repository_resolves() {
    let mut checked = 0;
    for file in markdown_files() {
        let text = fs::read_to_string(&file).expect("a readable document");
        for line in prose(&text) {
            for target in targets(line) {
                let external = ["http://", "https://", "mailto:", "#"]
                    .iter()
                    .any(|prefix| target.starts_with(prefix));
                if external || target.is_empty() {
                    continue;
                }
                let path = target
                    .split(['#', ' '])
                    .next()
                    .expect("a split has a first part");
                let resolved = match path.strip_prefix('/') {
                    Some(from_root) => root().join(from_root),
                    None => file.parent().expect("a file has a directory").join(path),
                };
                assert!(
                    resolved.exists(),
                    "{} links to {target}, which does not exist",
                    file.display()
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 10, "only {checked} links were found to check");
}

#[test]
fn the_readme_lists_the_commands_as_the_tool_does() {
    let readme = fs::read_to_string(root().join("README.md")).expect("README.md");
    let table = readme
        .split_once("<!-- commands:start -->")
        .and_then(|(_, rest)| rest.split_once("<!-- commands:end -->"))
        .map(|(table, _)| table)
        .expect("README.md has the commands table between its two markers");

    let rows: Vec<Vec<&str>> = table
        .lines()
        .filter(|line| line.starts_with("| `"))
        .map(|line| line.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    assert_eq!(rows.len(), COMMANDS.len(), "one row for each command");

    for (row, command) in rows.iter().zip(COMMANDS) {
        let expected = [
            format!("`{}`", command.name),
            command.summary.to_owned(),
            if command.changes {
                "After you confirm"
            } else {
                "No"
            }
            .to_owned(),
            match command.status {
                Status::Available => "Yes",
                Status::Planned => "Not yet",
            }
            .to_owned(),
        ];
        assert_eq!(row.as_slice(), expected, "the row for `{}`", command.name);
    }
}

#[test]
fn the_guide_for_agents_names_every_exit_status() {
    let guide = fs::read_to_string(root().join("docs/agent-setup.md")).expect("the guide");
    for exit in [
        hostmux::Exit::Ok,
        hostmux::Exit::Failed,
        hostmux::Exit::Usage,
        hostmux::Exit::NotBuilt,
    ] {
        let cell = format!("| `{}` |", exit.code());
        assert!(guide.contains(&cell), "the guide has no row for {exit:?}");
    }
    assert!(guide.contains("hostmux commands --json"));
}

#[test]
fn the_documents_say_what_the_manifest_says() {
    let manifest = fs::read_to_string(root().join("Cargo.toml")).expect("Cargo.toml");
    let msrv = manifest
        .lines()
        .find_map(|line| line.strip_prefix("rust-version = "))
        .map(|value| value.trim_matches('"'))
        .expect("Cargo.toml declares rust-version");
    let contributing = fs::read_to_string(root().join("CONTRIBUTING.md")).expect("CONTRIBUTING.md");
    assert!(
        contributing.contains(&format!("Rust {msrv}")),
        "CONTRIBUTING.md does not name Rust {msrv} as the oldest supported version"
    );
}
