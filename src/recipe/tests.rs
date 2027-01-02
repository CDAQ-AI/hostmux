use std::collections::{BTreeMap, BTreeSet};

use super::list::{State, read};
use super::machine::{Machine, PROGRAM};
use super::{At, Choice, Choices, Finding, Kit, Priority, Recipe, Setting};
use crate::FIRST_SCREEN_CREDIT;
use crate::engine::change::{Change, Keys};
use crate::engine::record::Record;
use crate::engine::simulated::SimulatedHost;
use crate::engine::{Phase, Plan, Probe};
use crate::names::Marketplace;

#[test]
fn the_built_in_list_is_read_and_has_cdaq_first() {
    let kit = Kit::of_this_build();
    let cdaq = &kit.marketplaces[0];
    assert_eq!(cdaq.name, "cdaq");
    assert!(cdaq.is_preselected);
    assert_eq!(cdaq.label.as_deref(), Some("hostmux's sponsor"));
    let preselected = kit.marketplaces.iter().filter(|it| it.is_preselected);
    assert_eq!(preselected.count(), 1);
    // Every name is one the coordinator accepts.
    for entry in &kit.marketplaces {
        Marketplace::try_from(entry.name.as_str()).expect("a name");
    }
}

#[test]
fn a_marketplace_that_the_build_leaves_out_is_coming_soon() {
    let kit = Kit::of_this_build();
    let vast = kit.entry("vast").expect("Vast");
    let expected = if cfg!(feature = "vast") {
        State::Ready
    } else {
        State::ComingSoon
    };
    assert_eq!(vast.state, expected);
    assert_eq!(kit.entry("cdaq").expect("CDAQ").state, State::Ready);
}

#[test]
fn a_list_that_says_too_little_is_refused() {
    let entry = "format: 1\nmarketplaces:\n  - { name: a, title: A, state: ready, ends_at: x }\n";
    assert_eq!(read(entry).expect("a list").len(), 1);
    for (from, to) in [
        ("format: 1", "format: 2"),
        ("ready", "soon"),
        (", ends_at: x", ""),
        ("ready", "cannot_share"),
        ("name: a", "name: 'A B'"),
        ("title: A, ", ""),
        ("ends_at: x", "ends_at: x, ports: [70000]"),
        ("ends_at: x", "ends_at: x, other: 1"),
    ] {
        assert!(read(&entry.replace(from, to)).is_err(), "{to}");
    }
    let twice = "  - { name: a, title: A, state: coming_soon }\n";
    assert!(read(&format!("{entry}{twice}")).is_err());
    assert!(read("format: 1\nmarketplaces:\n").is_err());
}

fn at<'a>(look: &'a SimulatedHost, keys: &'a Keys) -> At<'a> {
    At { look, keys }
}

fn probe(host: &SimulatedHost, machine: &Machine, id: &str) -> Probe {
    let plan = Plan::build(
        &machine.steps(&Choices::default(), at(host, &Keys::new())),
        host,
        &Record::default(),
    );
    let mut steps = plan.steps.into_iter();
    steps.find(|step| step.id == id).expect("the step").probe
}

#[test]
fn a_port_that_is_taken_is_named_and_an_unread_one_is_not_free() {
    let machine = Machine {
        ports: BTreeMap::from([(23, None), (8443, Some("/var/lib/its-software".to_owned()))]),
        ..Machine::default()
    };
    let head = "  sl  local_address rem_address   st tx_queue rx_queue\n";
    let row = |port: &str, state: &str| {
        format!("   0: 00000000:{port} 00000000:0000 {state} 00000000:00000000\n")
    };
    let host = SimulatedHost::ready();
    let table = "/proc/net/tcp";
    // On an ordinary machine SSH alone listens.
    assert_eq!(probe(&host, &machine, "machine-ports"), Probe::Satisfied);
    host.change(|content| drop(content.items.remove(table)));
    assert!(matches!(
        probe(&host, &machine, "machine-ports"),
        Probe::Unknown(_)
    ));
    // 8443 is only the port of a connection, and 80 is not needed.
    host.put(
        table,
        &format!("{head}{}{}", row("20FB", "01"), row("0050", "0A")),
    );
    assert_eq!(probe(&host, &machine, "machine-ports"), Probe::Satisfied);
    host.put("/proc/net/tcp6", &format!("{head}{}", row("20FB", "0A")));
    let Probe::Blocked(why) = probe(&host, &machine, "machine-ports") else {
        panic!("it is taken");
    };
    assert!(why.contains("the TCP port 8443"), "{why}");
    // Setup is run again, and the marketplace's own software has it by now.
    host.put("/var/lib/its-software", "");
    assert_eq!(probe(&host, &machine, "machine-ports"), Probe::Satisfied);
    host.put(table, &format!("{head}{}", row("0017", "0A")));
    let Probe::Blocked(why) = probe(&host, &machine, "machine-ports") else {
        panic!("someone else has it");
    };
    assert!(why.contains("the TCP port 23."), "{why}");
    host.put(table, &format!("{head}   0: what is this\n"));
    assert!(matches!(
        probe(&host, &machine, "machine-ports"),
        Probe::Unknown(_)
    ));
}

