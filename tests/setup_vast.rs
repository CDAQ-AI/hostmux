//! Setup, `verify` and `uninstall` with Vast's recipe, on the simulated machine and
//! before a double of Vast. Nothing here reaches a real machine or marketplace.

#![cfg(feature = "vast")]

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "../tools/vastdouble/mod.rs"]
#[allow(dead_code)]
mod vastdouble;

use std::sync::Arc;

use hostmux::Exit;
use hostmux::adapter::vast::{CALLS, LISTING_CALLS, Pace};
use hostmux::clock::ManualClock;
use hostmux::engine::simulated::{Fault, Item, SimulatedHost};
use hostmux::names::Class;
use hostmux::recipe::vast::{KEY_FILE, NUMBER_FILE, VastRecipe};
use hostmux::recipe::{Kit, list};
use serde_json::{Value, json};
use support::{Run, Typist, UNINSTALL, record, run_at};
use vastdouble::{KEY, MACHINE, SETUP_KEY, Server};

/// The end date of the answers, in Unix time.
const ENDS: u64 = 1_803_859_200;

/// Answers that connect Vast, with what is said of the listing.
fn answers(listing: &str) -> String {
    let values = match listing {
        "create" | "change" => "    commitments: { end_date: 2027-03-01, minimum_bid: 0.10 }\n",
        _ => "",
    };
    format!(
        "format: 1\nmarketplaces:\n  vast:\n    listing: {listing}\n{values}    keys:\n      \
         coordinator: {{ file: /keys/coordinator }}\n      setup: {{ file: /keys/setup }}\n\
         prices: {{ Simulated GPU: 0.42 }}\n\
         accept_risks: [vast-dedicated-machines, vast-reliability]\n"
    )
}

/// A machine that is on Vast, the marketplace, and a host with their keys.
struct Scene {
    host: SimulatedHost,
    vast: Server,
    clock: Arc<ManualClock>,
}

/// Every request that a test made is one that the document lists.
impl Drop for Scene {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for (method, path) in self.vast.log() {
            let parts: Vec<&str> = path.split('/').collect();
            let mut known = CALLS.iter().chain(LISTING_CALLS);
            let is_known = known.any(|(verb, pattern, _)| {
                let pattern: Vec<&str> = pattern.split('/').collect();
                let mut pairs = pattern.iter().zip(&parts);
                *verb == method
                    && pattern.len() == parts.len()
                    && pairs.all(|(one, two)| one == two || one.starts_with('{'))
            });
            assert!(is_known, "{method} {path}");
        }
    }
}

impl Scene {
    fn new() -> Self {
        let clock = Arc::new(ManualClock::default());
        let vast = Server::start(2, clock.clone());
        vast.list(false);
        let host = SimulatedHost::ready();
        host.change(|content| {
            let directory = Item::Directory(0o755, 0, 0);
            let path = "/var/lib/vastai_kaalia".to_owned();
            content.items.insert(path, directory);
        });
        host.put(NUMBER_FILE, &format!("{MACHINE}\n"));
        host.put("/keys/coordinator", KEY);
        host.put("/keys/setup", SETUP_KEY);
        host.change(|content| {
            for path in ["/keys/coordinator", "/keys/setup"] {
                if let Some(Item::File(file)) = content.items.get_mut(path) {
                    file.mode = 0o600;
                }
            }
        });
        Self { host, vast, clock }
    }

    fn answer(&self, listing: &str) -> &Self {
        self.host.put("/answers", &answers(listing));
        self
    }

    /// The kit as a new process has it.
    fn kit(&self) -> Kit {
        let text = include_str!("../marketplaces.yaml");
        let recipe = VastRecipe::new(&self.vast.address(), self.clock.clone(), Pace::default());
        let mut kit = Kit::new(
            list::read(text).expect("the list"),
            |_| true,
            vec![Box::new(recipe)],
        );
        // Every build asks the same questions here.
        kit.can_displace = false;
        kit
    }

