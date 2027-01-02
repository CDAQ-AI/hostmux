//! The coordinator talks to nobody but the marketplaces its adapters name.
//!
//! The guard reads all of the code, and fails on a network address or a way to
//! open a network connection that no adapter declares, or that is anywhere but
//! in that adapter's client. That holds for CDAQ too.

use std::collections::BTreeSet;
use std::fs;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};

use hostmux::adapter::DESTINATIONS;

/// Links that the tool prints for a person, and opens nowhere.
const PRINTED: &[(&str, &str)] = &[
    ("src/commands/mod.rs", "://github.com"),
    ("src/lib.rs", "://github.com"),
    ("src/lib.rs", "://www.cdaq.ai"),
    ("src/adapter/clore/earnings.rs", "://docs.clore.ai"),
    ("src/recipe/clore.rs", "://clore.ai"),
    ("src/recipe/clore.rs", "://docs.clore.ai"),
    ("src/recipe/clore/install.rs", "://docs.clore.ai"),
    // A program that Clore.ai's installer needs. hostmux looks whether it is there.
    ("src/recipe/clore/install.rs", "curl"),
    ("src/adapter/lium/mod.rs", "://provider.lium.io"),
    ("src/adapter/lium/pass.rs", "://provider.lium.io"),
    ("src/recipe/lium.rs", "://docs.lium.io"),
    ("src/recipe/lium.rs", "://provider.lium.io"),
    ("src/recipe/vast.rs", "://cloud.vast.ai"),
    ("src/recipe/vast.rs", "://docs.vast.ai"),
    ("src/recipe/vast/install.rs", "://cloud.vast.ai"),
    ("src/recipe/vast/install.rs", "://docs.vast.ai"),
    // The command of Vast's console, which is compared with and not run, and what it names.
    ("src/recipe/vast/install.rs", "://console.vast.ai"),
    ("src/recipe/vast/install.rs", "://s3.amazonaws.com"),
    ("src/recipe/vast/install.rs", "wget"),
    // Programs that Vast's installer needs. hostmux looks whether they are there.
    ("src/recipe/vast/install.rs", "curl"),
    // The source of Docker's packages, which Vast's installer adds in another form.
    ("src/recipe/vast/install.rs", "://download.docker.com"),
    // What a host reads about an installation.
    ("src/recipe/base.rs", "://docs.docker.com"),
    ("src/recipe/base.rs", "://docs.nvidia.com"),
    // What a simulated machine has.
    ("src/engine/simulated.rs", "://archive.ubuntu.com"),
    ("src/engine/simulated.rs", "wget"),
    ("src/engine/simulated.rs", "curl"),
];

/// The package sources that apt is given, after the host's yes. hostmux itself never asks them.
const SOURCES: &[(&str, &str)] = &[
    ("src/engine/packages.rs", "://developer.download.nvidia.com"),
    ("src/engine/packages.rs", "://download.docker.com"),
    ("src/engine/packages.rs", "://nvidia.github.io"),
];

/// Names that are written like a host and are none.
const NAMES: &[(&str, &str)] = &[
    // Versions of Ubuntu.
    ("src/recipe/machine.rs", "22.04"),
    ("src/recipe/machine.rs", "24.04"),
    // The signature of a release's list.
    ("src/release/mod.rs", "SHA256SUMS.sig"),
    // Prices in an example, and a default of Vast's.
    ("src/commands/mod.rs", "0.42"),
    ("src/commands/mod.rs", "0.10"),
    ("src/recipe/vast.rs", "0.4"),
    // The least that Clore.ai takes for a day.
    ("src/recipe/clore.rs", "0.1"),
    // Names of packages, versions and files.
    ("src/recipe/base.rs", "docker.io"),
    ("src/recipe/base.rs", "containerd.io"),
    ("src/engine/packages.rs", "containerd.io"),
    ("src/engine/packages.rs", "22.04"),
    ("src/engine/simulated.rs", "9.1"),
    ("src/engine/simulated.rs", "6.8"),
    // The end of the name of an option of dpkg's.
    ("src/engine/simulated.rs", "::"),
    // An address that is taken apart, so that nobody's password in it is shown.
    ("src/engine/work.rs", "://"),
    ("src/engine/work.rs", "://{host}{path}"),
    // Runtimes of Docker's own.
    ("src/recipe/machine.rs", "io.containerd"),
    ("src/engine/simulated.rs", "io.containerd.runc.v2"),
];