/// The install phase is there for later, and has no step.
#[test]
fn the_machines_steps_come_in_the_order_of_their_phases() {
    let machine = Machine {
        need_runtime: vec!["cdaq".to_owned()],
        ..Machine::default()
    };
    let host = SimulatedHost::default();
    let steps = machine.steps(&Choices::default(), at(&host, &Keys::new()));
    let phases: Vec<Phase> = steps.iter().map(|step| step.phase).collect();
    assert!(phases.is_sorted());
    assert!(!phases.contains(&Phase::Install));
    let ids: BTreeSet<&String> = steps.iter().map(|step| &step.id).collect();
    assert_eq!(ids.len(), steps.len());
    // The conditions change nothing, whatever they find.
    let plan = Plan::build(&steps, &host, &Record::default());
    for step in plan.steps {
        assert!(step.phase != Phase::PreFlight || !matches!(step.probe, Probe::Needed(_)));
    }
}

/// The coordinator starts with what setup writes, in this build.
#[test]
fn the_service_reads_the_settings_that_setup_writes() {
    let entry = |name: &str| serde_json::json!({ "marketplace": name, "uid": 1001 });
    let machine = Machine {
        settings: vec![Setting::Cooperating(entry("cdaq"))],
        ..Machine::default()
    };
    let priorities = [Priority::NeverDisplace, Priority::OnDemandFirst];
    for priority in &priorities[..1 + usize::from(cfg!(feature = "priority"))] {
        let choices = Choices {
            priority: *priority,
            ..Choices::default()
        };
        for machine in [&machine, &Machine::default()] {
            let host = SimulatedHost::ready();
            let plan = Plan::build(
                &machine.steps(&choices, at(&host, &Keys::new())),
                &host,
                &Record::default(),
            );
            let text = plan.missing().find_map(|(_, change)| match change {
                Change::File { path, text, .. } if path.ends_with(".json") => Some(text.clone()),
                _ => None,
            });
            let text = text.expect("the settings");
            crate::service::check_settings(&text).unwrap_or_else(|why| panic!("{why}: {text}"));
        }
    }
}

#[test]
fn the_service_starts_what_the_plan_installs() {
    let unit = include_str!("../../packaging/hostmux.service");
    for line in [
        format!("ExecStart={PROGRAM} run"),
        "User=hostmux".to_owned(),
        "Group=hostmux".to_owned(),
        "SupplementaryGroups=docker".to_owned(),
    ] {
        assert!(unit.lines().any(|it| it == line), "{line}");
    }
}

#[test]
fn the_credit_is_the_notices() {
    let notice = include_str!("../../NOTICE");
    assert!(notice.lines().any(|line| line == FIRST_SCREEN_CREDIT));
}

/// A step of these phases that nobody looks at again could be undone without a word. Each is
/// looked at as setup leaves it, and as the coordinator's user reads it.
#[test]
fn every_step_that_marketplaces_need_is_looked_at_again() {
    let kit = Kit::of_this_build();
    let host = SimulatedHost::ready();
    let keys = Keys::new();
    let needs = |phase: Phase| matches!(phase, Phase::Coexist | Phase::Connect);
    for recipe in &kit.recipes {
        let name = recipe.marketplace().expect("a marketplace");
        let mut choices = Choices::default();
        choices.chosen.insert(name.to_owned(), Choice::default());
        let steps = recipe.steps(&choices, at(&host, &keys));
        let steps = steps.iter().filter(|step| needs(step.phase));
        let steps: BTreeSet<&str> = steps.map(|step| step.id.as_str()).collect();
        let kept: BTreeSet<&str> = recipe.kept().iter().map(|kept| kept.step).collect();
        assert_eq!(steps, kept, "{name}");
    }
    let machine = Machine {
        need_runtime: vec!["cdaq".to_owned()],
        ..Machine::default()
    };
    let steps = machine.steps(&Choices::default(), at(&host, &keys));
    let steps = steps.iter().filter(|step| needs(step.phase));
    let mut steps: BTreeSet<&str> = steps.map(|step| step.id.as_str()).collect();
    // The coordinator is what these are for: without them it does not run.
    // The coordinator writes its holds itself, and looks at them at each start.
    steps.retain(|step| {
        !matches!(
            *step,
            "machine-holds" | "machine-settings" | "machine-coordinator"
        )
    });
    let kept = super::machine::kept();
    assert_eq!(steps, kept.iter().map(|kept| kept.step).collect());
    // The coordinator is told of the runtime only for who needs it.
    let checks = machine.checks();
    assert_eq!(checks[0].step, "machine-runtime");
    assert_eq!(checks[0].marketplaces, ["cdaq"]);
    assert!(
        checks[1..]
            .iter()
            .all(|check| check.marketplaces.is_empty())
    );
    assert_eq!(Machine::default().checks().len(), checks.len() - 1);
}

/// What is wrong, what is right and what cannot be told are three things.
#[test]
fn a_look_again_tells_the_three_answers_apart() {
    let host = SimulatedHost::ready();
    let kept = super::machine::kept();
    let user = kept.iter().find(|it| it.step == "machine-user");
    let user = user.expect("the step");
    assert!(matches!(user.look(&host), Finding::Drifted(_)));
    host.break_down("/etc/passwd");
    assert!(matches!(user.look(&host), Finding::Unclear(_)));
}

/// What setup takes for a marketplace's machine is what the coordinator's settings have.
#[test]
fn a_recipe_and_the_settings_have_the_same_kind_of_machine() {
    let kit = Kit::of_this_build();
    for entry in &kit.marketplaces {
        let Some(recipe) = kit.recipe(&entry.name) else {
            continue;
        };
        let kind = crate::adapter::machine_kind(&entry.name);
        assert_eq!(recipe.machine_kind(), kind, "{}", entry.name);
    }
}