    fn run(&self, args: &[&str]) -> Run {
        run_at(
            &self.clock,
            &self.host,
            &self.kit(),
            args,
            Typist::default(),
            true,
        )
    }

    fn setup(&self) -> Run {
        self.run(support::SETUP)
    }

    #[track_caller]
    fn is_set_up(&self, listing: &str) -> Run {
        let run = self.answer(listing).setup();
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        run
    }

    fn typing(&self, args: &[&str], lines: &[&str], keys: &[&str]) -> Run {
        let person = Typist {
            is_there: true,
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            unseen: keys.iter().map(|line| (*line).to_owned()).collect(),
            meanwhile: None,
        };
        run_at(&self.clock, &self.host, &self.kit(), args, person, true)
    }

    fn verify(&self) -> (Exit, Value) {
        let run = self.run(&["verify", "--json"]);
        let answer = serde_json::from_str(&run.out).expect("JSON alone");
        (run.exit, answer)
    }

    /// No key is in anything that was printed, or anywhere but in its own file.
    #[track_caller]
    fn keeps_keys(&self, run: &Run) {
        let text = run.text();
        for key in [KEY, SETUP_KEY] {
            assert!(!text.contains(key), "{text}");
        }
        for (path, item) in &self.host.content().items {
            let holds = |key: &str| format!("{item:?}").contains(&format!("{:?}", key.as_bytes()));
            let bytes = |key: &str| {
                let debug = format!("{:?}", key.as_bytes());
                debug.trim_matches(['[', ']']).to_owned()
            };
            let debug = format!("{item:?}");
            assert!(
                !holds(SETUP_KEY) && !debug.contains(&bytes(SETUP_KEY)) || path == "/keys/setup",
                "{path}"
            );
            assert!(
                !debug.contains(&bytes(KEY)) || path == "/keys/coordinator" || path == KEY_FILE,
                "{path}"
            );
        }
    }
}

const DRY: &[&str] = &["setup", "--answers", "/answers", "--dry-run"];

fn listed() -> Value {
    json!({ "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": 1_790_000_000 })
}

#[test]
fn the_key_is_connected_and_the_coordinator_is_told() {
    let scene = Scene::new();
    let run = scene.is_set_up("later");
    let settings = scene
        .host
        .text("/etc/hostmux/coordinator.json")
        .expect("settings");
    let settings: Value = serde_json::from_str(&settings).expect("JSON");
    assert_eq!(
        settings["watched"],
        json!([{ "marketplace": "vast", "machine": MACHINE, "key_file": KEY_FILE }])
    );
    assert_eq!(scene.host.text(KEY_FILE).expect("the key").trim(), KEY);
    scene.keeps_keys(&run);
    run.says("Vast does not list this machine");
    // Nothing that needs a runtime is connected.
    assert!(!run.text().contains("nvidia-ctk"), "{}", run.text());
    assert!(scene.vast.listings().is_empty());
    // Nothing is left to do, and the key that is there is looked at again.
    let before = scene.host.content();
    let again = scene.setup();
    assert_eq!(again.exit, Exit::Ok, "{}", again.text());
    assert!(before == scene.host.content());
}