/// A marketplace's name for people, which reads like its site. An address in this code is never
/// written so, and one with a scheme, a port or a path is found all the same.
const TITLE: &str = "Clore.ai";

/// Ways to reach a network.
const CONNECTIONS: &[&str] = &[
    "TcpStream",
    "TcpListener",
    "UdpSocket",
    "ToSocketAddrs",
    "Ipv4Addr",
    "Ipv6Addr",
    "SocketAddrV",
    "ureq",
    "curl",
    "wget",
];

/// The page's server, which listens on the loopback address and nowhere else, and the end of
/// its wait, for which it calls itself.
const LISTENS: &[(&str, &str)] = &[
    ("src/http.rs", "TcpStream"),
    ("src/ui/mod.rs", "TcpStream"),
    ("src/ui/mod.rs", "TcpListener"),
    ("src/ui/mod.rs", "Ipv4Addr"),
    // Its own link, and the site that its own requests come from.
    ("src/ui/mod.rs", "://{address}"),
    ("src/ui/gate.rs", "://{host}"),
    // How a link in a text for the host is found.
    ("src/ui/pages.rs", "://"),
    ("src/ui/gate.rs", "127.0.0.1"),
    // Its own end of the `ssh` line. The other end is loopback too, on the host's computer.
    ("src/ui/mod.rs", "127.0.0.1"),
];

/// The client that one adapter is allowed, in that file alone, and the only
/// places that name its marketplace's address: the client and the list of all.
const CLIENTS: &[(&str, &str)] = &[
    // The settings that every connection has. It names no address.
    ("src/web.rs", "ureq"),
    ("src/adapter/vast/client.rs", "ureq"),
    ("src/adapter/vast/client.rs", "://console.vast.ai"),
    ("src/adapter/mod.rs", "console.vast.ai"),
    ("src/adapter/clore/client.rs", "ureq"),
    ("src/adapter/clore/client.rs", "://api.clore.ai"),
    ("src/adapter/mod.rs", "api.clore.ai"),
    ("src/adapter/lium/client.rs", "ureq"),
    ("src/adapter/lium/client.rs", "://provider-api.lium.io"),
    ("src/adapter/mod.rs", "provider-api.lium.io"),
    // Lium's limits of prices, which it publishes on its page. No key goes there.
    ("src/adapter/lium/client.rs", "://lium.io"),
    ("src/adapter/mod.rs", "lium.io"),
    // Clore.ai's own installer, where its documents have it.
    ("src/adapter/clore/installer.rs", "ureq"),
    ("src/adapter/clore/installer.rs", "://gitlab.com"),
    // Vast's own installer. The address in Vast's console sends whoever asks on to Vast's store.
    ("src/adapter/vast/installer.rs", "ureq"),
    ("src/adapter/vast/installer.rs", "://s3.amazonaws.com"),
    // The project's own releases, for `hostmux upgrade` and for `status` if the host allowed
    // it. The first is asked, and sends whoever asks on to one of the others.
    ("src/release/client.rs", "ureq"),
    ("src/release/mod.rs", "://github.com"),
    ("src/release/mod.rs", "release-assets.githubusercontent.com"),
    ("src/release/mod.rs", "objects.githubusercontent.com"),
];

