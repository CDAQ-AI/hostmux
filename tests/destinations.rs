//! The coordinator talks to nobody but the marketplaces its adapters name.
//!
//! The guard reads the code of everything that runs in the service, and fails
//! on a network address or a way to open a network connection that no adapter
//! declares. That holds for CDAQ too.

use std::fs;
use std::path::{Path, PathBuf};

use hostmux::adapter::DESTINATIONS;

/// The parts of the code that run in the service.
const SWEPT: &[&str] = &[
    "adapter",
    "clock",
    "coordinator",
    "local",
    "machine",
    "names",
    "service",
];

/// Ways to reach a network. An adapter's client will be one of these, and is
/// then allowed in that adapter alone.
const CONNECTIONS: &[&str] = &[
    "TcpStream",
    "TcpListener",
    "UdpSocket",
    "ToSocketAddrs",
    "ureq",
    "curl",
    "wget",
];

/// Everything in the text that reaches, or names, a place on a network that is
/// not in `allowed`.
fn found(text: &str, allowed: &[(&str, &str)]) -> Vec<String> {
    let mut found: Vec<String> = CONNECTIONS
        .iter()
        .filter(|name| text.contains(*name))
        .map(|name| (*name).to_owned())
        .collect();
    for (at, _) in text.match_indices("://") {
        let host: String = text[at + 3..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '{' | '}'))
            .collect();
        if !allowed.iter().any(|(_, known)| *known == host) {
            found.push(format!("://{host}"));
        }
    }
    // A host written without its scheme.
    for literal in text.split('"').skip(1).step_by(2) {
        let labels: Vec<&str> = literal.split('.').collect();
        let is_host = labels.len() > 1
            && labels.iter().all(|label| {
                !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            });
        // The files the coordinator keeps look like hosts and are not.
        let is_file = literal.ends_with(".json") || literal.ends_with(".new");
        // Three numbers are a version. Four are an address.
        let is_version =
            labels.len() == 3 && labels.iter().all(|label| label.parse::<u32>().is_ok());
        if is_host && !is_file && !is_version && !allowed.iter().any(|(_, known)| *known == literal)
        {
            found.push(literal.to_owned());
        }
    }
    found
}

fn code_under(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            code_under(&path, files);
        } else if path.extension().is_some_and(|kind| kind == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            files.push(path);
        }
    }
}

#[test]
fn the_service_reaches_only_the_marketplaces_its_adapters_name() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    for part in SWEPT {
        let before = files.len();
        code_under(&source.join(part), &mut files);
        assert!(files.len() > before, "{part} has no code to sweep");
    }
    for file in &files {
        let text = fs::read_to_string(file).expect("readable code");
        let found = found(&text, DESTINATIONS);
        assert!(
            found.is_empty(),
            "{} reaches {found:?}, which no adapter names",
            file.display()
        );
    }
}

#[test]
fn every_part_of_the_code_is_swept_or_known_to_be_outside_the_service() {
    let outside = ["cli", "commands"];
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in fs::read_dir(source).expect("the code") {
        let path = entry.expect("a directory entry").path();
        let name = path.file_name().expect("a name").to_string_lossy();
        if path.is_dir() {
            assert!(
                SWEPT.contains(&&*name) || outside.contains(&&*name),
                "say in this test whether {name} runs in the service"
            );
        }
    }
}

#[test]
fn the_sweep_finds_what_it_is_for() {
    let allowed = &[("market", "api.market.example")];
    for (text, expected) in [
        (r#"get("https://www.cdaq.ai/v1")"#, "://www.cdaq.ai"),
        (r#"connect("telemetry.example")"#, "telemetry.example"),
        (r#"connect("203.0.113.7")"#, "203.0.113.7"),
        ("TcpStream::connect(address)", "TcpStream"),
        (r#"run("curl", args)"#, "curl"),
        (r#"format!("https://{host}/")"#, "://{host}"),
    ] {
        assert_eq!(found(text, allowed), [expected], "{text}");
    }
    let named = r#"get("https://api.market.example/v1")"#;
    assert!(found(named, allowed).is_empty());
    assert_eq!(found(named, &[]), ["://api.market.example"]);
}