#[test]
fn a_key_that_is_not_right_is_refused_before_anything_changes() {
    type Case = (&'static str, fn(&Scene), Exit, &'static str);
    let cases: [Case; 8] = [
        (
            "it can list",
            |scene| {
                let mut all = hostmux::adapter::vast::PERMISSIONS.to_vec();
                all.push("machine_write");
                scene.vast.set_key(KEY, &all);
            },
            Exit::Attention,
            "can list, unlist and price machines",
        ),
        (
            "it cannot block",
            |scene| {
                scene
                    .vast
                    .set_key(KEY, &["machine_read", "instance_read", "misc"])
            },
            Exit::Attention,
            "instance_write",
        ),
        (
            "it cannot read",
            |scene| {
                scene
                    .vast
                    .set_key(KEY, &["instance_read", "instance_write", "misc"])
            },
            Exit::Attention,
            "machine_read",
        ),
        (
            "it was revoked",
            |scene| scene.vast.revoke(KEY),
            Exit::Attention,
            "Vast",
        ),
        (
            "Vast does not say what it can do",
            |scene| {
                scene
                    .vast
                    .fault(|it| it.nothing_answer = Some((500, "later")))
            },
            Exit::Failed,
            "did not say",
        ),
        (
            "nobody answers",
            |scene| scene.vast.fault(|it| it.status = Some(503)),
            Exit::Failed,
            "Vast",
        ),
        (
            "another machine",
            |scene| {
                scene
                    .vast
                    .fault(|it| it.machine = Some(json!({ "num_gpus": 5 })))
            },
            Exit::Attention,
            "Vast counts 5 GPUs",
        ),
        (
            "there is no such machine for this account",
            |scene| scene.host.put(NUMBER_FILE, "999"),
            Exit::Failed,
            "999",
        ),
    ];
    for (name, spoil, exit, says) in cases {
        let scene = Scene::new();
        spoil(scene.answer("later"));
        let before = scene.host.content();
        let run = scene.setup();
        assert_eq!(run.exit, exit, "{name}: {}", run.text());
        assert!(run.text().contains(says), "{name}: {}", run.text());
        assert!(before == scene.host.content(), "{name}");
        scene.keeps_keys(&run);
    }
}

#[test]
fn the_machines_number_is_the_softwares_or_the_hosts() {
    let scene = Scene::new();
    scene.answer("later");
    let with = |number: &str| {
        answers("later").replace("    keys:", &format!("    machine: {number}\n    keys:"))
    };
    scene.host.put("/answers", &with("4200"));
    let run = scene.run(DRY);
    assert_eq!(run.exit, Exit::Attention);
    run.says("Vast's software here says 4100");
    // Software that keeps no number leaves the question to the host.
    scene
        .host
        .change(|content| drop(content.items.remove(NUMBER_FILE)));
    scene.answer("later");
    let run = scene.run(DRY);
    assert_eq!(run.exit, Exit::Attention);
    run.says("marketplaces.vast.machine");
    scene.host.put("/answers", &with("4100"));
    assert_eq!(scene.run(DRY).exit, Exit::Ok);
    scene.host.put("/answers", &with("0"));
    assert_eq!(scene.run(DRY).exit, Exit::Failed);
    // A file that cannot be understood is no number.
    scene.host.put(NUMBER_FILE, "41 00");
    scene.host.put("/answers", &with("4100"));
    assert_eq!(scene.run(DRY).exit, Exit::Failed);
}

#[test]
fn what_the_coordinator_watches_is_not_changed_under_its_blocks() {
    let scene = Scene::new();
    scene.is_set_up("later");
    // Another machine's number, or no Vast at all.
    scene.host.put(NUMBER_FILE, "4200");
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Attention);
    run.says("Run `hostmux uninstall` first");
    scene.host.put("/answers", "format: 1\nmarketplaces: {}\n");
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("Run `hostmux uninstall` first");
}