/// The text of every string in some code. A quotation mark in a comment, in a
/// string or as a character begins none.
fn literals(code: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = code;
    while let Some(first) = rest.chars().next() {
        // As a raw string begins, if it is one.
        let raw = rest.strip_prefix('r').unwrap_or_default();
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        if rest.starts_with("//") {
            rest = rest.split_once('\n').map_or("", |(_, after)| after);
        } else if rest.starts_with("/*") {
            rest = rest.split_once("*/").map_or("", |(_, after)| after);
        } else if raw[hashes..].starts_with('"') {
            let end = format!("\"{}", "#".repeat(hashes));
            let (text, after) = raw[hashes + 1..].split_once(&end).unwrap_or_default();
            found.push(text.to_owned());
            rest = after;
        } else if first == '"' {
            let mut is_escaped = false;
            let is_end = |c: char| {
                let ends = c == '"' && !is_escaped;
                is_escaped = c == '\\' && !is_escaped;
                ends
            };
            let end = rest[1..].find(is_end).unwrap_or(rest.len() - 1);
            found.push(rest[1..=end].to_owned());
            rest = rest.get(end + 2..).unwrap_or_default();
        } else {
            let is_quote = ["'\"'", "'\\\"'"].iter().find(|it| rest.starts_with(**it));
            rest = &rest[is_quote.map_or(first.len_utf8(), |it| it.len())..];
        }
    }
    found
}

/// Everything in the text that reaches, or names, a place on a network.
fn found(text: &str) -> Vec<String> {
    let mut found: Vec<String> = CONNECTIONS
        .iter()
        .filter(|name| text.contains(*name))
        .map(|name| (*name).to_owned())
        .collect();
    for (at, _) in text.match_indices("://") {
        // What is before an `@` is a name for the host, and not the host.
        let rest = &text[at + 3..];
        let is_end = |c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\\');
        let authority = rest.split(is_end).next().unwrap_or_default();
        let host = authority.rsplit('@').next().unwrap_or_default();
        let host: String = host
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '{' | '}'))
            .collect();
        found.push(format!("://{host}"));
    }
    // A host written without its scheme, alone or with a port or a path.
    for literal in literals(text) {
        for word in literal.split_whitespace() {
            if word.contains("://") {
                continue;
            }
            let word = word.strip_prefix("//").unwrap_or(word);
            let authority = word.split(['/', '?', '#']).next().unwrap_or_default();
            let authority = authority.rsplit('@').next().unwrap_or_default();
            let inner = authority.trim_start_matches('[');
            let inner = inner.split([']', '%']).next().unwrap_or_default();
            if inner.parse::<Ipv6Addr>().is_ok() {
                found.push(inner.to_owned());
                continue;
            }
            let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
            let host = host.trim_end_matches('.');
            let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '{' | '}');
            let has_port = !port.is_empty() && port.chars().all(|c| c.is_ascii_digit());
            if has_port && !host.is_empty() && host.chars().all(is_name) {
                found.push(authority.to_owned());
                continue;
            }
            let labels: Vec<&str> = host.split('.').collect();
            let is_host = labels.len() > 1
                && labels.iter().all(|label| {
                    !label.is_empty()
                        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                });
            // The files the coordinator keeps look like hosts and are not.
            let is_file = [".json", ".jsonl", ".new"]
                .iter()
                .any(|end| host.ends_with(end));
            // Three numbers are a version. Four are an address.
            let is_version =
                labels.len() == 3 && labels.iter().all(|label| label.parse::<u32>().is_ok());
            if is_host && !is_file && !is_version && host != TITLE {
                found.push(host.to_owned());
            }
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
fn the_code_reaches_only_the_marketplaces_its_adapters_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    code_under(&root.join("src"), &mut files);
    for part in ["src/main.rs", "src/file.rs", "src/service/mod.rs"] {
        assert!(files.contains(&root.join(part)), "{part} is not swept");
    }
    let mut known: BTreeSet<_> = CLIENTS
        .iter()
        .chain(PRINTED)
        .chain(NAMES)
        .chain(LISTENS)
        .chain(SOURCES)
        .copied()
        .collect();
    for file in &files {
        let text = fs::read_to_string(file).expect("readable code");
        let mut found = found(&text);
        found.retain(|reaches| {
            let mut allowed = CLIENTS
                .iter()
                .chain(PRINTED)
                .chain(NAMES)
                .chain(LISTENS)
                .chain(SOURCES);
            let allowed = allowed.find(|(path, what)| file.ends_with(path) && reaches == what);
            if let Some(allowed) = allowed {
                known.remove(allowed);
            }
            allowed.is_none()
        });
        assert!(
            found.is_empty(),
            "{} reaches {found:?}, which is not allowed there",
            file.display()
        );
    }
    assert!(known.is_empty(), "{known:?} is allowed and not there");
    for (_, host) in DESTINATIONS {
        let mut clients = CLIENTS.iter().map(|(_, what)| *what);
        assert!(clients.any(|what| what == format!("://{host}")), "{host}");
    }
}

