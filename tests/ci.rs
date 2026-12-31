//! What CI runs on a pull request is what `make check` and `make msrv` run, and the jobs that
//! `main` requires pass only if all of it has.

use std::collections::BTreeSet;
use std::process::Command;

use yaml_rust2::{Yaml, YamlLoader};

const WORKFLOW: &str = include_str!("../.github/workflows/ci.yml");
const MAKEFILE: &str = include_str!("../Makefile");
const MANIFEST: &str = include_str!("../Cargo.toml");

fn workflow() -> Yaml {
    let mut documents = YamlLoader::load_from_str(WORKFLOW).expect("YAML");
    documents.remove(0)
}

/// What the Makefile gives this name.
fn value(name: &str) -> &'static str {
    let start = format!("{name} :=");
    let line = MAKEFILE.lines().find_map(|line| line.strip_prefix(&start));
    line.unwrap_or_else(|| panic!("no {name}")).trim()
}

fn words(list: &Yaml) -> Vec<&str> {
    let list = list.as_vec().expect("a list").iter();
    list.map(|word| word.as_str().expect("a word")).collect()
}

#[test]
fn the_parts_together_are_what_make_runs() {
    for rule in [
        "\ncheck: format lint test ##",
        "\nlint: $(SETS:%=lint-%) ##",
        "\ntest: $(SETS:%=test-%) ##",
        "\nmsrv: $(SETS:%=msrv-%) ##",
    ] {
        assert!(MAKEFILE.contains(rule), "{rule}");
    }
    let sets: Vec<&str> = value("SETS").split(' ').collect();
    let of = |kind: &str| {
        let names: Vec<String> = sets.iter().map(|set| format!("{kind}-{set}")).collect();
        names.join(" ")
    };
    let jobs = &workflow()["jobs"];
    let parts = |job: &str| {
        let part = &jobs[job]["strategy"]["matrix"]["part"];
        words(part).join(" ")
    };
    let all = format!("format lint {}", of("test"));
    assert_eq!(parts("check-parts"), all);
    assert_eq!(parts("msrv-parts"), of("msrv"));

    // The smallest build and the largest run every test, and the largest has every feature.
    for set in ["none", "full"] {
        assert_eq!(value(&format!("TESTS_{set}")), "--workspace");
    }
    assert_eq!(value("FEATURES_none"), "");
    assert_eq!(value("FEATURES_full"), "$(FULL)");
    let (_, features) = MANIFEST.split_once("\n[features]\n").expect("features");
    let features = features.split("\n[").next().expect("the part").lines();
    let features = features.filter(|line| !line.starts_with('#'));
    let features: BTreeSet<&str> = features
        .filter_map(|line| line.split_once(" = ").map(|(name, _)| name))
        .collect();
    let full = value("FULL").strip_prefix("--features ").expect("features");
    assert_eq!(full.split(',').collect::<BTreeSet<&str>>(), features);
}

/// `make check`, and so the required job, fails if a test program detaches a thread.
#[test]
fn a_test_program_that_detaches_a_thread_fails() {
    let rule = "\n$(SETS:%=test-%): test-%:\n\tscripts/ci/no-detach.sh cargo test ";
    assert!(MAKEFILE.contains(rule));
}

/// A release is linked with musl, and the other jobs test with glibc.
#[test]
fn what_ships_is_tested_with_its_own_c_library() {
    let workflow = workflow();
    let job = &workflow["jobs"]["musl"];
    assert!(job["if"].is_badvalue());
    let steps = job["steps"].as_vec().expect("the steps");
    let last = steps.last().expect("a step");
    assert_eq!(last["run"].as_str(), Some("make musl"));
    let rule = "\n\tcargo test --locked --target x86_64-unknown-linux-musl --features $(RELEASE) \
                --workspace\n";
    assert!(MAKEFILE.contains(rule));
}