#[test]
fn verify_says_what_a_renter_can_do_and_whose_move_it_is() {
    let scene = Scene::new();
    let (exit, answer) = scene.verify();
    assert_eq!(exit, Exit::Attention);
    assert_eq!(answer["marketplaces"], json!([]));
    scene.is_set_up("later");
    let calls = scene.vast.log().len();
    let vast = |answer: &Value| answer["marketplaces"][0].clone();
    let who = |answer: &Value| vast(answer)["waits"][0]["who"].clone();

    let (exit, answer) = scene.verify();
    assert_eq!((exit, who(&answer)), (Exit::Attention, json!("you")));
    assert_eq!(vast(&answer)["listed"], false);

    scene
        .vast
        .list_with(json!({ "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": ENDS }));
    let (exit, answer) = scene.verify();
    assert_eq!(exit, Exit::Ok, "{answer}");
    assert_eq!(vast(&answer)["terms"][0]["value"], 0.5);
    let notes = vast(&answer)["notes"].to_string();
    assert!(
        notes.contains("$2 an hour for its offer of 2 of the GPUs"),
        "{notes}"
    );

    // An offer that is not there yet is Vast's to make.
    scene.vast.fault(|it| it.hides_offers = true);
    let (exit, answer) = scene.verify();
    assert_eq!((exit, who(&answer)), (Exit::Attention, json!("Vast")));
    scene.vast.fault(|it| it.hides_offers = false);

    // Renters who have all of it are what the listing is for.
    let renters = [0, 1].map(|slot| scene.vast.rent(slot, Class::OnDemand).expect("a GPU"));
    let (exit, answer) = scene.verify();
    assert_eq!(exit, Exit::Ok, "{answer}");
    assert!(
        vast(&answer)["says"]
            .to_string()
            .contains("until one is free")
    );
    renters.iter().for_each(|id| scene.vast.end(*id));

    let error = json!({ "error_description": "no GPU was found" });
    scene.vast.fault(|it| it.machine = Some(error));
    let (exit, answer) = scene.verify();
    assert_eq!((exit, who(&answer)), (Exit::Attention, json!("you")));
    assert!(answer.to_string().contains("no GPU was found"));

    let over = json!({ "end_date": 1_600_000_000 });
    scene.vast.fault(|it| it.machine = Some(over));
    let (exit, answer) = scene.verify();
    assert_eq!((exit, who(&answer)), (Exit::Attention, json!("you")));
    // A field that Vast does not send is not made up.
    scene
        .vast
        .fault(|it| it.machine = Some(json!({ "listed": null })));
    let (exit, answer) = scene.verify();
    assert_eq!((exit, &answer["status"]), (Exit::Failed, &json!("failed")));
    scene.vast.fault(|it| it.machine = None);

    scene.vast.fault(|it| it.status = Some(503));
    assert_eq!(scene.verify().0, Exit::Failed);
    scene.vast.fault(|it| it.status = None);
    scene.vast.revoke(KEY);
    let (exit, answer) = scene.verify();
    assert_eq!((exit, who(&answer)), (Exit::Attention, json!("you")));

    // It only reads.
    let log = scene.vast.log().split_off(calls);
    let changes = |(method, path): &&(String, String)| {
        method != "GET" && !(method == "POST" && path.contains("bundles"))
    };
    assert_eq!(log.iter().filter(changes).count(), 0, "{log:?}");
}

#[test]
fn verify_tells_that_the_coordinator_does_not_run() {
    let scene = Scene::new();
    scene.vast.list_with(listed());
    scene.is_set_up("keep");
    scene.host.change(|content| {
        content
            .services
            .get_mut("hostmux")
            .expect("the service")
            .is_active = false;
    });
    let (exit, answer) = scene.verify();
    assert_eq!(exit, Exit::Attention);
    assert_eq!(answer["coordinator_runs"], false);
    assert_eq!(answer["marketplaces"][0]["state"], "ready");
}

#[test]
fn a_build_without_the_adapter_says_that_it_cannot_ask() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let list = list::read(include_str!("../marketplaces.yaml")).expect("the list");
    let kit = Kit::new(list, |_| true, Vec::new());
    let run = |args: &[&str]| {
        run_at(
            &scene.clock,
            &scene.host,
            &kit,
            args,
            Typist::default(),
            true,
        )
    };
    assert_eq!(run(&["verify"]).exit, Exit::NotBuilt);
    let gone = run(UNINSTALL);
    assert_eq!(gone.exit, Exit::Attention);
    gone.says("This build cannot ask Vast");
}