/// The page's server is on the loopback address alone, whatever it is asked for, and it calls
/// nobody but itself.
#[test]
fn the_page_is_served_on_loopback_alone() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(root.join("src/ui/mod.rs")).expect("readable code");
    let binds: Vec<&str> = text.split("::bind(").skip(1).collect();
    assert_eq!(binds.len(), 1);
    assert!(binds[0].starts_with("(Ipv4Addr::LOCALHOST, port))"));
    assert_eq!(text.matches("Ipv4Addr::").count(), 1);
    let calls: Vec<&str> = text.split("::connect").skip(1).collect();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with("(address)"));
    assert!(text.contains("let address = listener.local_addr()?;"));
}

/// A marketplace's recipe reaches that marketplace alone: it names no other one, no
/// address but its own, and no adapter but its own.
#[test]
fn a_recipe_reaches_only_its_own_marketplace() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let recipes = root.join("src/recipe");
    let names = ["vast", "cdaq", "clore", "lium"];
    let mut count = 0;
    for name in names {
        let Ok(text) = fs::read_to_string(recipes.join(format!("{name}.rs"))) else {
            continue;
        };
        count += 1;
        let own = format!("{name}.{}", if name == "lium" { "io" } else { "ai" });
        for reaches in found(&text) {
            let is_link = reaches.starts_with("://");
            assert!(!is_link || reaches.ends_with(&own), "{name}: {reaches}");
            assert!(
                !CONNECTIONS.contains(&reaches.as_str()),
                "{name}: {reaches}"
            );
        }
        let mut lower = text.to_lowercase();
        let mut parts = Vec::new();
        if recipes.join(name).is_dir() {
            code_under(&recipes.join(name), &mut parts);
        }
        for part in parts {
            lower.push_str(
                &fs::read_to_string(part)
                    .expect("readable code")
                    .to_lowercase(),
            );
        }
        assert!(
            !lower.contains("ureq") && !lower.contains("tcpstream"),
            "{name}"
        );
        for other in names.iter().filter(|other| **other != name) {
            assert!(!lower.contains(other), "{name} names {other}");
        }
        for part in text.split("adapter::").skip(1) {
            assert!(
                part.starts_with(name) || part.starts_with("AdapterError"),
                "{name}: {part:.40}"
            );
        }
    }
    let known = fs::read_dir(&recipes).expect("the recipes");
    let known = known.map(|it| it.expect("a file").file_name().into_string().expect("text"));
    let shared = [
        "asking.rs",
        "base.rs",
        "goes_by.rs",
        "list.rs",
        "machine.rs",
        "mod.rs",
        "start.rs",
        "tests.rs",
        "watched.rs",
    ];
    let own = known.filter(|name| name.ends_with(".rs") && !shared.contains(&name.as_str()));
    assert_eq!(own.count(), count, "a recipe that is not looked at here");
}

