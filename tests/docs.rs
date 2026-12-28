//! Guards that keep the documents true.
//!
//! Each guard sweeps the tree instead of naming files, and proves that it
//! found something to check.

use std::fs;
use std::path::{Path, PathBuf};

use hostmux::commands::{COMMANDS, SERVICE, Status};
use hostmux::local::OPERATIONS;
use hostmux::service;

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

fn read(path: &str) -> String {
    fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn the_page_on_the_local_interface_lists_its_operations() {
    let page = read("docs/local-interface.md");
    let rows = page.lines().filter(|line| line.contains("` | `")).count();
    assert_eq!(rows, OPERATIONS.len(), "one row for each operation");
    for (method, path, name) in OPERATIONS {
        let row = format!("| `{name}` | `{method} {path}` |");
        assert!(page.contains(&row), "the page has no row {row}");
    }
    assert!(page.contains(service::SOCKET));
    let document = read("api/local/openapi.yaml");
    assert!(document.contains(service::SOCKET));
    // Every code the page gives advice on is one the server can answer with.
    let cells = page
        .lines()
        .skip_while(|line| !line.starts_with("| Code |"))
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .filter_map(|line| line.split('|').nth(1));
    let codes: Vec<&str> = cells
        .flat_map(|cell| cell.split('`').skip(1).step_by(2))
        .collect();
    assert!(codes.len() >= 5);
    for code in codes {
        let listed = format!("                - {code}\n");
        assert!(document.contains(&listed), "{code} is not in the document");
    }
}

#[test]
fn the_interfaces_document_has_a_licence_of_its_own() {
    assert!(read("api/local/openapi.yaml").contains("name: Apache-2.0"));
    let licence = read("api/local/LICENSE");
    assert!(licence.contains("Apache License"));
    assert!(licence.contains("Version 2.0, January 2004"));
}

#[test]
fn the_service_is_explained_wherever_the_commands_are() {
    let run = format!("`hostmux {SERVICE}`");
    for page in [
        "README.md",
        "docs/agent-setup.md",
        "docs/how-it-works.md",
        "docs/local-interface.md",
    ] {
        assert!(read(page).contains(&run), "{page} does not mention {run}");
    }
    let page = read("docs/how-it-works.md");
    for path in [service::SETTINGS, service::STATE_DIRECTORY] {
        assert!(page.contains(path), "how-it-works.md does not name {path}");
    }
}

#[test]
fn the_readme_says_that_the_coordinator_is_built() {
    let readme = read("README.md");
    let row = readme
        .lines()
        .find(|line| line.starts_with("| Coordinator |"))
        .expect("a row for the coordinator");
    assert!(row.ends_with("| Done |"), "{row}");
}

#[test]
fn every_make_target_that_a_document_names_exists() {
    let makefile = read("Makefile");
    let mut found = 0;
    for page in [
        "AGENTS.md",
        "CONTRIBUTING.md",
        ".cargo/config.toml",
        "deny.toml",
    ] {
        for part in read(page).split("`make ").skip(1) {
            let target: String = part
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            let rule = format!("\n{target}:");
            assert!(makefile.contains(&rule), "{page} names `make {target}`");
            found += 1;
        }
    }
    assert!(found >= 8, "{found}");
}

#[cfg(feature = "vast")]
#[test]
fn the_page_on_vast_says_what_the_adapter_does() {
    use hostmux::adapter::vast::{CALLS, PERMISSIONS};
    let page = read("docs/marketplaces/vast.md");
    let table = page
        .split_once("<!-- calls:start -->")
        .and_then(|(_, rest)| rest.split_once("<!-- calls:end -->"))
        .map(|(table, _)| table)
        .expect("the page has the table of calls between its two markers");
    let rows: Vec<&str> = table
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect();
    let calls = CALLS.iter();
    let expected: Vec<String> = calls
        .map(|(method, path, purpose)| format!("| `{method} {path}` | {purpose} |"))
        .collect();
    assert_eq!(rows, expected);

    let permissions: Vec<String> = PERMISSIONS
        .iter()
        .map(|name| format!("\"{name}\": {{}}"))
        .collect();
    let key = format!(r#"{{ "api": {{ {} }} }}"#, permissions.join(", "));
    assert!(page.contains(&key), "the page does not show the key {key}");
}

/// No command sets a watched marketplace up, and the README may not promise it.
#[test]
fn the_readme_says_that_vast_cannot_be_set_up_yet() {
    let is_planned = COMMANDS
        .iter()
        .any(|command| command.name == "setup" && command.status == Status::Planned);
    let promises_nothing = read("README.md").contains("nothing sets Vast up");
    assert_eq!(is_planned, promises_nothing);
}