/// `main` requires `check`, `msrv` and `deny` by their names. A job that is skipped counts as
/// passed on GitHub, so the first two look at what became of their parts.
#[test]
fn a_required_job_passes_only_if_every_part_has() {
    let workflow = workflow();
    let jobs = workflow["jobs"].as_hash().expect("the jobs");
    for name in ["check", "msrv", "deny"] {
        let named = jobs
            .values()
            .filter(|job| job["name"].as_str() == Some(name));
        assert_eq!(named.count(), 1, "{name}");
        assert_eq!(workflow["jobs"][name]["name"].as_str(), Some(name));
    }
    assert!(workflow["jobs"]["deny"]["if"].is_badvalue());
    for name in ["check", "msrv"] {
        let parts = format!("{name}-parts");
        let job = &workflow["jobs"][name];
        assert_eq!(job["if"].as_str(), Some("always()"));
        assert_eq!(job["needs"].as_str(), Some(parts.as_str()));
        let steps = job["steps"].as_vec().expect("the steps");
        assert_eq!(steps.len(), 1);
        let result = format!("${{{{ needs.{parts}.result }}}}");
        assert_eq!(steps[0]["env"]["RESULT"].as_str(), Some(result.as_str()));
        let script = steps[0]["run"].as_str().expect("a command");
        for (result, passes) in [
            ("success", true),
            ("failure", false),
            ("cancelled", false),
            ("skipped", false),
            ("", false),
        ] {
            let ran = Command::new("bash")
                .args(["-e", "-c", script])
                .env("RESULT", result)
                .output()
                .expect("bash");
            assert_eq!(ran.status.success(), passes, "{name}: {result:?}");
        }

        let parts = &workflow["jobs"][parts.as_str()];
        assert!(parts["if"].is_badvalue(), "{name}: none is left out");
        assert_eq!(parts["strategy"]["fail-fast"].as_bool(), Some(false));
        let steps = parts["steps"].as_vec().expect("the steps");
        assert!(steps.iter().all(|step| step["if"].is_badvalue()));
        let last = steps.last().expect("a step");
        assert_eq!(last["run"].as_str(), Some("make \"$PART\""));
        assert_eq!(last["env"]["PART"].as_str(), Some("${{ matrix.part }}"));
    }
    assert!(!WORKFLOW.contains("continue-on-error"));
    for job in jobs.values() {
        assert!(job["timeout-minutes"].as_i64().is_some(), "{job:?}");
    }
}

/// The tests in a browser are ignored where there may be none, so a job of its own runs all of
/// them, and `make check` shows by name that it did not.
#[test]
fn the_tests_in_a_browser_run_in_ci() {
    let workflow = workflow();
    let job = &workflow["jobs"]["browser"];
    assert!(job["if"].is_badvalue());
    let steps = job["steps"].as_vec().expect("the steps");
    let last = steps.last().expect("a step");
    assert_eq!(last["run"].as_str(), Some("make browser"));
    assert!(MAKEFILE.contains("\n\tcargo test --locked --test browser -- --ignored\n"));
    let usage = "\n\tcargo test --locked $(USAGE) --test usage_browser -- --ignored\n";
    assert!(MAKEFILE.contains(usage));
    for tests in [include_str!("browser.rs"), include_str!("usage_browser.rs")] {
        let count = tests.matches("\n#[test]\n").count();
        let ignored = "\n#[test]\n#[ignore = \"needs a browser: make browser\"]\n";
        assert_eq!(tests.matches(ignored).count(), count);
    }
}

#[test]
fn the_workflow_only_reads_and_names_each_action_by_its_commit() {
    assert_eq!(WORKFLOW.matches("permissions:").count(), 1);
    assert!(WORKFLOW.contains("\npermissions:\n  contents: read\n\n"));
    assert!(!WORKFLOW.contains("secrets."));
    let workflow = workflow();
    let jobs = workflow["jobs"].as_hash().expect("the jobs");
    let steps = jobs
        .values()
        .flat_map(|job| job["steps"].as_vec().expect("the steps"));
    for step in steps {
        if let Some(action) = step["uses"].as_str() {
            let (_, commit) = action.split_once('@').expect("a commit");
            let is_whole = commit.len() == 40 && commit.bytes().all(|it| it.is_ascii_hexdigit());
            assert!(is_whole, "{action}");
        }
        // No text of somebody else's inside a command.
        let command = step["run"].as_str().unwrap_or_default();
        assert!(!command.contains("${{"), "{command}");
    }
}