#[test]
fn an_uninstall_names_the_blocks_that_stay_and_destroys_none() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let label = format!("hostmux-{MACHINE}");
    let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
    let own = scene.vast.rent_to_host(MACHINE, &[1], Some("my own work"));
    let dry = scene.run(&["uninstall", "--dry-run"]);
    dry.says(&format!("your instances {block},"));
    dry.says("removes its blocks by itself");
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says(&format!("your instances {block},"));
    assert!(!run.text().contains(&own.to_string()), "{}", run.text());
    run.says("hostmux is uninstalled");
    assert_eq!(scene.vast.own(MACHINE).len(), 2);
    assert!(record(&scene.host).is_empty());
    assert_eq!(scene.host.text(KEY_FILE), None);
}

/// One that the coordinator asked for last shows only after a while.
#[test]
fn an_uninstall_waits_for_a_block_that_does_not_show_yet() {
    let scene = Scene::new();
    scene.is_set_up("later");
    scene
        .vast
        .fault(|it| it.list_lag = std::time::Duration::from_secs(5));
    let label = format!("hostmux-{MACHINE}");
    let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says(&format!("your instances {block},"));
}

#[test]
fn an_uninstall_says_that_it_cannot_tell_and_still_goes() {
    let scene = Scene::new();
    scene.is_set_up("later");
    scene.vast.revoke(KEY);
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("cannot be told");
    run.says("hostmux is uninstalled");
    let scene = Scene::new();
    scene.is_set_up("later");
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
}

/// Wherever an uninstall stops, the next one still names the block, or it had been
/// named by then.
#[test]
fn a_stopped_uninstall_does_not_lose_a_block() {
    for fault in [Fault::EndsBefore, Fault::EndsWithin, Fault::EndsAfter] {
        for call in 0.. {
            let scene = Scene::new();
            scene.is_set_up("later");
            let label = format!("hostmux-{MACHINE}");
            let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
            scene.host.set_fault(call, fault);
            let first = scene.run(UNINSTALL);
            if !scene.host.has_ended() {
                assert!(call > 5);
                break;
            }
            scene.host.restart();
            let second = scene.run(UNINSTALL);
            // It was told after the coordinator had stopped, and not only before.
            let named = format!("your instances {block},");
            let is_told = [&first, &second].iter().any(|run| {
                let text = run.text();
                let left = text.split_once("- Undoing ");
                left.is_some_and(|(_, left)| left.contains(&named))
            });
            assert!(
                is_told,
                "{fault:?} {call}: {} {}",
                first.text(),
                second.text()
            );
        }
    }
}