/// The coordinator and its adapters know no recipe: what setup may ask of a marketplace is
/// out of their reach.
#[test]
fn only_setup_knows_the_recipes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    for part in ["coordinator", "adapter", "local", "service", "machine"] {
        code_under(&root.join(part), &mut files);
    }
    assert!(files.len() > 10);
    for file in files {
        let text = fs::read_to_string(&file).expect("readable code");
        assert!(!text.contains("crate::recipe"), "{}", file.display());
    }
}

/// Only the two commands that may ask for a release know how to: the coordinator, the adapters
/// and the recipes never do.
#[test]
fn only_upgrade_and_status_ask_for_a_release() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    code_under(&root, &mut files);
    for file in files {
        let text = fs::read_to_string(&file).expect("readable code");
        let name = file.strip_prefix(&root).expect("a file of ours");
        // What fetches: `Place::list` and `Place::program`.
        let fetches = text.contains("place.list(") || text.contains("place.program(");
        let may = name == Path::new("setup/upgrade.rs");
        assert_eq!(fetches, may, "{}", name.display());
        let knows = text.contains("release::Place") || text.contains("release::{Place");
        let may = may || name == Path::new("recipe/mod.rs");
        assert_eq!(knows, may, "{}", name.display());
    }
    // `status` asks through one function, which looks first whether the host allowed it.
    let status = fs::read_to_string(root.join("setup/status.rs")).expect("readable code");
    assert_eq!(status.matches("newer(&*look, kit)").count(), 1);
}

#[test]
fn the_sweep_finds_what_it_is_for() {
    for (text, expected) in [
        (r#"get("https://www.cdaq.ai/v1")"#, "://www.cdaq.ai"),
        (r#"connect("telemetry.example")"#, "telemetry.example"),
        (r#"connect("203.0.113.7")"#, "203.0.113.7"),
        ("TcpStream::connect(address)", "TcpStream"),
        (r#"run("curl", args)"#, "curl"),
        (r#"format!("https://{host}/")"#, "://{host}"),
        (r#"get("telemetry.example/v1?a=b")"#, "telemetry.example"),
        (r#"connect("telemetry.example:443")"#, "telemetry.example"),
        (r#"let host = "to telemetry.example";"#, "telemetry.example"),
        (
            r#"split('"'); connect("telemetry.example")"#,
            "telemetry.example",
        ),
        (
            r#"say("a \" b"); connect("telemetry.example")"#,
            "telemetry.example",
        ),
        (
            "// An inch is 1\".\nconnect(\"telemetry.example\")",
            "telemetry.example",
        ),
        (
            "say(r#\"a \" b\"#); connect(r\"telemetry.example\")",
            "telemetry.example",
        ),
    ] {
        assert_eq!(found(text), [expected], "{text}");
    }
    for (text, expected) in [
        (r#"connect("telemetry.example.")"#, "telemetry.example"),
        (r#"connect("telemetry.example.:443")"#, "telemetry.example"),
        (r#"connect("user@telemetry.example")"#, "telemetry.example"),
        (r#"get("//telemetry.example/x")"#, "telemetry.example"),
        (r#"connect("[2001:db8::1]:443")"#, "2001:db8::1"),
        (r#"connect("2001:db8::1")"#, "2001:db8::1"),
        (r#"connect("localhost:80")"#, "localhost:80"),
        ("Ipv4Addr::new(203, 0, 113, 7)", "Ipv4Addr"),
        (
            r#"get("https://console.vast.ai@telemetry.example/")"#,
            "://telemetry.example",
        ),
        (
            r#"get("https://console.vast.ai:443@telemetry.example/")"#,
            "://telemetry.example",
        ),
    ] {
        assert_eq!(found(text), [expected], "{text}");
    }
    for text in [
        r#"split('"'); "." ; first.second; '"'"#,
        r#"open("/etc/hostmux/vast.key", "1.0.0", "holds.json")"#,
        "// see \"telemetry.example\"",
    ] {
        assert_eq!(found(text), [""; 0], "{text}");
    }
}
