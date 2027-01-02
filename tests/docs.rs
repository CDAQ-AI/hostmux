//! Guards that keep the documents true.
//!
//! Each guard sweeps the tree instead of naming files, and proves that it
//! found something to check.

#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use hostmux::commands::{COMMANDS, SERVICE, Status, find};
use hostmux::engine::change::Keys;
use hostmux::engine::packages::{Packages, What};
use hostmux::engine::record;
use hostmux::engine::simulated::SimulatedHost;
use hostmux::local::OPERATIONS;
use hostmux::recipe::list::{Entry, State};
use hostmux::recipe::machine::Machine;
use hostmux::recipe::{At, Choices, Kit, Recipe};
use hostmux::service;
use hostmux::setup::answers;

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
        // The table is of a release, which leaves this one out.
        if cfg!(feature = "usage") && command.name == "usage" {
            assert_eq!((row[2], row[3]), ("No", "Not yet"));
            continue;
        }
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
        hostmux::Exit::Attention,
    ] {
        let cell = format!("| `{}` |", exit.code());
        assert!(guide.contains(&cell), "the guide has no row for {exit:?}");
        assert!(read("docs/setup.md").contains(&cell), "setup.md: {exit:?}");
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
    // Only a build with the feature `usage` has the last two, and the page says so.
    let left_out = if cfg!(feature = "usage") { 0 } else { 2 };
    assert_eq!(
        rows,
        OPERATIONS.len() + left_out,
        "one row for each operation"
    );
    assert!(page.contains("feature `usage`"));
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

/// Whoever tries the interface by hand begins with the file that setup writes.
#[test]
fn the_page_on_the_local_interface_shows_the_first_file_of_holds() {
    let first = hostmux::coordinator::book::first();
    let first = String::from_utf8(first).expect("text");
    assert!(read("docs/local-interface.md").contains(&format!("echo '{first}'")));
}

#[test]
fn the_interfaces_document_has_a_licence_of_its_own() {
    assert!(read("api/local/openapi.yaml").contains("name: Apache-2.0"));
    let licence = read("api/local/LICENSE");
    assert!(licence.contains("Apache License"));
    assert!(licence.contains("Version 2.0, January 2004"));
}

/// The page on the web page says what the server does: its times, and that it is on loopback.
#[test]
fn the_page_on_the_web_page_says_what_the_server_does() {
    let page = read("docs/web.md");
    let limits = hostmux::ui::Limits::default();
    let link = format!("for {} minutes", limits.link.as_secs() / 60);
    let idle = format!("{} minutes after the last use", limits.idle.as_secs() / 60);
    let ui = hostmux::commands::find("ui").expect("the command");
    assert_eq!(ui.status, Status::Available);
    let help = ui.details.split_whitespace().collect::<Vec<_>>().join(" ");
    let places = format!("the {} connections", limits.connections);
    let listeners = format!("At most {} pages are kept current", limits.listeners);
    let stream = format!("up to {} minutes longer", limits.stream.as_secs() / 60);
    // The page's own times.
    let script = read("src/ui/files/page.js");
    let seconds = |name: &str| {
        let (_, rest) = script.split_once(&format!("const {name} = ")).expect(name);
        let number = rest.split(';').next().expect("a number");
        number.parse::<u64>().expect("a number") / 1000
    };
    let quiet = format!("comes from hostmux for {} seconds", seconds("QUIET"));
    let waits = format!(
        "after {} second at first and up to {} seconds later on",
        seconds("FIRST_WAIT"),
        seconds("LAST_WAIT")
    );
    for what in [
        "`127.0.0.1` alone",
        "`--port <port>`",
        "-o ExitOnForwardFailure=yes -L 127.0.0.1:40123:127.0.0.1:40123 ",
        "`CAP_NET_RAW`",
        "close the page and end the `ssh` line",
        "sends the cookie of `127.0.0.1` to every port",
        &places,
        &listeners,
        &stream,
        &quiet,
        &waits,
        &link,
        &idle,
    ] {
        assert!(page.contains(what), "docs/web.md does not say {what}");
    }
    assert!(help.contains(&idle), "{help}");
    for text in [&page, &help] {
        assert!(text.contains("An open page that keeps itself current is a use"));
    }
    assert!(help.contains(&link.replace("for", "within")), "{help}");
    // What a host sees if `sshd` refuses the `ssh` line, and the ways on from there, in their order.
    let (_, refused) = page
        .split_once("\n### If the machine's `sshd` refuses the `ssh` line\n")
        .expect("a section");
    let refused = refused.split("\n## ").next().expect("its text");
    let mut rest = refused;
    for what in [
        "connection was reset",
        "`open failed: administratively prohibited`",
        "Do the same at the terminal",
        "Use a browser on the machine itself",
        "Allow it for one user and one port",
        "AllowTcpForwarding local\n    PermitOpen 127.0.0.1:40123\n",
        "What this opens",
        "sudo rm /etc/ssh/sshd_config.d/hostmux-ui.conf\n",
    ] {
        let found = rest.split_once(what);
        rest = found
            .unwrap_or_else(|| panic!("{what} is not in its place"))
            .1;
    }
    for what in [
        "administratively prohibited",
        "at the terminal",
        "docs/web.md",
    ] {
        assert!(help.contains(what), "{what}: {help}");
    }
    for other in ["README.md", "docs/agent-setup.md"] {
        let way = "web.md#if-the-machines-sshd-refuses-the-ssh-line";
        assert!(read(other).contains(way), "{other}");
    }
    for status in ["0", "4", "1", "2"] {
        assert!(page.contains(&format!("| `{status}` |")), "{status}");
        assert!(ui.details.contains(&format!("\n  {status}  ")), "{status}");
    }
    for other in ["README.md", "docs/agent-setup.md", "docs/how-it-works.md"] {
        assert!(read(other).contains("web.md"), "{other}");
    }
    // What the program has of others is named with its licence.
    let notice = read("NOTICE");
    for name in ["htmx", "Inter", "JetBrains Mono", "design tokens 2.0.0"] {
        assert!(notice.contains(name), "{name}");
    }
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

#[cfg(feature = "clore")]
#[test]
fn the_page_on_clore_says_what_the_adapter_does() {
    let page = read("docs/marketplaces/clore.md");
    let (_, table) = page.split_once("<!-- calls:start -->").expect("the start");
    let (table, _) = table.split_once("<!-- calls:end -->").expect("the end");
    let rows: Vec<&str> = table
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect();
    let expected: Vec<String> = hostmux::adapter::clore::CALLS
        .iter()
        .map(|(method, path, purpose)| format!("| `{method} {path}` | {purpose} |"))
        .collect();
    assert_eq!(rows, expected);
    // What setup asks for there, and what its installer is.
    let kit = Kit::of_this_build();
    let listed = kit.marketplaces.iter().find(|it| it.name == "clore");
    let asked = listed.expect("it is listed").commitments.iter();
    let asked = asked.map(|it| it.name.as_str());
    let advanced = kit.recipe("clore").expect("its recipe").advanced().iter();
    for name in asked.chain(advanced.map(|it| it.name)) {
        assert!(page.contains(&format!("`{name}`")), "{name}");
    }
    let installers = read("docs/installers.md");
    let installer = hostmux::adapter::clore::INSTALLER;
    let project = installer.split_once("/-/").expect("a project").0;
    for says in [
        format!("`gitlab.com{project}`"),
        "bash install --init-token <your init_token>".to_owned(),
        "no real one was run".to_owned(),
    ] {
        assert!(installers.contains(&says), "{says}");
    }
    assert!(read("docs/setup.md").contains("| `install-clore` |"));
}

#[cfg(feature = "lium")]
#[test]
fn the_page_on_lium_says_what_the_adapter_does() {
    let page = read("docs/marketplaces/lium.md");
    let (_, table) = page.split_once("<!-- calls:start -->").expect("the start");
    let (table, _) = table.split_once("<!-- calls:end -->").expect("the end");
    let rows: Vec<&str> = table
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect();
    let expected: Vec<String> = hostmux::adapter::lium::CALLS
        .iter()
        .map(|(method, path, purpose)| format!("| `{method} {path}` | {purpose} |"))
        .collect();
    assert_eq!(rows, expected);
    for says in [
        "only Lium and its renters may use the node's GPUs",
        "breaks this rule as it is written",
        "never hides another rental, process, container or marketplace from Lium's checks",
        hostmux::adapter::lium::NOTE,
        "It has not yet run against Lium itself",
    ] {
        assert!(page.contains(says), "{says}");
    }
}

/// The one call for earnings is in the page's table, with the permission and the key for it. So
/// is what the page on usage says of each option.
#[cfg(all(feature = "vast", feature = "usage"))]
#[test]
fn the_pages_say_what_reading_earnings_takes() {
    use hostmux::adapter::vast::{EARNINGS_CALLS, EARNINGS_PERMISSION, PERMISSIONS};
    let page = read("docs/marketplaces/vast.md");
    let (_, table) = page
        .split_once("<!-- earnings-calls:start -->")
        .expect("the start");
    let (table, _) = table
        .split_once("<!-- earnings-calls:end -->")
        .expect("the end");
    let rows: Vec<&str> = table
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect();
    let expected: Vec<String> = EARNINGS_CALLS
        .iter()
        .map(|(method, path, purpose)| format!("| `{method} {path}` | {purpose} |"))
        .collect();
    assert_eq!(rows, expected);
    let all = PERMISSIONS.iter().chain([&EARNINGS_PERMISSION]);
    let all: Vec<String> = all.map(|name| format!("\"{name}\": {{}}")).collect();
    let key = format!(r#"{{ "api": {{ {} }} }}"#, all.join(", "));
    assert!(page.contains(&key), "the page does not show the key {key}");
    let recipe = hostmux::recipe::vast::VastRecipe::of_this_build();
    let offer = recipe.earnings().expect("it can");
    assert!(offer.key.contains(EARNINGS_PERMISSION), "{}", offer.key);
    let usage = read("docs/usage.md");
    assert!(usage.contains(&format!("| `{EARNINGS_PERMISSION}` |")));
}

#[cfg(feature = "usage")]
#[test]
fn the_page_on_usage_has_every_option_and_file() {
    let page = read("docs/usage.md");
    let help = find("usage").expect("usage").details;
    for line in help.lines().filter(|line| line.starts_with("  --")) {
        let option = line.trim().split_once("  ").expect("what it does").0;
        assert!(page.contains(&format!("`{option}`")), "{option}");
    }
    for exit in ["0", "4", "1", "3"] {
        assert!(help.contains(&format!("\n  {exit}  ")));
        assert!(page.contains(&format!("| `{exit}` |")), "{exit}");
    }
    let days = hostmux::usage::KEPT_DAYS.to_string();
    assert!(page.contains(&format!("older than {days} days")) && help.contains(&days));
    let directory = format!("/{}`", hostmux::usage::DIRECTORY);
    assert!(page.contains(&directory), "{directory}");
}

/// The page on usage says what the page of `ui` has: its views and its periods.
#[cfg(feature = "usage")]
#[test]
fn the_page_on_usage_has_every_view() {
    let page = read("docs/usage.md");
    let code = read("src/ui/usage.rs");
    let (_, titles) = code.split_once("const fn title(self)").expect("titles");
    let titles = titles.split("\n    }\n").next().expect("their end");
    let titles: Vec<&str> = titles.split('"').skip(1).step_by(2).collect();
    assert_eq!(titles.len(), 6);
    let mut rest = &*page;
    for title in titles {
        let row = format!("\n| **{title}** | ");
        rest = rest.split_once(&row).unwrap_or_else(|| panic!("{title}")).1;
    }
    for period in hostmux::setup::figures::Period::ALL {
        let title = period.title().to_lowercase();
        assert!(page.contains(&title), "{title}");
    }
    let weeks = format!("More than {} days", hostmux::setup::figures::MOST_COLUMNS);
    assert!(page.contains(&weeks), "{weeks}");
}

/// How Vast pays is said in the page of `ui` and in the document, with Vast's own page.
#[cfg(all(feature = "usage", feature = "vast"))]
#[test]
fn the_page_on_vast_says_how_it_pays() {
    let recipe = hostmux::recipe::vast::VastRecipe::of_this_build();
    let pays = hostmux::recipe::Recipe::earnings(&recipe)
        .expect("it can")
        .pays;
    let page = read("docs/marketplaces/vast.md");
    let (says, source) = pays.split_once(": https://").expect("its source");
    assert!(page.contains(&format!("(https://{source})")), "{source}");
    let page = page.to_lowercase();
    for part in says.trim_start_matches("Vast makes").split(". ") {
        assert!(page.contains(part.trim().to_lowercase().as_str()), "{part}");
    }
}

/// The page on listing has every value that is sent, and the calls of the build that
/// lists.
#[cfg(feature = "vast-listing")]
#[test]
fn the_pages_say_what_a_listing_is_made_of() {
    use hostmux::adapter::vast::LISTING_CALLS;
    use hostmux::recipe::vast::VastRecipe;
    use hostmux::recipe::{Choice, ListingChoice};
    let page = read("docs/marketplaces/vast.md");
    let (_, table) = page
        .split_once("<!-- listing-calls:start -->")
        .expect("the start");
    let (table, _) = table
        .split_once("<!-- listing-calls:end -->")
        .expect("the end");
    let rows: Vec<&str> = table
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect();
    let expected: Vec<String> = LISTING_CALLS
        .iter()
        .map(|(method, path, purpose)| format!("| `{method} {path}` | {purpose} |"))
        .collect();
    assert_eq!(rows, expected);

    let commitments = [("end_date", "2999-01-01"), ("minimum_bid", "0.1")];
    let choice = Choice {
        listing: Some(ListingChoice::Create),
        commitments: commitments
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into(),
        ..Choice::default()
    };
    let choices = Choices {
        chosen: [("vast".to_owned(), choice)].into(),
        prices: [("Simulated GPU".to_owned(), "0.42".to_owned())].into(),
        ..Choices::default()
    };
    let recipe = VastRecipe::of_this_build();
    let terms = recipe
        .terms(&choices, &SimulatedHost::ready())
        .expect("the values");
    let page = read("docs/listing.md");
    // The page about the call does not name its permission. This one does.
    assert!(page.contains("[`machine_write`](https://docs.vast.ai/api-reference/permissions)"));
    let help = find("setup").expect("setup").details;
    for value in recipe.advanced() {
        let field = format!("  {}: ", value.name);
        assert!(page.contains(&field), "{field} is not in the page");
        assert!(help.contains(&field), "{field} is not in the help");
    }
    for term in terms {
        let is_theirs = term.from == "you";
        let named = match is_theirs {
            true => format!("`{}` |", term.field),
            false => format!("`{}` = {}", term.field, term.value),
        };
        assert!(page.contains(&named), "{named}");
        if let Some((_, link)) = term.from.split_once("(https") {
            let link = format!("https{}", link.trim_end_matches(')'));
            assert!(page.contains(&link), "{link}");
        }
    }
}

/// What a document promises to connect is what a build can connect.
#[test]
fn the_documents_say_which_marketplaces_can_be_connected() {
    let kit = Kit::of_this_build();
    assert_eq!(kit.has_recipe("vast"), cfg!(feature = "vast"));
    let lists = kit.recipe("vast").is_some_and(|it| it.can_list());
    assert_eq!(lists, cfg!(feature = "vast-listing"));
    let connects = kit.has_recipe("cdaq");
    for (page, says) in [
        ("README.md", "Nothing sets CDAQ up yet"),
        ("docs/setup.md", "No build can connect CDAQ yet"),
        ("docs/agent-setup.md", "No build can connect CDAQ yet"),
    ] {
        assert_eq!(!connects, read(page).contains(says), "{page}");
    }
    // What was seen there is in one place, with what was not, until somebody has seen that too.
    for page in ["README.md", "docs/setup.md", "docs/listing.md"] {
        let there = "vast.md#what-was-seen-on-a-real-host";
        assert!(read(page).contains(there), "{page}");
    }
    let vast = read("docs/marketplaces/vast.md");
    let (_, unseen) = vast
        .split_once("What was not seen there:")
        .expect("what was not seen");
    for what in [
        "several GPUs",
        "second marketplace",
        "is displaced",
        "restart of the machine",
    ] {
        assert!(unseen.contains(what), "{what}");
    }
    for page in ["README.md", "docs/setup.md", "docs/marketplaces/vast.md"] {
        assert!(
            read(page).contains("--features vast,vast-listing"),
            "{page}"
        );
    }
}

/// What the sponsor gets is in the list, and the documents say all of it.
#[test]
fn the_documents_say_what_sets_the_sponsor_apart() {
    let list = Kit::of_this_build().marketplaces;
    let first = &list[0];
    assert!(first.name == "cdaq" && first.is_preselected && first.label.is_some());
    assert!(
        list[1..]
            .iter()
            .all(|it| !it.is_preselected && it.label.is_none())
    );
    for page in ["README.md", "docs/how-it-works.md"] {
        let page = read(page);
        let mut lines = page
            .lines()
            .filter(|line| line.contains("no other advantage"));
        let line = lines.next().expect("a line on the sponsor");
        for part in ["CDAQ is first", "labelled as the", "marked at first"] {
            assert!(line.contains(part), "{part}: {line}");
        }
    }
    assert!(
        read("docs/agent-setup.md").contains("marked at first because it is hostmux's sponsor")
    );
}

/// The way that an agent is told to take applies the plan that its owner saw.
#[test]
fn the_documents_say_how_a_yes_is_to_one_plan() {
    let apply = "sudo hostmux setup --answers <file> --yes --plan <digest>";
    let dry_run = "sudo hostmux setup --answers <file> --dry-run";
    for page in ["docs/agent-setup.md", "docs/setup.md"] {
        let page = read(page);
        assert!(page.contains(apply) && page.contains(dry_run));
        for part in page.split("hostmux setup --answers <file> --yes").skip(1) {
            assert!(part.starts_with(" --plan <digest>"), "{part:.60}");
        }
        assert!(!page.contains("\nhostmux setup") && !page.contains("`hostmux setup --answers"));
    }
    let help = find("setup").expect("setup").details;
    assert!(help.contains("--plan <digest>") && help.contains("as it is at that moment"));
    assert!(read("docs/setup.md").contains("accepts the plan as it is at that moment"));
}

/// A file that keeps a listing is refused with values beside it, so whoever is told to change
/// it to that is told to take them out.
#[test]
fn the_documents_say_what_goes_once_a_listing_is_kept() {
    for page in ["docs/agent-setup.md", "docs/listing.md"] {
        let text = read(page);
        let mut lines = text.lines();
        let line = lines.find(|line| line.contains("`keep` in") && line.contains("answers file"));
        let line = line.unwrap_or_else(|| panic!("{page}"));
        assert!(
            line.contains("take `commitments` and `advanced` out"),
            "{page}: {line}"
        );
    }
}

/// `list`, `add` and `remove` are told of in the same way everywhere, and what cannot be told
/// is nobody's yes but the owner's.
#[test]
fn the_documents_say_how_one_marketplace_comes_and_goes() {
    let page = read("docs/add-and-remove.md");
    let guide = read("docs/agent-setup.md");
    for name in ["list", "add", "remove"] {
        let command = format!("sudo hostmux {name} <marketplace>");
        assert!(
            page.contains(&command) && guide.contains(&command),
            "{name}"
        );
        let help = find(name).expect("a command").details;
        assert!(help.contains(&format!("Usage: hostmux {name} <marketplace>")));
        let options = help.lines().filter_map(|line| line.trim().split_once(' '));
        for (option, _) in options.filter(|(option, _)| option.starts_with("--")) {
            assert!(page.contains(option), "{name}: {option}");
        }
        for exit in ["0", "1", "3", "4"] {
            assert!(help.contains(&format!("\n  {exit}  ")), "{name}: {exit}");
            assert!(page.contains(&format!("| `{exit}` |")), "{exit}");
        }
    }
    for page in [&page, &guide] {
        let given = "add <marketplace> --answers <file> --yes";
        for part in page.split(given).skip(1) {
            assert!(part.starts_with(" --plan <digest>"), "{part:.60}");
        }
    }
    assert!(page.contains("`--yes` does not say it"));
    assert!(
        find("remove")
            .expect("remove")
            .details
            .contains("--yes does not say it")
    );
    let mut lines = guide.lines();
    let risk = lines.find(|line| line.contains("nobody can tell who is there"));
    assert!(risk.expect("the risk").contains("the owner alone runs it"));
}

/// `set priority` is told of in the same way everywhere. No option says yes to a risk.
#[test]
fn the_documents_say_who_comes_first() {
    let page = read("docs/priority-and-reserve.md");
    let guide = read("docs/agent-setup.md");
    let help = find("set").expect("a command").details;
    assert!(help.contains("Usage: hostmux set priority <never_displace|on_demand_first>"));
    let options = help.lines().filter_map(|line| line.trim().split_once(' '));
    for (option, _) in options.filter(|(option, _)| option.starts_with("--")) {
        assert!(page.contains(option), "{option}");
    }
    for exit in ["0", "1", "3", "4"] {
        assert!(help.contains(&format!("\n  {exit}  ")), "{exit}");
        assert!(page.contains(&format!("| `{exit}` |")), "{exit}");
    }
    for text in [&page, &guide] {
        assert!(text.contains("sudo hostmux set priority"));
        assert!(text.contains("--answers <file> --yes"));
        assert!(text.contains("accept_risks"));
    }
    assert!(help.contains("It accepts no risk") && guide.contains("`--yes` alone accepts no risk"));
}

/// `reserve` says everywhere what the number is, how it ends, and what it takes from a
/// marketplace that can only be blocked as a whole.
#[test]
fn the_documents_say_what_a_kept_gpu_costs() {
    let page = read("docs/priority-and-reserve.md");
    let guide = read("docs/agent-setup.md");
    let help = find("reserve").expect("a command").details;
    assert!(help.contains("Usage: hostmux reserve <marketplace> <number>"));
    let part = page
        .split("## GPUs that you keep")
        .nth(1)
        .expect("its part");
    for exit in ["0", "1", "3", "4"] {
        assert!(help.contains(&format!("\n  {exit}  ")), "{exit}");
        assert!(part.contains(&format!("| `{exit}` |")), "{exit}");
    }
    assert!(help.contains("not how many more") && help.contains("0 ends it"));
    assert!(help.contains("only be blocked as a whole, as Vast"));
    for text in [part, &guide] {
        assert!(text.contains("sudo hostmux reserve <marketplace>"));
        assert!(text.contains("not how many more") && text.contains("`0` ends it"));
        assert!(text.contains("Vast"));
    }
    assert!(part.contains("takes all of the machine's free GPUs off Vast"));
    assert!(guide.contains("RENTS OUT NONE"));
}

/// What a yes to a plan does not cover, what a failed step does not bring back, and
/// whose words a risk is in.
#[test]
fn the_documents_promise_no_more_than_setup_does() {
    for page in ["docs/setup.md", "docs/agent-setup.md"] {
        let text = read(page);
        for part in [
            "The digest does not cover",
            "that a key is read from",
            "that Docker has not read yet",
            "same version",
        ] {
            assert!(text.contains(part), "{page}: {part}");
        }
        assert!(!text.contains("If anything"), "{page}");
    }
    let setup = read("docs/setup.md");
    for part in [
        "keep a copy of the old program",
        "setup refuses it until you run `chmod go-w <file>`",
        "once it has succeeded",
    ] {
        assert!(setup.contains(part), "{part}");
    }
    let guide = read("docs/agent-setup.md");
    let dry_run = guide.find("sudo hostmux uninstall --dry-run");
    assert!(dry_run.is_some() && guide.contains("the same command exits with `4`"));
    for page in ["README.md", "docs/agent-setup.md"] {
        let text = read(page);
        let mut lines = text.lines().filter(|line| line.contains("own words"));
        assert!(lines.all(|line| line.contains("quotation marks")), "{page}");
    }
    assert!(!read("docs/local-interface.md").contains("will install"));
    // What the host can do there names the command for it, once a build has it.
    let page = read("docs/local-interface.md");
    let (_, host) = page.split_once("## What the host can do").expect("a part");
    assert!(host.contains("`hostmux verify --rehearse` makes one"));
}

/// The host is told that the service's user is as good as root, and that no rule of
/// a marketplace's is claimed to allow something that nobody asked it.
#[test]
fn the_documents_hide_no_power_and_claim_no_permission() {
    for page in ["docs/setup.md", "docs/how-it-works.md"] {
        let page = read(page);
        let mut lines = page
            .lines()
            .filter(|line| line.contains("the group `docker`"));
        assert!(
            lines.any(|line| line.contains("what root can") || line.contains("can do what root"))
        );
    }
    for page in [
        "docs/risks.md",
        "marketplaces.yaml",
        "docs/marketplaces/vast.md",
        "docs/marketplaces/clore.md",
        "docs/marketplaces/lium.md",
    ] {
        assert!(!read(page).contains("own rule"), "{page}");
    }
    let page = read("docs/uninstall.md");
    assert!(page.contains("whose number is free") && page.contains("only watches"));
}

#[test]
fn the_page_on_risks_has_every_risk_as_setup_shows_it() {
    let page = read("docs/risks.md");
    let kit = Kit::of_this_build();
    let risks: Vec<_> = kit.marketplaces.iter().flat_map(|it| &it.risks).collect();
    assert!(risks.len() >= 3);
    assert_eq!(page.matches("\n### `").count(), risks.len() + 1);
    let two = &kit.two_watched;
    assert!(page.contains(&format!("### `{}`\n\n{}\n", two.id, two.says)));
    for risk in risks {
        let part = page.split_once(&format!("### `{}`\n", risk.id));
        let (_, part) = part.unwrap_or_else(|| panic!("{} is missing", risk.id));
        let part = part.split("\n### ").next().expect("a part");
        assert!(part.contains(&risk.says), "{}", risk.id);
        let source = risk.source.as_deref().expect("a source");
        assert!(part.contains(&format!("<{source}>")), "{}", risk.id);
        assert_eq!(
            part.contains("Only with the priority `on_demand_first`."),
            risk.only_on_demand_first
        );
    }
    for entry in &kit.marketplaces {
        assert!(page.contains(&format!("\n## {}\n", entry.title)));
    }
}

/// The examples of the answers file are ones that setup takes, field by field.
#[test]
fn the_examples_of_answers_are_read_by_setup() {
    let page = read("docs/setup.md");
    let example = page
        .split_once("```yaml\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .map(|(example, _)| example)
        .expect("an example");
    let help = find("setup").expect("setup").details;
    let (_, rest) = help.split_once("needed:\n\n").expect("the example");
    let (in_help, _) = rest.split_once("\n\n`machine`").expect("its end");
    // Every build reads both, once it knows Vast.
    let marketplaces = Kit::of_this_build().marketplaces;
    let ready = marketplaces.into_iter().map(|entry| Entry {
        state: State::Ready,
        ..entry
    });
    let kit = Kit::new(ready.collect(), |_| true, Vec::new());
    for (what, text) in [("setup.md", example), ("help", in_help)] {
        answers::read(text, &kit).unwrap_or_else(|wrong| panic!("{what}: {wrong}"));
        for field in answers::FIELDS {
            assert!(text.contains(&format!("{field}:")), "{what}: {field}");
        }
    }
    let guide = read("docs/agent-setup.md");
    for field in answers::FIELDS {
        assert!(page.contains(&format!("| `{field}` |")), "{field}");
        assert!(guide.contains(&format!("`{field}`")), "{field}");
    }
}

#[test]
fn the_page_on_setup_has_every_step_and_the_record() {
    let machine = Machine {
        need_runtime: vec!["cdaq".to_owned()],
        ..Machine::default()
    };
    let page = read("docs/setup.md");
    let host = SimulatedHost::ready();
    let keys = Keys::new();
    let at = At {
        look: &host,
        keys: &keys,
    };
    for step in machine.steps(&Choices::default(), at) {
        assert!(page.contains(&format!("`{}`", step.id)), "{}", step.id);
    }
    for page in ["docs/setup.md", "docs/uninstall.md", "docs/how-it-works.md"] {
        assert!(read(page).contains(record::FILE), "{page}");
    }
}

/// The page on what setup installs says of each package, key, file and command what the code
/// does, and that it was not tried on a real machine.
#[test]
fn the_page_on_installers_says_what_the_code_does() {
    let page = read("docs/installers.md");
    let setup = read("docs/setup.md");
    let base = fs::read_to_string(root().join("src/recipe/base.rs")).expect("the code");
    let one_line = |text: &str| {
        let text = text.replace("\\\n", " ");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let base = one_line(&base);
    for (what, step) in [
        (What::Driver, "install-driver"),
        (What::Docker, "install-docker"),
        (What::Toolkit, "install-toolkit"),
    ] {
        let packages = Packages::new(what, "24.04", "6.8.0-1-generic");
        assert!(setup.contains(&format!("| `{step}` |")), "{step}");
        let row = page
            .lines()
            .find(|it| it.starts_with(&format!("| `{step}` |")));
        let row = row.unwrap_or_else(|| panic!("{step}"));
        assert!(
            row.contains(&format!("`{}`", packages.fingerprint)),
            "{row}"
        );
        for name in &packages.names {
            assert!(row.contains(&format!("`{name}`")), "{name}");
        }
        // The page and the plan say the same of how it goes away again.
        let gone = format!("sudo rm {} {}", packages.source_file, packages.key_file);
        assert!(page.contains(&gone), "{gone}");
        assert!(base.contains(&gone), "{gone}");
        let purge = format!("sudo apt-get purge {}", packages.names.join(" "));
        assert!(page.contains(&purge) && base.contains(&purge), "{purge}");
        for command in ["update", "madison", "install --simulate", "install"] {
            assert!(packages.runs.iter().any(|run| run.contains(command)));
            assert!(page.contains(command), "{command}");
        }
    }
    assert!(setup.contains("| `install-vast` |"));
    for text in [
        "--ports <first> <last>",
        "DEBIAN_FRONTEND=noninteractive python3 install",
    ] {
        assert!(page.contains(text), "{text}");
    }
    let vast = read("docs/marketplaces/vast.md");
    let (_, table) = vast
        .split_once("<!-- installer:start -->")
        .expect("a table");
    let (table, _) = table.split_once("<!-- installer:end -->").expect("its end");
    let code = fs::read_to_string(root().join("src/adapter/vast/installer.rs")).expect("the code");
    assert!(table.contains("https://console.vast.ai/install"));
    assert!(table.contains("`https://s3.amazonaws.com/public.vast.ai/`"));
    assert!(code.contains("\"https://s3.amazonaws.com/public.vast.ai/\""));
    // Nobody is to think that this is proven.
    for (page, says) in [
        (
            "docs/installers.md",
            "None of this has run on a real fresh machine yet",
        ),
        (
            "docs/setup.md",
            "This was not tried on a real fresh machine yet",
        ),
        (
            "docs/agent-setup.md",
            "it was not tried on a real fresh machine yet",
        ),
        ("README.md", "Not tried on a real fresh machine yet"),
        ("CHANGELOG.md", "Not tried on a real fresh machine yet"),
    ] {
        assert!(read(page).contains(says), "{page}");
    }
    let help = find("setup").expect("setup").details;
    for says in [
        "which it cannot undo",
        "hostmux never does",
        "accept_installs",
    ] {
        assert!(help.contains(says), "{says}");
    }
}

/// The lines for a shell on the page for many machines, in the shells that people type them into,
/// with doubles of `ssh` and `scp`.
#[test]
fn the_examples_for_many_machines_run_in_every_shell() {
    let page = read("docs/fleet.md");
    let blocks: Vec<&str> = page
        .split("```sh\n")
        .skip(1)
        .map(|rest| rest.split("```").next().expect("an end"))
        .collect();
    let [set_up, ask] = blocks[..] else {
        panic!("{} examples", blocks.len());
    };
    let directory = temp::TempDir::new();
    let at = directory.path();
    let double = |name: &str, text: &str| {
        let path = at.join(name);
        fs::write(&path, format!("#!/bin/sh\n{text}\n")).expect("a double");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("a mode");
    };
    double("scp", "exit 0");
    double("sleep", "exit 0");
    // Each machine is named after what it exits with. `late` answers at the third question.
    double(
        "ssh",
        "echo \"$2\" >>asked\n\
         case $2 in\n\
           root@late) printf '%s\\n' 'an\\nswer'; [ \"$(grep -c late asked)\" -ge 3 ] || exit 1 ;;\n\
           root@*) exit \"${2#root@m}\" ;;\n\
         esac",
    );
    let path = std::env::var("PATH").expect("a path");
    let mut shells = 0;
    for shell in ["bash", "zsh", "sh"] {
        let run = |text: &str, host: &str| {
            let _ = fs::remove_file(at.join("asked"));
            let output = Command::new(shell)
                .args(["-c", text])
                .current_dir(at)
                .env("PATH", format!("{}:{path}", at.display()))
                .env("host", host)
                .output()
                .ok()?;
            assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{shell}");
            Some(String::from_utf8(output.stdout).expect("text"))
        };
        fs::write(at.join("hosts"), "m0\nm4\nm1\nm0\n").expect("the machines");
        let Some(said) = run(set_up, "") else {
            assert_ne!(shell, "sh");
            continue;
        };
        // A 4 concerns one machine, and a 1 ends it.
        assert_eq!(said, "m0: 0\nm4: 4\nm1: 1\n", "{shell}");
        assert_eq!(run(ask, "late").as_deref(), Some("an\\nswer\n"), "{shell}");
        assert_eq!(read_at(&at.join("asked")).lines().count(), 3, "{shell}");
        run(ask, "m4");
        assert_eq!(read_at(&at.join("asked")).lines().count(), 1, "{shell}");
        shells += 1;
    }
    assert!(shells >= 1);
}

fn read_at(path: &Path) -> String {
    fs::read_to_string(path).expect("a file")
}

/// The page on the usage explains each thing that the live card can say.
#[test]
fn the_page_on_the_usage_explains_the_live_card() {
    let page = read("docs/usage.md");
    let says = [
        ("Live. Updated", "src/ui/usage.rs"),
        ("As of", "src/ui/usage.rs"),
        ("Since when is not known", "src/ui/usage.rs"),
        ("This is how it was at", "src/ui/files/page.js"),
    ];
    for (what, source) in says {
        assert!(read(source).contains(what), "{source} does not say {what}");
        assert!(page.contains(&format!("| \"{what}\" ")), "{what}");
    }
    assert!(page.contains("**Earnings are never live.**"));
}