#[test]
fn a_person_is_asked_for_the_key_first_and_then_about_what_is_there() {
    let scene = Scene::new();
    scene.vast.list_with(listed());
    let lines = ["vast", "", "yes", "yes", "yes", "yes", "yes"];
    let run = scene.typing(&["setup"], &lines, &[KEY]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Vast lists this machine now, at $0.5 for a GPU-hour, with a minimum bid of $0.2");
    run.says("`keep` it as it is (press Enter)");
    assert!(scene.vast.listings().is_empty());
    scene.keeps_keys(&run);
    // A key that is no good ends it.
    let scene = Scene::new();
    let run = scene.typing(&["setup"], &["vast"], &["not-a-key"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
}

#[test]
fn a_program_is_never_asked_for_a_key() {
    let scene = Scene::new();
    let text = answers("later").replace("      coordinator: { file: /keys/coordinator }\n", "");
    scene.host.put("/answers", &text);
    for args in [
        &["check", "--answers", "/answers", "--json"][..],
        &["setup", "--answers", "/answers", "--dry-run", "--json"],
    ] {
        let run = scene.typing(args, &[], &[KEY]);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("marketplaces.vast.keys.coordinator");
        serde_json::from_str::<Value>(&run.out).expect("JSON alone");
    }
}

/// Without the call that lists, the values are the host's to enter.
#[cfg(not(feature = "vast-listing"))]
#[test]
fn a_build_that_lists_nowhere_shows_the_values_and_where_they_go() {
    let scene = Scene::new();
    scene
        .host
        .change(|content| drop(content.items.remove("/keys/setup")));
    let run = scene.is_set_up("create");
    run.says("This build makes no listing on Vast. Enter these values yourself");
    run.says("price_gpu = 0.42");
    run.says(&format!("end_date = {ENDS}"));
    assert!(record(&scene.host).listings.is_empty());
    assert!(scene.vast.listings().is_empty());
    let json = scene.run(&["check", "--answers", "/answers", "--json"]);
    let json: Value = serde_json::from_str(&json.out).expect("JSON");
    assert_eq!(json["by_hand"][0]["terms"][0]["field"], "price_gpu");
}

#[cfg(feature = "vast-listing")]
mod listing {
    use std::time::Duration;

    use hostmux::engine::change::Change;
    use hostmux::engine::host::Look;

    use super::*;
    use crate::vastdouble::Listing;

    /// Everything that is sent for the answers.
    fn sent() -> Value {
        json!({
            "machine": MACHINE,
            "price_gpu": 0.42,
            "price_min_bid": 0.1,
            "end_date": ENDS,
            "price_disk": 0.1,
            "price_inetu": 0,
            "price_inetd": 0,
            "min_chunk": 1,
            "credit_discount_max": 0,
            "vol_size": 0,
        })
    }

    #[test]
    fn a_listing_is_made_with_the_values_of_the_plan_and_no_others() {
        let scene = Scene::new();
        let dry = scene.answer("create").run(DRY);
        assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
        for (field, value) in sent().as_object().expect("fields") {
            if field != "machine" {
                dry.says(&format!("{field} = {value}: "));
            }
        }
        assert!(scene.vast.listings().is_empty());
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        assert_eq!(scene.vast.listings(), [sent()]);
        run.says("Done. 6 changes of this machine");
        run.says("The key `setup` for Vast: hostmux needs it no more. Revoke it now");
        run.says("https://cloud.vast.ai/manage-keys/");
        run.says("A renter on Vast can rent 2 of its 2 GPUs now");
        scene.keeps_keys(&run);
        assert!(record(&scene.host).listings[0].created);
        // A second run finds it as it is wanted, without the setup key.
        scene
            .host
            .change(|content| drop(content.items.remove("/keys/setup")));
        let again = scene.setup();
        assert_eq!(again.exit, Exit::Ok, "{}", again.text());
        assert_eq!(scene.vast.listings().len(), 1);
        // An uninstall leaves it and says where it is ended.
        let gone = scene.run(UNINSTALL);
        assert_eq!(gone.exit, Exit::Ok, "{}", gone.text());
        gone.says("Vast");
        assert!(scene.vast.listing().is_some());
    }

    #[test]
    fn a_listing_that_is_there_changes_only_with_a_yes_that_names_it() {
        let scene = Scene::new();
        scene.vast.list_with(listed());
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("Vast lists this machine already, at $0.5");
        scene.is_set_up("keep");
        assert!(scene.vast.listings().is_empty());
        assert_eq!(scene.vast.listing(), Some(listed()));
        assert!(!record(&scene.host).listings[0].created);

        let dry = scene.answer("change").run(DRY);
        assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
        dry.says("price_gpu = 0.42, now 0.5");
        dry.says("end_date = 1803859200, now 1790000000: ");
        dry.says("price_disk = 0.1, and Vast does not show what it is now");
        dry.says("To extend the current rental contracts for all clients on a given machine");
        scene.vast.fault(|it| it.extended = Some(3));
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        run.says("extended 3 contracts");
        assert_eq!(scene.vast.listings(), [sent()]);

        // A person says a yes for it alone.
        let scene = Scene::new();
        scene.vast.list_with(listed());
        let lines = [
            "vast",
            "change",
            "2027-03-01",
            "0.10",
            "0.42",
            "yes",
            "yes",
            "yes",
            "no",
        ];
        let run = scene.typing(&["setup"], &lines, &[KEY, SETUP_KEY]);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("Replace the values of your listing on Vast, machine 4100?");
        assert!(scene.vast.listings().is_empty());
        run.says("Otherwise revoke it now");
    }

    #[test]
    fn what_has_no_listing_is_not_kept_or_changed() {
        for listing in ["keep", "change"] {
            let scene = Scene::new();
            let run = scene.answer(listing).setup();
            assert_eq!(run.exit, Exit::Attention, "{}", run.text());
            run.says("does not list this machine");
            assert!(scene.vast.listings().is_empty());
        }
    }

    #[test]
    fn a_setup_key_that_cannot_list_stops_before_anything_changes() {
        for (answer, exit) in [
            (None, Exit::Attention),
            (Some((500, "later")), Exit::Failed),
        ] {
            let scene = Scene::new();
            if answer.is_none() {
                scene.vast.set_key(SETUP_KEY, &["machine_read"]);
            }
            scene.vast.fault(|it| it.price_answer = answer);
            let before = scene.answer("create").host.content();
            let run = scene.setup();
            assert_eq!(run.exit, exit, "{}", run.text());
            assert!(before == scene.host.content());
            assert!(scene.vast.listings().is_empty());
        }
    }

    /// One request, whatever became of it, and never the word that it is done
    /// unless Vast shows it.
    #[test]
    fn an_answer_that_does_not_come_is_never_taken_for_one() {
        use Listing::{Lost, MadeAndLost, MadeAndVague, NotMade, Refused, SaysNo};
        for (what, is_done, stays) in [
            (Lost, false, true),
            (MadeAndLost, true, true),
            (MadeAndVague(500), true, true),
            (MadeAndVague(200), true, true),
            (MadeAndVague(408), true, true),
            (NotMade, false, true),
            (Refused(400), false, false),
            (Refused(403), false, false),
            (Refused(429), false, false),
            (Refused(500), false, true),
            (SaysNo, false, false),
        ] {
            let scene = Scene::new();
            scene.vast.fault(|it| it.listing = what);
            let run = scene.answer("create").setup();
            let text = run.text();
            assert_eq!(scene.vast.listings().len(), 1, "{what:?}");
            let expected = if is_done { Exit::Ok } else { Exit::Failed };
            assert_eq!(run.exit, expected, "{what:?}: {text}");
            assert!(
                is_done || text.contains("Otherwise revoke it now"),
                "{what:?}: {text}"
            );
            let known = record(&scene.host);
            let has_row = known
                .changes
                .iter()
                .any(|row| matches!(row.change, Change::Listing(_)));
            assert_eq!(has_row, is_done || stays, "{what:?}: {text}");
            assert_eq!(!known.listings.is_empty(), is_done, "{what:?}");
            // The machine itself is set up, and the next run ends the work.
            let next = scene.setup();
            assert_eq!(next.exit, Exit::Ok, "{what:?}: {}", next.text());
            let sent_again = usize::from(!is_done);
            assert_eq!(scene.vast.listings().len(), 1 + sent_again, "{what:?}");
        }
    }

    #[test]
    fn a_listing_that_shows_late_is_not_sent_twice() {
        let scene = Scene::new();
        scene
            .vast
            .fault(|it| it.listing_lag = Duration::from_secs(20));
        scene.is_set_up("create");
        assert_eq!(scene.vast.listings().len(), 1);
        // One that is later than the wait is found by the next run.
        let scene = Scene::new();
        scene
            .vast
            .fault(|it| it.listing_lag = Duration::from_secs(60));
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("is not sent again by itself");
        scene.clock.advance(Duration::from_secs(60));
        scene.is_set_up("create");
        assert_eq!(scene.vast.listings().len(), 1);
    }

    #[test]
    fn a_listing_that_somebody_else_made_meanwhile_is_left() {
        let scene = Scene::new();
        scene.answer("create");
        // The plan is read, and then the host lists it in the console.
        let mut person = Typist {
            is_there: true,
            lines: ["yes".to_owned()].into(),
            ..Typist::default()
        };
        let vast = Arc::new(scene);
        let other = vast.vast.machine();
        person.meanwhile = Some(Box::new(move || other.list_with(listed())));
        let args = ["setup", "--answers", "/answers"];
        let run = run_at(&vast.clock, &vast.host, &vast.kit(), &args, person, true);
        assert_ne!(run.exit, Exit::Ok, "{}", run.text());
        assert!(vast.vast.listings().is_empty());
        assert_eq!(vast.vast.listing(), Some(listed()));
    }

    /// Vast wants a pause between two requests of a kind, and the coordinator asks too.
    #[test]
    fn a_marketplace_that_wants_pauses_gets_them() {
        let scene = Scene::new();
        scene.vast.fault(|it| {
            it.interval = Duration::from_secs(3);
            it.names_interval = true;
        });
        scene.is_set_up("create");
        assert_eq!(scene.vast.listings().len(), 1);
        assert_eq!(scene.verify().0, Exit::Ok);
    }

    /// The coordinator would see the new offers only at its next look.
    #[test]
    fn no_listing_is_made_while_someone_has_a_gpu() {
        let scene = Scene::new();
        scene.is_set_up("later");
        support::hold(&scene.host);
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("a new listing would offer a GPU that someone has");
        assert!(scene.vast.listings().is_empty());
    }

    #[test]
    fn values_that_vast_does_not_show_are_not_taken_for_right() {
        let scene = Scene::new();
        scene.vast.list_with(listed());
        scene
            .vast
            .fault(|it| it.machine = Some(json!({ "end_date": null })));
        for listing in ["change", "create", "keep"] {
            let run = scene.answer(listing).setup();
            assert_eq!(run.exit, Exit::Failed, "{}", run.text());
            run.says("does not show all of its price");
        }
        assert!(scene.vast.listings().is_empty());
    }

    #[test]
    fn a_date_that_is_over_and_two_models_make_no_listing() {
        let scene = Scene::new();
        let text = answers("create").replace("2027-03-01", "2025-12-31");
        scene.host.put("/answers", &text);
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("is not in the future");
        let mut gpus = scene.host.gpus().expect("the GPUs");
        gpus[1].name = "Other GPU".to_owned();
        scene.host.set_gpus(gpus);
        let text = answers("create").replace("0.42 }", "0.42, Other GPU: 0.5 }");
        scene.host.put("/answers", &text);
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("GPUs of several models");
        assert!(scene.vast.listings().is_empty());
    }

    /// Wherever a run stops, nothing is sent twice for one listing that shows, and
    /// the next run ends the work.
    #[test]
    fn a_run_that_stops_anywhere_sends_no_second_listing() {
        // One that ends within a call is for tests/setup.rs: no listing has a middle.
        for fault in [Fault::EndsBefore, Fault::EndsAfter] {
            for call in 0.. {
                let scene = Scene::new();
                scene.answer("create").host.set_fault(call, fault);
                scene.setup();
                if !scene.host.has_ended() {
                    assert!(call > 10);
                    break;
                }
                scene.host.restart();
                let run = scene.setup();
                let when = format!("{fault:?} {call}: {}", run.text());
                assert_eq!(run.exit, Exit::Ok, "{when}");
                assert_eq!(scene.vast.listings().len(), 1, "{when}");
                assert_eq!(record(&scene.host).listings.len(), 1, "{when}");
            }
        }
    }
}
