//! Setup, `verify` and `uninstall` with Vast's recipe, on the simulated machine and
//! before a double of Vast. Nothing here reaches a real machine or marketplace.

#![cfg(feature = "vast")]

#[path = "support/browser.rs"]
#[allow(dead_code)]
mod browser;
#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
#[allow(dead_code)]
mod temp;
#[path = "../tools/vastdouble/mod.rs"]
#[allow(dead_code)]
mod vastdouble;

use std::sync::Arc;
use std::time::Duration;

use hostmux::Exit;
use hostmux::adapter::vast::{CALLS, LISTING_CALLS, Pace};
use hostmux::clock::{Clock, ManualClock};
use hostmux::coordinator::drift::Finding;
use hostmux::engine::change::Change;
use hostmux::engine::host::{Act, FileAt, Look};
use hostmux::engine::record::State;
use hostmux::engine::simulated::{Apt, Content, Fault, Item, SimulatedHost};
use hostmux::machine::long::Ended;
use hostmux::names::Class;
use hostmux::recipe::vast::{KEY_FILE, NUMBER_FILE, VastRecipe};
use hostmux::recipe::{Kit, list};
use hostmux::setup::page::{Form, Wizard};
use serde_json::{Value, json};
use support::{Run, Typist, UNINSTALL, record, run_at};
use vastdouble::{KEY, MACHINE, OTHER_MACHINE, SETUP_KEY, Server};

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
        // As in a release, which is made without Clore.ai and Lium.
        let mut kit = Kit::new(
            list::read(text).expect("the list"),
            |name| !["clore", "lium"].contains(&name),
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

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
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

impl Scene {
    fn page(&self) -> page::Page {
        let limits = page::limits();
        let clock = self.clock.clone();
        let page = page::Page::start_at(clock, &self.host, self.kit(), true, limits);
        page.open();
        page
    }
}

const VAST: &[(&str, &str)] = &[("of:vast", "yes")];

/// The list that a release has: what is ready and has no part in the build yet comes later, and
/// what a recipe wants said is said beside its name.
#[test]
fn the_page_offers_what_this_build_connects() {
    let scene = Scene::new();
    let page = scene.page();
    let list = page.get("/marketplaces");
    assert!(list.field("of:cdaq").is_none() && list.field("of:vast").is_some());
    let text = list.text();
    let later = text.split_once("Coming soon").expect("the others").1;
    assert!(later.contains("CDAQ") && !later.contains("Vast"), "{later}");
    assert!(
        later.contains("Clore.ai") && later.contains("Lium"),
        "{later}"
    );
    list.says("nobody can rent the others on Vast");
    // Why is said once, and each that comes later takes its name alone. So the page has as few
    // words with the real list.
    assert!(
        later.contains("This build cannot connect these yet"),
        "{later}"
    );
    assert!(!later.contains("made without"), "{later}");
    let main = list.body.split_once("<main").expect("the content").1;
    let main = format!("<main{}", main.split_once("</main>").expect("its end").0);
    let words = page::words(&main, false);
    let count = words.split_whitespace().count();
    assert!(count <= 70, "{count} words: {words}");
    // Its risks are there for whoever opens them.
    for id in ["fail verification", "reliability score"] {
        list.says(id);
    }
    assert_eq!(
        page.form("/marketplaces", &[("of:cdaq", "yes")]).status,
        422
    );
}

/// To look at the status asks Vast nothing. The way to a listing promises one only in a build that
/// makes one.
#[test]
fn the_page_shows_a_machine_on_vast_and_promises_what_this_build_does() {
    let scene = Scene::new();
    scene.vast.list_with(listed());
    scene.is_set_up("keep");
    let page = scene.page();
    let before = scene.vast.log().len();
    page.get("/status").says("Vast");
    page.get("/now");
    page.get("/add").says("It is connected.");
    let change = page.get("/change");
    assert_eq!(scene.vast.log().len(), before, "Vast was asked");
    let enter = "This build of hostmux makes no listing. It shows what to enter for one.";
    let is_said = change.whole_text().contains(enter);
    assert_eq!(is_said, !cfg!(feature = "vast-listing"));
    let does = change.whole_text().contains("Makes a listing");
    assert_eq!(does, cfg!(feature = "vast-listing"));
}

/// The coordinator does not answer or ends while nothing is missing. The page says so as the
/// command line does, before the yes and after it, and tells nobody to start one that systemd
/// starts.
#[test]
fn the_page_says_that_the_coordinator_is_between_two_starts() {
    let scene = Scene::new();
    scene.vast.list_with(listed());
    scene.is_set_up("keep");
    scene.host.set_coordinator(None);
    let page = scene.page();
    page.goes_on("/marketplaces", VAST, "/price");
    page.goes_on("/price", &[("listing:vast", "keep")], "/last");
    page.goes_on("/last", &[], "/review");
    let is_now = |content: &mut Content, is_active: bool| {
        let service = content.services.get_mut("hostmux").expect("the service");
        (service.is_active, service.is_changing) = (is_active, !is_active);
    };

    // It ends at any moment at which the plan is made.
    scene.host.before_read(usize::MAX, |_| {});
    page.get("/review");
    let mut was_told = false;
    for read in 0..scene.host.reads() {
        scene.host.restart();
        scene.host.change(|content| is_now(content, true));
        scene
            .host
            .before_read(read, move |content| is_now(content, false));
        let review = page.get("/review");
        let text = review.whole_text();
        assert!(!text.contains("systemctl start"), "{read}: {text}");
        if text.contains("systemd is starting it again by itself") {
            assert_eq!(review.headline(), "There is nothing to change");
            review.says("the coordinator does not run, so no GPU is protected");
            was_told = true;
        }
    }
    assert!(was_told);

    // It runs again and gives no answer yet, and that is still said once the run has ended.
    scene.host.restart();
    scene.host.change(|content| is_now(content, true));
    let says = "which settings the coordinator goes by cannot be told";
    page.get("/review").says(says);
    let run = scene.answer("keep").setup();
    assert_ne!(run.exit, Exit::Ok, "{}", run.text());
    run.says(says);
    let end = page.does_it();
    assert_eq!(
        end.headline(),
        "This machine is set up, and something is left to look at"
    );
    end.says(&says[1..]);
}

/// A build that cannot list says on no screen that it does. It shows what to enter, and what
/// Vast shows otherwise.
#[cfg(not(feature = "vast-listing"))]
#[test]
fn the_page_promises_no_listing_from_a_build_that_makes_none() {
    let values = |listing: &'static str| {
        [
            ("listing:vast", listing),
            ("commitment:vast:end_date", "2027-03-01"),
            ("commitment:vast:minimum_bid", "0.10"),
            ("price:0", "0.42"),
        ]
    };
    let scene = Scene::new();
    let page = scene.page();
    page.goes_on("/marketplaces", VAST, "/keys");
    page.goes_on("/keys", &[("key:vast:coordinator", KEY)], "/price");
    page.get("/price")
        .says("Show me what to enter for a listing");
    page.goes_on("/price", &values("create"), "/last");
    let review = page.goes_on("/last", &[], "/review");
    let enter = "This build makes no listing on Vast. Enter these values yourself";
    review.says(enter).says("price_gpu = 0.42");
    let end = page.does_it();
    end.says(enter).says("price_gpu = 0.42");
    let mut said = page.said();

    // The three main values are there, and one of the others is another.
    for (name, value, says) in OTHERS {
        let scene = Scene::new();
        let mut there =
            json!({ "price_gpu": 0.42, "price_min_bid": 0.1, "end_date": ENDS, "price_disk": 0.1 });
        there[name] = json!(value);
        let page = scene.page();
        page.goes_on("/marketplaces", VAST, "/keys");
        page.goes_on("/keys", &[("key:vast:coordinator", KEY)], "/price");
        page.goes_on("/price", &values("create"), "/last");
        page.goes_on("/last", &[], "/review");
        // It is there since the question was answered.
        scene.vast.list_with(there);
        let review = page.get("/review");
        assert_eq!(review.headline(), "This plan cannot be done yet");
        review.says(says);
        review.says("change sends nothing and lists your values, for you to enter");
        assert!(review.body.contains("href=\"/price\""));
        page.get("/price")
            .says("Show me what to change my listing to");
        let review = page.goes_on("/price", &values("change"), "/review");
        assert_eq!(review.headline(), "Read the plan, then say yes");
        review.says(enter);
        page.does_it().says(enter);
        assert!(scene.vast.listings().is_empty());
        said.push_str(&page.said());
    }
    for promise in [
        "Make a listing for me",
        "Give my listing new values",
        "gives it your values",
        "List this machine on",
        "Replace the values",
        "makes one",
    ] {
        assert!(!said.contains(promise), "{promise}");
    }
}

/// A value of each kind that is neither the price, the minimum bid nor the end date, as somebody
/// changed it in Vast's console, and how it is said.
const OTHERS: [(&str, f64, &str); 4] = [
    ("price_disk", 0.15, "price_disk = 0.15 and not 0.1"),
    ("price_inetu", 0.01, "price_inetu = 0.01 and not 0"),
    ("price_inetd", 0.0001, "price_inetd = 0.0001 and not 0"),
    (
        "credit_discount_max",
        0.4,
        "credit_discount_max = 0.4 and not 0",
    ),
];

/// Vast's word against a key is said where the key is typed, and the next one is taken.
#[test]
fn a_key_that_vast_refuses_is_said_at_its_field() {
    let scene = Scene::new();
    let page = scene.page();
    page.goes_on("/marketplaces", VAST, "/keys");
    let mut all = hostmux::adapter::vast::PERMISSIONS.to_vec();
    all.push("machine_write");
    scene.vast.set_key("a-key-that-does-too-much", &all);
    let wrong = [("key:vast:coordinator", "a-key-that-does-too-much")];
    let before = scene.host.content();
    let reply = page.form("/keys", &wrong);
    let review = match reply.status {
        422 => reply,
        // What only the plan sees is said there.
        _ => {
            page.goes_on("/price", &[("listing:vast", "later")], "/last");
            page.goes_on("/last", &[], "/review")
        }
    };
    review.says("can list, unlist and price machines");
    assert_eq!(page.post_to("/review", &[]).status, 403);
    page.form("/keys", &[("key:vast:coordinator", KEY)]);
    if page.get("/review").status != 200 {
        page.goes_on("/price", &[("listing:vast", "later")], "/last");
        page.goes_on("/last", &[], "/review");
    }
    assert_eq!(
        page.get("/review").headline(),
        "Read the plan, then say yes"
    );
    assert!(before == scene.host.content());

    // Nobody answers: that is no word against the key.
    scene.vast.fault(|it| it.status = Some(503));
    let reply = page.form("/keys", &[("key:vast:coordinator", KEY)]);
    let text = match reply.status {
        422 => reply.whole_text(),
        _ => page.get("/review").whole_text(),
    };
    assert!(!text.contains("say yes"), "{text}");
    scene.vast.fault(|it| it.status = None);
    page.form("/keys", &[]);
    let end = page.does_it();
    assert_eq!(
        end.headline(),
        "This machine is set up",
        "{}",
        end.whole_text()
    );
    end.says("Vast does not list this machine")
        .says("Your move");
    let said = page.said();
    assert!(!said.contains(KEY) && !said.contains("a-key-that-does-too-much"));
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
    // Another marketplace's kind of ID is as little a number of Vast's as 0 is.
    for other in ["0", "0a1b2c3d-0000-4000-8000-000000000001"] {
        scene.host.put("/answers", &with(other));
        let run = scene.run(DRY);
        assert_eq!(run.exit, Exit::Failed);
        run.says("`machine` is the marketplace's number for this machine, above 0");
    }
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
        notes.contains("$2.00 an hour for its offer of 2 of the GPUs"),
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

/// Without the key's file, or without what the settings say of Vast, the host is told what to do,
/// and that leads on.
#[test]
fn verify_says_what_to_do_if_vast_cannot_be_asked() {
    type Case = (fn(&mut Content), &'static str, &'static str, fn(&Scene));
    let cases: [Case; 2] = [
        (
            |content| drop(content.items.remove(KEY_FILE)),
            "the file with the coordinator's key is not there",
            "Run `hostmux setup` again, with the key",
            sets_up_again,
        ),
        (
            |content| replace(content, SETTINGS, "\"key_file\"", "\"no_file\""),
            "the coordinator's settings do not give Vast's number",
            "move the file away first",
            moves_the_settings_away,
        ),
    ];
    for (breaks, why, next, leads_on) in cases {
        let scene = Scene::new();
        scene.is_set_up("later");
        scene.host.change(breaks);
        let (exit, answer) = scene.verify();
        assert_eq!(exit, Exit::Attention, "{answer}");
        let wait = &answer["marketplaces"][0]["waits"][0];
        assert_eq!(wait["who"], "you", "{answer}");
        let what = wait["what"].as_str().expect("what it waits for");
        assert!(what.contains(why) && what.contains(next), "{what}");
        leads_on(&scene);
        let (_, answer) = scene.verify();
        assert!(!answer.to_string().contains(why), "{answer}");
    }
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
    scene.vast.fault(|it| it.list_lag = Duration::from_secs(5));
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

/// Who takes Vast away is told to look for blocks there, and not to connect it again.
#[test]
fn an_uninstall_without_the_key_sends_nobody_back_to_setup() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let host = &scene.host;
    host.change(|content| drop(content.items.remove(KEY_FILE)));
    for args in [&["uninstall", "--dry-run"][..], UNINSTALL] {
        let run = scene.run(args);
        run.says("the file with the coordinator's key is not there. Look for instances of yours");
        assert!(!run.text().contains("with the key"), "{}", run.text());
    }
}

#[test]
fn a_remove_without_the_key_sends_nobody_back_to_setup() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let host = &scene.host;
    host.change(|content| drop(content.items.remove(KEY_FILE)));
    for args in [
        &["remove", "vast", "--dry-run"][..],
        &["remove", "vast", "--yes"],
    ] {
        let run = scene.run(args);
        run.says("cannot be told: the file with the coordinator's key is not there");
        assert!(!run.text().contains("with the key"), "{}", run.text());
    }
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
            let known = record(&scene.host);
            if scene.host.text(SETTINGS).is_none() && !known.changes.is_empty() {
                // It is written down before anything goes that it takes to look.
                assert!(known.elsewhere.is_some(), "{fault:?} {call}");
            }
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
    let lines = ["vast", "", "", "yes", "yes", "yes", "yes"];
    let run = scene.typing(&["setup"], &lines, &[KEY]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Vast lists this machine now, at $0.50 for a GPU-hour, with a minimum bid of $0.20");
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

/// A listing as a host makes it in Vast's console: without an end date it stays open,
/// and one whose end has passed is still listed.
fn odd_listings() -> [(Value, &'static str); 4] {
    [
        (
            json!({ "price_gpu": 0.5, "price_min_bid": 0.2 }),
            "end date not shown by Vast",
        ),
        (
            json!({ "price_gpu": 0.5, "end_date": ENDS }),
            "minimum bid not shown by Vast",
        ),
        (json!({}), "price not shown by Vast"),
        (
            json!({ "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": 1_600_000_000 }),
            "until 2020-09-13T12:26:40Z",
        ),
    ]
}

#[test]
fn a_listing_that_lacks_a_value_or_has_ended_can_be_kept() {
    for (terms, says) in odd_listings() {
        let scene = Scene::new();
        scene.vast.list_with(terms.clone());
        scene.is_set_up("keep");
        assert_eq!(scene.vast.listing(), Some(terms.clone()));
        let scene = Scene::new();
        scene.vast.list_with(terms.clone());
        let lines = ["vast", "", "", "yes", "yes", "yes"];
        let run = scene.typing(&["setup"], &lines, &[KEY]);
        assert_eq!(run.exit, Exit::Ok, "{terms}: {}", run.text());
        run.says(says);
        let (_, answer) = scene.verify();
        let is_open = answer.to_string().contains("shows no end date");
        assert_eq!(is_open, terms.get("end_date").is_none(), "{answer}");
        let lacks_bid = answer.to_string().contains("Not shown by Vast: the least");
        assert_eq!(lacks_bid, terms.get("price_min_bid").is_none(), "{answer}");
        assert!(scene.vast.listings().is_empty());
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Attention, "{terms}: {}", run.text());
        run.says("lists this machine already");
    }
}

/// Its settings would leave Vast out, and its blocks would stay.
#[test]
fn a_build_without_vast_does_not_drop_it_from_a_coordinator_that_watches_it() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let before = scene.host.content();
    let list = list::read(include_str!("../marketplaces.yaml")).expect("the list");
    let mut kit = Kit::new(list, |name| name != "vast", Vec::new());
    kit.can_displace = false;
    scene.host.put("/answers", "format: 1\nmarketplaces: {}\n");
    let before = {
        let mut before = before;
        let answers = scene.host.content().items.remove("/answers");
        before
            .items
            .insert("/answers".to_owned(), answers.expect("the answers"));
        before
    };
    let run = |args| {
        run_at(
            &scene.clock,
            &scene.host,
            &kit,
            args,
            Typist::default(),
            true,
        )
    };
    let run = run(support::SETUP);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("the coordinator watches Vast, and this build of hostmux was made without it");
    assert!(before == scene.host.content());
}

#[test]
fn only_a_key_that_is_no_good_is_to_be_removed() {
    let advice = "Then remove /etc/hostmux/vast.key";
    // A GPU has gone from the driver, which is nothing against the key.
    let scene = Scene::new();
    scene.is_set_up("later");
    let mut gpus = scene.host.gpus().expect("the GPUs");
    gpus.pop();
    scene.host.set_gpus(gpus);
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    assert!(!run.text().contains(advice), "{}", run.text());
    // Vast wants a longer pause than there is time for.
    let scene = Scene::new();
    scene.is_set_up("later");
    scene.vast.fault(|it| {
        it.interval = Duration::from_secs(600);
        it.names_interval = true;
        it.only = Some("destroy");
    });
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("Vast wants a longer pause");
    assert!(!run.text().contains(advice), "{}", run.text());
    // It was revoked, or can do too much.
    for spoil in [
        |scene: &Scene| scene.vast.revoke(KEY),
        |scene: &Scene| {
            let mut all = hostmux::adapter::vast::PERMISSIONS.to_vec();
            all.push("machine_write");
            scene.vast.set_key(KEY, &all);
        },
    ] {
        let scene = Scene::new();
        scene.is_set_up("later");
        spoil(&scene);
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says(advice);
    }
}

#[test]
fn a_key_that_vast_says_nothing_clear_about_is_not_taken() {
    for answer in [(500, "later"), (200, "ok"), (404, "gone"), (422, "other")] {
        let scene = Scene::new();
        let mut all = hostmux::adapter::vast::PERMISSIONS.to_vec();
        all.push("machine_write");
        scene.vast.set_key(KEY, &all);
        scene.vast.fault(|it| it.price_answer = Some(answer));
        let run = scene.answer("later").setup();
        assert_eq!(run.exit, Exit::Failed, "{answer:?}: {}", run.text());
        assert_eq!(scene.host.text(KEY_FILE), None, "{answer:?}");
    }
}

/// Vast has moved the address of a question about the key. No other key helps.
#[test]
fn an_address_that_vast_moved_is_not_blamed_on_the_key() {
    let scene = Scene::new();
    scene.vast.fault(|it| it.nothing_answer = Some((301, "")));
    let run = scene.answer("later").setup();
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("That needs a newer version of hostmux");
    assert!(!run.text().contains("make another key"), "{}", run.text());
    assert_eq!(scene.host.text(KEY_FILE), None);
}

#[test]
fn a_key_file_that_is_not_as_setup_wrote_it_is_not_used() {
    let scene = Scene::new();
    scene.host.put(KEY_FILE, "somebody-elses-key-000000");
    let run = scene.answer("later").setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("setup did not write it");
    let scene = Scene::new();
    scene.is_set_up("later");
    set_mode(&scene.host, KEY_FILE, 0o644);
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("is not as setup wrote it");
}

fn set_mode(host: &SimulatedHost, path: &str, mode: u32) {
    let path = path.to_owned();
    host.change(move |content| match content.items.get_mut(&path) {
        Some(Item::File(file)) => file.mode = mode,
        other => panic!("{path}: {other:?}"),
    });
}

/// The coordinator reads its key only when it starts.
#[test]
fn a_new_key_starts_the_coordinator_again() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let before = scene.host.calls().len();
    scene
        .host
        .change(|content| drop(content.items.remove(KEY_FILE)));
    scene.is_set_up("later");
    let calls = scene.host.calls().split_off(before);
    assert!(
        calls.iter().any(|call| call.contains("Coordinator")),
        "{calls:?}"
    );
}

/// A key is known by its owner's number, so the owner goes after it, also if they were
/// made after it.
#[test]
fn a_user_who_is_made_after_the_key_goes_after_it_too() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let users = |scene: &Scene| scene.host.text("/etc/passwd").expect("the users");
    // One who was there before, whom the record does not have.
    let row = users(&scene);
    let row = row
        .lines()
        .find(|line| line.starts_with("hostmux:"))
        .expect("the user")
        .to_owned();
    let group = scene.host.text("/etc/group").expect("the groups");
    let group = group
        .lines()
        .find(|line| line.starts_with("hostmux:"))
        .expect("the group")
        .to_owned();
    let scene = Scene::new();
    let (without, groups) = (
        users(&scene),
        scene.host.text("/etc/group").expect("the groups"),
    );
    scene.host.put("/etc/passwd", &format!("{without}{row}\n"));
    scene.host.put("/etc/group", &format!("{groups}{group}\n"));
    scene.is_set_up("later");
    scene.host.put("/etc/passwd", &without);
    scene.host.put("/etc/group", &groups);
    scene
        .host
        .change(|content| drop(content.items.remove(KEY_FILE)));
    scene.is_set_up("later");
    let changes = record(&scene.host).changes;
    let at = |is_it: fn(&Change) -> bool| changes.iter().position(|row| is_it(&row.change));
    let user = at(|change| matches!(change, Change::User { .. }));
    let key = at(|change| matches!(change, Change::Key { .. }));
    assert!(user.is_some() && user < key, "{changes:?}");
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
}

#[test]
fn verify_says_what_the_hosts_own_work_and_missing_gpus_do() {
    let scene = Scene::new();
    scene
        .vast
        .list_with(json!({ "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": ENDS }));
    scene.is_set_up("keep");
    let own = scene.vast.rent_to_host(MACHINE, &[0, 1], Some("my own"));
    let (exit, answer) = scene.verify();
    let vast = &answer["marketplaces"][0];
    assert_eq!(exit, Exit::Attention, "{answer}");
    assert_eq!(vast["waits"][0]["who"], "you", "{answer}");
    assert!(
        vast["notes"]
            .to_string()
            .contains(&format!("instances {own} are"))
    );
    // With one of the two GPUs idle and not on offer, the move is Vast's.
    scene.vast.end(own);
    scene.clock.advance(vastdouble::LIST_LAG);
    scene.vast.rent_to_host(MACHINE, &[0], Some("my own"));
    scene.vast.fault(|it| it.hides_offers = true);
    let (_, answer) = scene.verify();
    assert_eq!(answer["marketplaces"][0]["waits"][0]["who"], "Vast");
    // One that has stopped has none.
    let scene = Scene::new();
    scene
        .vast
        .list_with(json!({ "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": ENDS }));
    scene.is_set_up("keep");
    let own = scene.vast.rent_to_host(MACHINE, &[0, 1], Some("my own"));
    scene.vast.stop(own);
    scene.vast.fault(|it| it.hides_offers = true);
    let (_, answer) = scene.verify();
    assert_eq!(answer["marketplaces"][0]["waits"][0]["who"], "Vast");
    scene.vast.fault(|it| it.hides_offers = false);

    for count in [0, 1, 3] {
        let machine = json!({ "num_gpus": count });
        scene.vast.fault(|it| it.machine = Some(machine));
        let (exit, answer) = scene.verify();
        assert_eq!(exit, Exit::Attention, "{answer}");
        let what = format!("Vast counts {count} GPUs on this machine, and the driver here 2");
        assert!(answer.to_string().contains(&what), "{answer}");
    }
}

/// Only an offer of this machine that Vast calls rentable is one.
#[test]
fn verify_counts_no_other_offer() {
    let scene = Scene::new();
    scene
        .vast
        .list_with(json!({ "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": ENDS }));
    scene.is_set_up("keep");
    scene
        .vast
        .fault(|it| it.offer = Some(json!({ "rentable": null })));
    assert_eq!(scene.verify().0, Exit::Attention);
    scene.vast.fault(|it| {
        it.offer = None;
        it.shows_all_offers = true;
    });
    scene
        .vast
        .rent_all(&[0, 1], Class::OnDemand)
        .expect("the GPUs");
    let (_, answer) = scene.verify();
    assert!(answer.to_string().contains("until one is free"), "{answer}");
}

/// One value that is not understood hides no other, and an error least of all.
#[test]
fn a_field_of_another_type_does_not_hide_the_rest() {
    let scene = Scene::new();
    scene.vast.list_with(listed());
    let odd = json!({
        "end_date": "soon",
        "error_description": { "code": 7 },
        "listed_gpu_cost": 0.899_999_999_999_999_9,
    });
    scene.vast.fault(|it| it.machine = Some(odd));
    let run = scene.typing(&["setup"], &["vast"], &[KEY]);
    run.says("at $0.90 for a GPU-hour, with a minimum bid of $0.20, end date not shown by Vast");
    scene.is_set_up("keep");
    let (exit, answer) = scene.verify();
    assert_eq!(exit, Exit::Attention, "{answer}");
    assert_eq!(answer["marketplaces"][0]["terms"][0]["value"], 0.9);
    assert!(answer.to_string().contains("code"), "{answer}");
}

/// Vast's words can hold any key of the run, also where they are cut off.
#[test]
fn no_key_of_the_run_is_in_vasts_words() {
    let scene = Scene::new();
    scene.vast.list(true);
    // A build that lists nowhere does not read the other key, so it knows only one.
    let known = match cfg!(feature = "vast-listing") {
        true => format!("{SETUP_KEY} {KEY}"),
        false => format!("{KEY} {KEY}"),
    };
    let words = format!("{}{known}", "x".repeat(190));
    let machine = json!({ "error_description": words, "verification": known });
    scene.vast.fault(|it| it.machine = Some(machine));
    let run = scene.answer("change").setup();
    scene.keeps_keys(&run);
    for key in [KEY, SETUP_KEY] {
        assert!(!run.text().contains(&key[..8]), "{}", run.text());
    }
    run.says("<key> <key>");
}

#[test]
fn a_key_that_others_could_read_is_to_be_revoked() {
    let scene = Scene::new();
    set_mode(&scene.host, "/keys/coordinator", 0o644);
    let run = scene.answer("later").setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("others can read it, and may have. Revoke this key");
}

/// The key goes to one address, wherever that points.
#[test]
fn a_redirect_is_not_followed() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listen = || TcpListener::bind("127.0.0.1:0").expect("a free port");
    let (first, other) = (listen(), listen());
    let address = format!("http://{}", first.local_addr().expect("an address"));
    let place = other.local_addr().expect("an address");
    let heard = Arc::new(AtomicUsize::new(0));
    let hears = heard.clone();
    let hears = move || {
        for _ in other.incoming() {
            hears.fetch_add(1, Ordering::SeqCst);
        }
    };
    let leads_on = move || {
        for stream in first.incoming() {
            let mut stream = stream.expect("a connection");
            let _ = stream.read(&mut [0; 4096]);
            let answer = format!(
                "HTTP/1.1 307 T\r\nLocation: http://{place}/x\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            );
            let _ = stream.write_all(answer.as_bytes());
        }
    };
    hostmux::threads::start("test", hears).expect("a thread");
    hostmux::threads::start("test", leads_on).expect("a thread");
    let scene = Scene::new();
    let list = list::read(include_str!("../marketplaces.yaml")).expect("the list");
    let recipe = VastRecipe::new(&address, scene.clock.clone(), Pace::default());
    let mut kit = Kit::new(list, |_| true, vec![Box::new(recipe)]);
    kit.can_displace = false;
    scene.answer("later");
    let run = run_at(
        &scene.clock,
        &scene.host,
        &kit,
        support::SETUP,
        Typist::default(),
        true,
    );
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("307");
    assert_eq!(heard.load(Ordering::SeqCst), 0);
}

#[test]
fn an_uninstall_without_the_settings_looks_by_the_record_and_is_not_sure() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let label = format!("hostmux-{MACHINE}");
    let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
    scene
        .host
        .change(|content| drop(content.items.remove(SETTINGS)));
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("cannot be told for sure");
    run.says(&format!("your instances {block},"));
    // One that shows only after an earlier run had looked is not lost behind that.
    let scene = Scene::new();
    scene.is_set_up("later");
    let mut known = record(&scene.host);
    known.elsewhere = Some(hostmux::engine::record::Elsewhere {
        at: hostmux::clock::Timestamp::from_unix(1_767_225_600),
        found: Vec::new(),
    });
    let text = serde_json::to_string(&known).expect("a record");
    let at = hostmux::engine::record::FILE;
    scene
        .host
        .change(|content| match content.items.get_mut(at) {
            Some(Item::File(file)) => file.bytes = text.into_bytes(),
            other => panic!("{other:?}"),
        });
    let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
    scene
        .host
        .change(|content| drop(content.items.remove(SETTINGS)));
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says(&format!("your instances {block},"));
    assert!(!run.text().contains("for sure"), "{}", run.text());
}

/// Vast shows no instance at all to a key without `instance_read`. The coordinator's
/// own file says that it asked for a block.
#[test]
fn an_uninstall_tells_of_a_block_that_was_asked_for_and_is_not_shown() {
    let proofs = |machine: u64, asked: Value| json!({ "format": 1, "machine": machine, "proved": {}, "behind": {}, "asked": asked });
    let asked = json!({ "behind": {}, "stopped": [], "running": [], "covered": [] });
    for (kept, is_told) in [
        (proofs(MACHINE, asked.clone()), true),
        (proofs(MACHINE, Value::Null), false),
        (proofs(4200, asked), false),
    ] {
        let scene = Scene::new();
        scene
            .vast
            .set_key(KEY, &["machine_read", "instance_write", "misc"]);
        scene.is_set_up("later");
        let label = format!("hostmux-{MACHINE}");
        scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
        let path = "/var/lib/hostmux/vast-blocks.json";
        scene.host.put(path, &kept.to_string());
        let run = scene.run(UNINSTALL);
        let expected = if is_told { Exit::Attention } else { Exit::Ok };
        assert_eq!(run.exit, expected, "{}", run.text());
        run.says("instance_read");
    }
}

/// The settings that somebody edited stay, so a second run is needed. It looks again
/// as long as it can, and otherwise says when the first one looked.
#[test]
fn a_second_uninstall_looks_again_or_says_when_it_was_looked() {
    let label = format!("hostmux-{MACHINE}");
    for has_key in [true, false] {
        let scene = Scene::new();
        scene.is_set_up("later");
        let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
        let text = scene.host.text(SETTINGS).expect("the settings");
        scene.host.put(SETTINGS, &format!("{text} "));
        let named = format!("your instances {block},");
        let run = scene.run(UNINSTALL);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says(&named);
        assert_eq!(scene.host.text(KEY_FILE), None);
        scene.vast.end(block);
        scene.clock.advance(Duration::from_secs(60));
        if has_key {
            scene.host.put(KEY_FILE, KEY);
        }
        let run = scene.run(UNINSTALL);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        let text = run.text();
        assert_eq!(text.contains(&named), !has_key, "{text}");
        assert_eq!(text.contains("Found at 2026-01-01T"), !has_key, "{text}");
    }
}

/// A key's place, a price and what is there now are each part of what a yes is to.
/// Settings that somebody edited can leave Vast out. The blocks there stay.
#[test]
fn an_uninstall_looks_where_the_edited_settings_no_longer_do() {
    for watched in [
        json!([]),
        json!([{ "marketplace": "vast", "machine": 4200, "key_file": KEY_FILE }]),
    ] {
        let scene = Scene::new();
        scene.is_set_up("later");
        let label = format!("hostmux-{MACHINE}");
        let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
        let text = scene.host.text(SETTINGS).expect("the settings");
        let mut settings: Value = serde_json::from_str(&text).expect("JSON");
        settings["watched"] = watched;
        scene.host.put(SETTINGS, &settings.to_string());
        for args in [&["uninstall", "--dry-run"], UNINSTALL] {
            scene
                .run(args)
                .says(&format!("your instances {block}, whose"));
        }
    }
}

/// Setup without Vast forgets what is there, so it stops as long as something may be.
#[test]
fn setup_without_vast_stops_while_a_block_may_be_there() {
    let without = "format: 1\nmarketplaces: {}\n";
    let gone = |scene: &Scene| {
        let remove = |content: &mut Content| drop(content.items.remove(SETTINGS));
        scene.host.change(remove);
    };
    let scene = Scene::new();
    scene.is_set_up("later");
    gone(&scene);
    scene.host.put("/answers", without);
    let before = scene.host.content();
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("the coordinator watches Vast, and the answers leave it out");
    assert!(before == scene.host.content());
    // With Vast, the coordinator looks after its blocks again.
    scene.is_set_up("later");

    // An uninstall that was stopped had removed the settings, from the record too.
    let mut is_met = false;
    for call in 0.. {
        let scene = Scene::new();
        scene.is_set_up("later");
        let label = format!("hostmux-{MACHINE}");
        let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
        scene.host.set_fault(call, Fault::EndsAfter);
        scene.run(UNINSTALL);
        if !scene.host.has_ended() {
            break;
        }
        scene.host.restart();
        if record(&scene.host).elsewhere.is_none() {
            continue;
        }
        is_met = true;
        scene.host.put("/answers", without);
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{call}: {}", run.text());
        assert!(record(&scene.host).elsewhere.is_some(), "{call}");
        let named = format!("your instances {block},");
        scene.run(UNINSTALL).says(&named);
    }
    assert!(is_met);
}

/// What an uninstall that was stopped had found is old once setup ran again.
#[test]
fn setup_forgets_what_a_stopped_uninstall_found() {
    let scene = Scene::new();
    for call in 0.. {
        scene.is_set_up("later");
        scene.host.set_fault(call, Fault::EndsBefore);
        scene.run(UNINSTALL);
        assert!(scene.host.has_ended(), "{call}");
        scene.host.restart();
        if record(&scene.host).elsewhere.is_some() {
            break;
        }
    }
    scene.is_set_up("later");
    assert_eq!(record(&scene.host).elsewhere, None);
}

#[test]
fn an_empty_error_is_none() {
    for nothing in [
        json!(false),
        json!(0),
        json!(0.0),
        json!([]),
        json!({}),
        json!(""),
    ] {
        let scene = Scene::new();
        scene.vast.list_with(listed());
        scene.is_set_up("keep");
        let odd = json!({ "error_description": nothing });
        scene.vast.fault(|it| it.machine = Some(odd));
        let (exit, answer) = scene.verify();
        assert_eq!(exit, Exit::Ok, "{answer}");
    }
}

/// Such a refusal can have to do with something else than the key.
#[test]
fn a_refusal_without_a_reason_is_no_word_against_the_key() {
    let scene = Scene::new();
    scene.is_set_up("later");
    scene.vast.fault(|it| it.status = Some(403));
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("did not say that it is because of the key");
    assert!(!run.text().contains("remove"), "{}", run.text());
}

/// One that is seen does not say that it is the one that was asked for.
#[test]
fn an_uninstall_tells_of_a_second_block_and_of_a_file_that_it_cannot_read() {
    let path = "/var/lib/hostmux/vast-blocks.json";
    let asked = json!({ "behind": {}, "stopped": [], "running": [], "covered": [] });
    let kept = json!({ "format": 1, "machine": MACHINE, "asked": asked }).to_string();
    for (kept, says) in [
        (
            kept.as_str(),
            "may be one of those that are named, or show later",
        ),
        ("not JSON", "vast-blocks.json cannot be understood"),
    ] {
        let scene = Scene::new();
        scene.is_set_up("later");
        let label = format!("hostmux-{MACHINE}");
        let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
        scene.host.put(path, kept);
        let run = scene.run(UNINSTALL);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says(&format!("your instances {block},"));
        run.says(says);
    }
}

/// Without its settings the coordinator does not start again, so it is not said to
/// clear up by itself.
#[test]
fn nobody_is_told_to_wait_for_a_coordinator_that_may_not_come_back() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let label = format!("hostmux-{MACHINE}");
    scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
    scene
        .host
        .change(|content| drop(content.items.remove(SETTINGS)));
    let dry = scene.run(&["uninstall", "--dry-run"]);
    assert!(!dry.text().contains("Wait for that"), "{}", dry.text());
}

/// Vast counts fewer GPUs than the driver has, or more, before anything is written.
#[test]
fn another_number_of_gpus_connects_nothing() {
    for count in [0, 1, 3] {
        let scene = Scene::new();
        let odd = json!({ "num_gpus": count });
        scene.vast.fault(|it| it.machine = Some(odd));
        let before = scene.answer("later").host.content();
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{count}: {}", run.text());
        run.says(&format!("Vast counts {count} GPUs"));
        assert!(before == scene.host.content(), "{count}");
    }
}

#[test]
fn the_digest_changes_with_what_the_host_would_agree_to() {
    let digest = |scene: &Scene| {
        let text = scene.run(DRY).text();
        let (_, digest) = text.split_once("digest of this plan: ").expect("a digest");
        digest[..64].to_owned()
    };
    let scene = Scene::new();
    let one = digest(scene.answer("later"));
    scene.host.put("/keys/second", KEY);
    set_mode(&scene.host, "/keys/second", 0o600);
    let text = answers("later").replace("/keys/coordinator", "/keys/second");
    scene.host.put("/answers", &text);
    assert_ne!(one, digest(&scene));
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

    // What the answers set besides is among them, and a listing that the host entered with
    // it is no obstacle: Vast does not show how much disk it offers as volumes.
    let text = answers("create");
    let commitments = "    commitments:";
    let advanced = format!("    advanced: {{ vol_size: 100 }}\n{commitments}");
    scene
        .host
        .put("/answers", &text.replace(commitments, &advanced));
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("vol_size = 100: ");
    scene
        .vast
        .list_with(json!({ "price_gpu": 0.42, "price_min_bid": 0.1, "end_date": ENDS }));
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    // One that Vast shows with another discount is.
    scene.vast.list_with(json!({
        "price_gpu": 0.42, "price_min_bid": 0.1, "end_date": ENDS, "credit_discount_max": 0.4,
    }));
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says(
        "credit_discount_max = 0.4 and not 0. `keep` leaves it as it is, and `change` sends \
         nothing and lists your values, for you to enter in Vast's console",
    );
    assert!(!run.text().contains("gives it"), "{}", run.text());
    let run = scene.is_set_up("change");
    run.says("Enter these values yourself");
    run.says("credit_discount_max = 0: ");
    assert!(scene.vast.listings().is_empty());
}

/// A program learns which values it can ask the owner about.
#[test]
fn check_names_the_values_that_have_a_usual_one() {
    let scene = Scene::new();
    let json = scene.run(&["check", "--json"]);
    let json: Value = serde_json::from_str(&json.out).expect("JSON");
    let entries = json["marketplaces"].as_array().expect("marketplaces");
    let vast = entries.iter().find(|entry| entry["name"] == "vast");
    let advanced = &vast.expect("Vast")["advanced"];
    assert_eq!(advanced.as_array().map(Vec::len), Some(5));
    assert_eq!(advanced[0]["name"], "price_disk");
    assert_eq!(advanced[0]["usual"], 0.1);
    assert_eq!(advanced[0]["kind"], "dollars");
    assert_eq!(advanced[4]["kind"], "gigabytes");
}

/// What is there is looked at all the same.
#[cfg(not(feature = "vast-listing"))]
#[test]
fn a_build_that_lists_nowhere_stops_at_a_listing_that_is_there() {
    let scene = Scene::new();
    scene.vast.list_with(listed());
    let run = scene.answer("create").setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("Vast lists this machine already, at $0.50");
    run.says("`change` sends nothing and lists your values, for you to enter in Vast's console");
    assert!(!run.text().contains("gives it"), "{}", run.text());
    scene
        .is_set_up("change")
        .says("Enter these values yourself");
    let scene = Scene::new();
    let run = scene.answer("change").setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("there is no listing to change");
    run.says("`create` lists the values of a new one, for you to enter");

    // A person is asked in the same words.
    let scene = Scene::new();
    scene.vast.list_with(listed());
    let run = scene.typing(&["setup"], &["vast"], &[KEY]);
    run.says("or have hostmux show what to enter to `change` it?");
}

#[cfg(feature = "vast-listing")]
mod listing {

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
        run.says("Done. 7 changes of this machine");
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

    const VALUES: &[(&str, &str)] = &[
        ("commitment:vast:end_date", "2027-03-01"),
        ("commitment:vast:minimum_bid", "0.10"),
        ("price:0", "0.42"),
    ];

    fn valued(listing: &'static str) -> Vec<(&'static str, &'static str)> {
        let mut fields = VALUES.to_vec();
        fields.push(("listing:vast", listing));
        fields
    }

    /// The page makes the same listing, asks for the key that lists only then, and says at the
    /// end where to revoke it. A refusal of Vast's is said, and the page goes on after it.
    #[test]
    fn the_page_makes_a_listing_and_says_if_vast_refuses_it() {
        let scene = Scene::new();
        let page = scene.page();
        page.goes_on("/marketplaces", VAST, "/keys");
        page.goes_on("/keys", &[("key:vast:coordinator", KEY)], "/price");
        page.get("/price").says("You have no listing there");
        let keys = page.goes_on("/price", &valued("create"), "/keys");
        assert!(keys.field("key:vast:setup").is_some());
        let last = page.goes_on("/keys", &[("key:vast:setup", SETUP_KEY)], "/last");
        // The short plan is not whole before the last question has an answer.
        last.says("Needs your last answers");
        let review = page.goes_on("/last", &[], "/review");
        let before = page.get("/price").whole_text();
        assert!(!before.contains("Needs your"), "{before}");
        for (field, value) in sent().as_object().expect("fields") {
            if field != "machine" {
                review.says(&format!("{field} = {value}: "));
            }
        }
        review.says("This cannot be undone");
        scene.vast.fault(|it| it.listing = Listing::Refused(400));
        let end = page.does_it();
        assert_eq!(end.headline(), "Setup stopped on its way");
        end.says("Vast").says("See the plan as it is now");
        end.says("The step vast-listing failed: ");
        // It is kept for the next try, and the page says so.
        end.says("hostmux has it in memory until setup is done or hostmux ui ends");
        assert!(!end.whole_text().contains("kept no copy"));
        page.get("/keys").says("hostmux has your setup key");
        // Its values can be changed, and are there still.
        assert!(end.body.contains("href=\"/price\""));
        assert_eq!(page.get("/price").value("price:0").as_deref(), Some("0.42"));
        assert!(scene.vast.listing().is_none());
        scene.vast.fault(|it| it.listing = Listing::Made);
        let end = page.does_it();
        assert_eq!(
            end.headline(),
            "This machine is set up",
            "{}",
            end.whole_text()
        );
        assert_eq!(scene.vast.listings(), [sent(), sent()]);
        end.says("A renter on Vast can rent 2 of its 2 GPUs now");
        end.says("hostmux kept no copy");
        end.says("Revoke it now")
            .says("https://cloud.vast.ai/manage-keys/");
        let said = page.said();
        assert!(!said.contains(KEY) && !said.contains(SETUP_KEY));
        // Both are forgotten once setup needs them no more. The one that is on the machine is
        // read there, and the other one is asked for again.
        page.goes_on("/marketplaces", VAST, "/price");
        let mut dearer = valued("change");
        dearer.push(("price:0", "0.43"));
        let again = page.goes_on("/price", &dearer, "/keys");
        assert!(!again.whole_text().contains("hostmux has your"));
    }

    /// The three main values are the host's, and one of the others is not. The page shows what it
    /// is now beside what is sent, and sends it only with a yes of its own.
    #[test]
    fn the_page_shows_another_value_that_vast_shows() {
        for (name, value, says) in OTHERS {
            let scene = Scene::new();
            let mut there = sent();
            there[name] = json!(value);
            let page = scene.page();
            page.goes_on("/marketplaces", VAST, "/keys");
            page.goes_on("/keys", &[("key:vast:coordinator", KEY)], "/price");
            page.goes_on("/price", &valued("create"), "/keys");
            page.goes_on("/keys", &[("key:vast:setup", SETUP_KEY)], "/last");
            page.goes_on("/last", &[], "/review");
            // It is there since the question was answered.
            scene.vast.list_with(there);
            let review = page.get("/review");
            review.says(says).says("change gives it your values");
            assert!(review.body.contains("href=\"/price\""));
            page.get("/price").says("Give my listing new values");
            let review = page.goes_on("/price", &valued("change"), "/review");
            review.says(&format!(", now {value}"));
            review.says("Replace the values of my listing on Vast");
            let end = page.does_it();
            assert_eq!(end.headline(), "This machine is set up", "{name}");
            assert_eq!(scene.vast.listings(), [sent()], "{name}");
        }
    }

    /// A listing that is there gets other values only with a yes of its own.
    #[test]
    fn the_page_replaces_a_listing_only_with_a_tick() {
        let scene = Scene::new();
        scene.vast.list_with(listed());
        let page = scene.page();
        page.goes_on("/marketplaces", VAST, "/keys");
        page.goes_on("/keys", &[("key:vast:coordinator", KEY)], "/price");
        let price = page.get("/price");
        price.says("$0.50");
        // It is kept unless the host says otherwise.
        let kept = price
            .body
            .split("value=\"keep\"")
            .nth(1)
            .expect("to keep it");
        assert!(kept.split('>').next().expect("its end").contains("checked"));
        assert_eq!(page.form("/price", &valued("create")).status, 422);
        page.goes_on("/price", &valued("change"), "/keys");
        page.goes_on("/keys", &[("key:vast:setup", SETUP_KEY)], "/last");
        let review = page.goes_on("/last", &[], "/review");
        let fields = page::consent(&review).without("replace:vast");
        assert_eq!(page.form("/review", &fields.pairs()).status, 422);
        assert!(scene.vast.listings().is_empty());
        page.does_it();
        assert_eq!(scene.vast.listings(), [sent()]);
    }

    #[test]
    fn a_listing_that_is_there_changes_only_with_a_yes_that_names_it() {
        let scene = Scene::new();
        scene.vast.list_with(listed());
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("Vast lists this machine already, at $0.50");
        scene.is_set_up("keep");
        assert!(scene.vast.listings().is_empty());
        assert_eq!(scene.vast.listing(), Some(listed()));
        assert!(!record(&scene.host).listings[0].created);

        let dry = scene.answer("change").run(DRY);
        assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
        dry.says("price_gpu = 0.42, now 0.5");
        dry.says("end_date = 1803859200, now 1790000000: ");
        // It was made without one.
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
            "simple",
            "",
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

    /// The answers with values of the host's own in place of the usual ones.
    fn with_advanced(listing: &str, advanced: &str) -> String {
        let commitments = "    commitments:";
        answers(listing).replace(
            commitments,
            &format!("    advanced: {{ {advanced} }}\n{commitments}"),
        )
    }

    const ALL: &str = "price_disk: 0.2, price_inetu: 0.01, price_inetd: 0.02, \
                       credit_discount_max: 0.25, vol_size: 100";

    fn sent_with_all() -> Value {
        let mut sent = sent();
        for (name, value) in [
            ("price_disk", json!(0.2)),
            ("price_inetu", json!(0.01)),
            ("price_inetd", json!(0.02)),
            ("credit_discount_max", json!(0.25)),
            ("vol_size", json!(100)),
        ] {
            sent[name] = value;
        }
        sent
    }

    #[test]
    fn a_host_can_set_the_usual_values_too() {
        let scene = Scene::new();
        scene.host.put("/answers", &with_advanced("create", ALL));
        let dry = scene.run(DRY);
        assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
        dry.says("price_disk = 0.2: dollars for a GB of disk in a month. A renter pays this");
        dry.says("price_inetu = 0.01: ");
        dry.says("price_inetd = 0.02: ");
        dry.says("credit_discount_max = 0.25: ");
        dry.says("up to that part less than your price. From: you");
        dry.says("vol_size = 100: ");
        dry.says("min_chunk = 1: ");
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        assert_eq!(scene.vast.listings(), [sent_with_all()]);
        // The record says that they were sent.
        assert_eq!(scene.setup().exit, Exit::Ok);
        assert_eq!(scene.vast.listings().len(), 1);

        // One alone leaves the others as they are, and the usual value is not explained.
        let scene = Scene::new();
        let text = with_advanced("create", "price_disk: 0.10, vol_size: 5");
        scene.host.put("/answers", &text);
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        run.says("price_disk = 0.1: dollars for a GB of disk in a month. From: you");
        run.says("price_inetu = 0: dollars for a GB that a renter sends. From: hostmux");
        let mut expected = sent();
        expected["vol_size"] = json!(5);
        assert_eq!(scene.vast.listings(), [expected]);
    }

    /// Nothing of a value that cannot be is sent, and it is not repeated.
    #[test]
    fn a_value_that_vast_could_not_take_is_refused() {
        for (name, value) in [
            ("price_disk", "-1"),
            ("price_disk", "1000"),
            ("price_disk", "0.12345"),
            ("price_inetu", "1e-2"),
            ("price_inetd", "\"\""),
            ("credit_discount_max", "1"),
            ("credit_discount_max", "40"),
            ("credit_discount_max", "1.5"),
            ("vol_size", "0.5"),
            ("vol_size", "-1"),
            ("vol_size", "half"),
            ("vol_size", "10000000"),
            ("min_chunk", "2"),
            ("price_gpu", "1"),
        ] {
            let scene = Scene::new();
            let text = with_advanced("create", &format!("{name}: {value}"));
            scene.host.put("/answers", &text);
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Failed, "{name}: {value}: {}", run.text());
            assert!(scene.vast.log().is_empty(), "{name}: {value}");
        }
        for (name, value) in [("credit_discount_max", "0.9999"), ("vol_size", "9999999")] {
            let scene = Scene::new();
            let text = with_advanced("create", &format!("{name}: {value}"));
            scene.host.put("/answers", &text);
            assert_eq!(scene.setup().exit, Exit::Ok, "{name}: {value}");
        }
    }

    /// What has no effect is refused, so that nobody takes it for done.
    #[test]
    fn values_beside_a_listing_that_is_kept_are_refused() {
        let commitments = "    commitments: { end_date: 2027-03-01, minimum_bid: 0.10 }\n";
        for (name, values) in [
            ("advanced", format!("    advanced: {{ {ALL} }}\n")),
            ("commitments", commitments.to_owned()),
        ] {
            let scene = Scene::new();
            scene.is_set_up("create");
            let kept = answers("keep");
            let text = kept.replace("    keys:", &format!("{values}    keys:"));
            assert_ne!(text, kept);
            scene.host.put("/answers", &text);
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Failed, "{}", run.text());
            run.says(&format!("`{name}` does nothing with `listing: keep`"));
            // Where nothing is there to be kept, they are for later.
            scene.host.put("/answers", &text.replace("keep", "later"));
            assert_eq!(scene.setup().exit, Exit::Ok);
            scene.is_set_up("keep");
        }
    }

    #[test]
    fn a_person_chooses_between_simple_and_advanced() {
        let ask = |typed: &[&str]| {
            let scene = Scene::new();
            let mut lines = vec!["vast", "", "2027-03-01", "0.10", "0.42"];
            lines.extend(typed);
            lines.extend(["", "yes", "yes", "yes"]);
            let run = scene.typing(&["setup"], &lines, &[KEY, SETUP_KEY]);
            assert_eq!(run.exit, Exit::Ok, "{typed:?}: {}", run.text());
            run.says("price_disk = 0.1, price_inetu = 0, price_inetd = 0, credit_discount_max = 0");
            (scene.vast.listings(), run)
        };
        for simple in ["", "simple"] {
            let (listings, run) = ask(&[simple]);
            assert_eq!(listings, [sent()]);
            assert!(!run.text().contains("Press Enter for"), "{}", run.text());
        }
        assert_eq!(ask(&["advanced", "", "", "", "", ""]).0, [sent()]);
        let typed = [
            "what", "advanced", "0.2", "0.01", "x", "0.02", "7", "0.25", "100",
        ];
        let (listings, run) = ask(&typed);
        assert_eq!(listings, [sent_with_all()]);
        run.says("Press Enter for 0, which comes from hostmux, which offers none");
        // Whoever leaves in between has sent nothing.
        for stop in 0..typed.len() {
            let scene = Scene::new();
            let mut lines = vec!["vast", "", "2027-03-01", "0.10", "0.42"];
            lines.extend(&typed[..stop]);
            let run = scene.typing(&["setup"], &lines, &[KEY, SETUP_KEY]);
            assert_eq!(run.exit, Exit::Attention, "{stop}: {}", run.text());
            assert!(scene.vast.listings().is_empty());
        }
    }

    fn answer(scene: &Scene, listing: &str, advanced: &str) -> Run {
        let text = match advanced {
            "" => answers(listing),
            advanced => with_advanced(listing, advanced),
        };
        scene.host.put("/answers", &text);
        scene.setup()
    }

    /// Has Vast show nothing of a listing but its price, minimum bid and end date. None of the
    /// others is a number.
    fn show_only_the_main_ones(scene: &Scene) {
        scene.vast.fault(|it| {
            it.machine = Some(json!({
                "listed_storage_cost": null,
                "listed_inet_up_cost": "0",
                "listed_inet_down_cost": [],
                "credit_discount_max": null,
            }));
        });
    }

    /// Vast shows the prices for disk and traffic and the discount, so what the host changed in
    /// its console since is seen, whatever the record says was sent.
    #[test]
    fn another_value_that_vast_shows_is_never_taken_for_the_hosts() {
        for (name, value, says) in OTHERS {
            // One that hostmux made, and one that it knows nothing of.
            for is_own in [true, false] {
                let scene = Scene::new();
                if is_own {
                    scene.is_set_up("create");
                }
                let before = scene.vast.listings().len();
                let mut others = sent();
                others[name] = json!(value);
                scene.vast.list_with(others);
                let run = answer(&scene, "create", "");
                assert_eq!(run.exit, Exit::Attention, "{name}: {}", run.text());
                run.says(says);
                assert_eq!(scene.vast.listings().len(), before, "{name}");
                let run = answer(&scene, "change", "");
                assert_eq!(run.exit, Exit::Ok, "{name}: {}", run.text());
                run.says(&format!(", now {value}"));
                run.says("Vast shows the listing");
                assert_eq!(scene.vast.listings().len(), before + 1, "{name}");
                // That is all. The price for disk reads a little less than it is.
                assert_eq!(answer(&scene, "change", "").exit, Exit::Ok);
                assert_eq!(answer(&scene, "create", "").exit, Exit::Ok);
                assert_eq!(scene.vast.listings().len(), before + 1, "{name}");
            }
        }
    }

    /// Vast says yes and shows another value than the one that was sent.
    #[test]
    fn a_value_that_vast_took_otherwise_is_not_called_done() {
        let scene = Scene::new();
        let other = json!({ "credit_discount_max": 0.4 });
        scene.vast.fault(|it| it.machine = Some(other));
        let run = answer(&scene, "create", "");
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("took the values, and shows credit_discount_max = 0.4 and not 0");
        assert_eq!(scene.vast.listings().len(), 1);
        assert_eq!(answer(&scene, "create", "").exit, Exit::Attention);
        assert_eq!(scene.vast.listings().len(), 1);
    }

    /// How much disk it offers as volumes shows nowhere. A change of that alone looks the same
    /// before and after.
    #[test]
    fn a_change_of_the_volumes_alone_is_sent_and_not_seen() {
        let scene = Scene::new();
        scene.is_set_up("create");
        let run = answer(&scene, "create", "vol_size: 100");
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("does not show `vol_size` to hostmux");
        let run = answer(&scene, "change", "vol_size: 100");
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        run.says("price_disk = 0.1, now 0.1");
        run.says("vol_size = 100, and Vast does not show what it is now");
        run.says("does not show those that changed");
        assert_eq!(answer(&scene, "change", "vol_size: 100").exit, Exit::Ok);
        assert_eq!(scene.vast.listings().len(), 2);
    }

    /// If Vast shows none of the others, the record says what was sent last, and what it cannot
    /// say is sent again, but only for `change`. That nothing is shown is never taken for the
    /// value that is wanted.
    #[test]
    fn a_change_of_what_vast_does_not_show_is_sent() {
        let scene = Scene::new();
        show_only_the_main_ones(&scene);
        scene.is_set_up("create");
        let run = answer(&scene, "create", ALL);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("`change` sends all of your values");
        assert_eq!(scene.vast.listings().len(), 1);
        let run = answer(&scene, "change", ALL);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        run.says("price_disk = 0.2, and Vast does not show what it is now");
        run.says("does not show those that changed");
        assert_eq!(scene.vast.listings(), [sent(), sent_with_all()]);
        assert_eq!(answer(&scene, "change", ALL).exit, Exit::Ok);
        assert_eq!(scene.vast.listings().len(), 2);
        // And back to the usual ones.
        assert_eq!(answer(&scene, "change", "").exit, Exit::Ok);
        assert_eq!(scene.vast.listings().last(), Some(&sent()));
        assert_eq!(scene.vast.listings().len(), 3);

        // One of them alone, which Vast shows at other times.
        let scene = Scene::new();
        show_only_the_main_ones(&scene);
        scene.is_set_up("create");
        let run = answer(&scene, "create", "credit_discount_max: 0.25");
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("does not show `price_disk`, `price_inetu`");
        let run = answer(&scene, "change", "credit_discount_max: 0.25");
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        assert_eq!(scene.vast.listings().len(), 2);

        // A listing of the host's own: nobody knows what it has.
        let scene = Scene::new();
        show_only_the_main_ones(&scene);
        let terms = json!({ "price_gpu": 0.42, "price_min_bid": 0.1, "end_date": ENDS });
        scene.vast.list_with(terms);
        assert_eq!(answer(&scene, "create", ALL).exit, Exit::Attention);
        assert!(scene.vast.listings().is_empty());
        assert_eq!(answer(&scene, "change", ALL).exit, Exit::Ok);
        assert_eq!(scene.vast.listings(), [sent_with_all()]);
    }

    /// Vast shows the same before and after, so only its answer says that it took them.
    #[test]
    fn a_change_that_does_not_show_is_not_taken_for_done() {
        for what in [
            Listing::Lost,
            Listing::MadeAndLost,
            Listing::MadeAndVague(200),
        ] {
            let scene = Scene::new();
            show_only_the_main_ones(&scene);
            scene.is_set_up("create");
            scene.host.put("/answers", &with_advanced("change", ALL));
            scene.vast.fault(|it| it.listing = what);
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Failed, "{what:?}: {}", run.text());
            run.says("whether it took them cannot be told");
            assert_eq!(scene.vast.listings().len(), 2, "{what:?}");
            scene.vast.fault(|it| it.listing = Listing::Made);
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Ok, "{what:?}: {}", run.text());
            assert_eq!(scene.vast.listings().len(), 3, "{what:?}");
            assert_eq!(scene.setup().exit, Exit::Ok);
            assert_eq!(scene.vast.listings().len(), 3, "{what:?}");
        }
        // With the others in sight, only one that never arrived is not known to be there.
        for (what, exit) in [
            (Listing::Lost, Exit::Failed),
            (Listing::MadeAndLost, Exit::Ok),
        ] {
            let scene = Scene::new();
            scene.is_set_up("create");
            scene.host.put("/answers", &with_advanced("change", ALL));
            scene.vast.fault(|it| it.listing = what);
            let run = scene.setup();
            assert_eq!(run.exit, exit, "{what:?}: {}", run.text());
        }
        // One that Vast refused leaves the record as it was.
        let scene = Scene::new();
        scene.is_set_up("create");
        scene.host.put("/answers", &with_advanced("change", ALL));
        scene.vast.fault(|it| it.listing = Listing::Refused(400));
        assert_eq!(scene.setup().exit, Exit::Failed);
        scene.vast.fault(|it| it.listing = Listing::Made);
        scene.is_set_up("create");
        assert_eq!(scene.vast.listings().len(), 2);
    }

    /// The same, cut off at every call.
    #[test]
    fn a_change_that_does_not_show_is_sent_again_after_a_cut() {
        for fault in [Fault::EndsBefore, Fault::EndsAfter] {
            for at in 0.. {
                let scene = Scene::new();
                show_only_the_main_ones(&scene);
                scene.is_set_up("create");
                scene.host.put("/answers", &with_advanced("change", ALL));
                scene.host.set_fault(at, fault);
                let cut = scene.setup();
                scene.host.restart();
                let run = scene.setup();
                assert_eq!(run.exit, Exit::Ok, "{fault:?} {at}: {}", run.text());
                let sent = scene.vast.listings();
                assert_eq!(sent.last(), Some(&sent_with_all()), "{fault:?} {at}");
                assert_eq!(scene.setup().exit, Exit::Ok);
                assert_eq!(scene.vast.listings().len(), sent.len(), "{fault:?} {at}");
                if cut.exit == Exit::Ok {
                    assert!(at >= 3, "{fault:?} {at}");
                    break;
                }
            }
        }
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

    #[test]
    fn a_listing_or_its_question_at_an_address_that_vast_moved_needs_a_newer_hostmux() {
        for is_question in [true, false] {
            let scene = Scene::new();
            scene.vast.fault(|it| match is_question {
                true => it.price_answer = Some((301, "")),
                false => it.listing = Listing::Refused(301),
            });
            let run = scene.answer("create").setup();
            assert_eq!(run.exit, Exit::Failed, "{}", run.text());
            run.says("newer version of hostmux");
            assert!(!run.text().contains("revoked key"), "{}", run.text());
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
            if matches!(what, MadeAndLost | MadeAndVague(_)) {
                assert!(text.contains("did not answer clearly"), "{what:?}: {text}");
            }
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
        // One that is later than the wait is found by the next run, which does not know what
        // else it has. The host looks, and keeps it.
        let scene = Scene::new();
        scene
            .vast
            .fault(|it| it.listing_lag = Duration::from_secs(60));
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("is not sent again by itself");
        scene.clock.advance(Duration::from_secs(60));
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("did not see what became of it");
        run.says("whether it has your other values is not known");
        run.says("https://cloud.vast.ai/host/machines");
        scene.is_set_up("keep");
        assert_eq!(scene.vast.listings().len(), 1);
        // To keep it says nothing of the other values either.
        let run = scene.setup();
        run.says("Nothing is missing");
        assert!(
            !run.text().contains("An earlier run was stopped"),
            "{}",
            run.text()
        );
        assert_eq!(scene.answer("create").setup().exit, Exit::Attention);
        scene.vast.fault(|it| it.listing_lag = Duration::ZERO);
        scene.is_set_up("change");
        assert_eq!(scene.vast.listings(), [sent(), sent()]);
        scene.is_set_up("create");
        assert_eq!(scene.vast.listings().len(), 2);
    }

    /// The host enters their price in the console after a request that Vast never got. That
    /// Vast shows it then says nothing of the values that it does not show.
    #[test]
    fn values_that_never_arrived_are_not_called_done() {
        let shown = json!({ "price_gpu": 0.50, "price_min_bid": 0.1, "end_date": ENDS });
        let others = [None, Some(ALL)];
        for (others, is_listed) in others.into_iter().flat_map(|it| [(it, true), (it, false)]) {
            let answers = |listing: &str| match others {
                Some(others) => with_advanced(listing, others),
                None => answers(listing),
            };
            let answers = |listing: &str| answers(listing).replace("0.42", "0.50");
            let scene = Scene::new();
            if is_listed {
                scene.is_set_up("create");
            }
            let first = if is_listed { "change" } else { "create" };
            scene.host.put("/answers", &answers(first));
            scene.vast.fault(|it| it.listing = Listing::Lost);
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Failed, "{}", run.text());
            scene.vast.fault(|it| it.listing = Listing::Made);
            scene.vast.list_with(shown.clone());
            let before = scene.vast.listings().len();

            scene.host.put("/answers", &answers("create"));
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Attention, "{}", run.text());
            run.says("whether it has your other values is not known");
            assert_eq!(scene.vast.listings().len(), before);

            scene.host.put("/answers", &answers("change"));
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Ok, "{}", run.text());
            assert_eq!(scene.vast.listings().len(), before + 1);
            // It arrived, and that was seen.
            assert_eq!(scene.setup().exit, Exit::Ok);
            assert_eq!(scene.vast.listings().len(), before + 1);
        }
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
        let book = scene.host.text(HOLDS).expect("the holds");
        scene.host.put(HOLDS, &book.replace("alpha", "vast"));
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("this could offer a GPU that someone has, so it was not sent");
        assert!(scene.vast.listings().is_empty());
    }

    /// Vast goes on not showing it, so nobody can say that it is done.
    #[test]
    fn values_that_vast_does_not_show_are_not_taken_for_right() {
        let scene = Scene::new();
        scene
            .vast
            .fault(|it| it.machine = Some(json!({ "end_date": null })));
        let run = scene.answer("create").setup();
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("does not show it");
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("end date not shown by Vast");
        assert_eq!(scene.vast.listings().len(), 1);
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
                let is_sent = !scene.vast.listings().is_empty();
                let mut run = scene.setup();
                if run.exit == Exit::Attention {
                    // It was sent, and the run ended before it could write down that it arrived.
                    assert!(is_sent, "{fault:?} {call}: {}", run.text());
                    run.says("did not see what became of it");
                    run = scene.is_set_up("keep");
                }
                let when = format!("{fault:?} {call}: {}", run.text());
                assert_eq!(run.exit, Exit::Ok, "{when}");
                assert_eq!(scene.vast.listings().len(), 1, "{when}");
                assert_eq!(record(&scene.host).listings.len(), 1, "{when}");
            }
        }
    }

    #[test]
    fn a_listing_that_lacks_a_value_or_has_ended_can_be_changed() {
        for (terms, _) in odd_listings() {
            let scene = Scene::new();
            scene.vast.list_with(terms.clone());
            let dry = scene.answer("change").run(DRY);
            assert_eq!(dry.exit, Exit::Ok, "{terms}: {}", dry.text());
            if terms.get("end_date").is_none() {
                let ends = format!("end_date = {ENDS}, and Vast does not show what it is now");
                dry.says(&ends);
            }
            let run = scene.setup();
            assert_eq!(run.exit, Exit::Ok, "{terms}: {}", run.text());
            assert_eq!(scene.vast.listings(), [sent()]);
        }
    }

    /// Whoever had the key may not have been told, wherever a run stopped.
    #[test]
    fn a_later_run_still_says_that_the_setup_key_is_to_be_revoked() {
        let scene = Scene::new();
        scene
            .vast
            .fault(|it| it.listing_lag = Duration::from_secs(60));
        assert_eq!(scene.answer("create").setup().exit, Exit::Failed);
        scene.clock.advance(Duration::from_secs(60));
        scene
            .host
            .change(|content| drop(content.items.remove("/keys/setup")));
        for (listing, exit) in [("create", Exit::Attention), ("keep", Exit::Ok)] {
            let run = scene.answer(listing).setup();
            assert_eq!(run.exit, exit, "{}", run.text());
            run.says("If you have not revoked it since, revoke it now");
        }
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
                scene.setup().says("evoke it now");
            }
        }
        // An uninstall can be the next run too.
        let scene = Scene::new();
        scene.is_set_up("create");
        scene.run(UNINSTALL).says("revoke it now");
    }

    #[test]
    fn a_listing_that_shows_nothing_else_is_not_sent_and_the_step_says_so() {
        for listing in ["change", "create"] {
            let scene = Scene::new();
            let mut terms = json!({ "price_gpu": 0.42, "price_min_bid": 0.1, "end_date": ENDS });
            terms["vol_size"] = json!(100);
            scene.vast.list_with(terms);
            // Nobody needs the key that lists.
            scene
                .host
                .change(|content| drop(content.items.remove("/keys/setup")));
            for args in [DRY, support::SETUP] {
                let run = scene.answer(listing).run(args);
                assert_eq!(run.exit, Exit::Ok, "{}", run.text());
                run.says("Nothing is sent for this one");
                run.says("What Vast does not show, such as `vol_size`, stays as it is then");
            }
            assert!(scene.vast.listings().is_empty());
            // It was there, whatever the answer was.
            assert!(!record(&scene.host).listings[0].created);
            scene.setup().says("Nothing is missing");
        }
    }

    /// As near as four digits and a second.
    #[test]
    fn a_small_difference_is_one() {
        for terms in [
            json!({ "price_gpu": 0.4201, "price_min_bid": 0.1, "end_date": ENDS }),
            json!({ "price_gpu": 0.42, "price_min_bid": 0.1001, "end_date": ENDS }),
            json!({ "price_gpu": 0.42, "price_min_bid": 0.1, "end_date": ENDS + 1 }),
        ] {
            let scene = Scene::new();
            scene.vast.list_with(terms.clone());
            scene.is_set_up("change");
            assert_eq!(scene.vast.listings().len(), 1, "{terms}");
        }
    }

    /// Runs `step` once Vast has shown the machine for the last time before a listing
    /// is sent.
    fn at_the_last_look(
        vast: &vastdouble::Double,
        host: SimulatedHost,
        step: impl FnOnce(&vastdouble::Double, &SimulatedHost) + Send + 'static,
    ) {
        vast.after_machine(move |vast| {
            let is_begun = record(&host).changes.iter().any(|row| row.is_listing());
            match is_begun {
                true => step(vast, &host),
                false => at_the_last_look(vast, host, step),
            }
        });
    }

    #[test]
    fn a_hold_that_comes_at_the_last_look_stops_a_listing_and_a_change() {
        for (listing, there) in [("create", None), ("change", Some(listed()))] {
            let scene = Scene::new();
            scene.is_set_up("later");
            if let Some(there) = &there {
                scene.vast.list_with(there.clone());
            }
            at_the_last_look(&scene.vast, scene.host.clone(), |_, host| {
                support::hold(host);
            });
            let run = scene.answer(listing).setup();
            assert_eq!(run.exit, Exit::Failed, "{listing}: {}", run.text());
            run.says("this could offer a GPU that someone has");
            assert!(scene.vast.listings().is_empty(), "{listing}");
            assert_eq!(scene.vast.listing(), there);
        }
    }

    /// Whatever somebody else does after the plan was looked at for the last time as a
    /// whole, the listing is looked at once more by itself.
    #[test]
    fn a_change_by_somebody_else_right_before_it_is_sent_is_left() {
        let theirs = json!({ "price_gpu": 9.0, "price_min_bid": 0.2, "end_date": ENDS });
        // One value alone, which is none of the first three.
        let mut whole = listed();
        (whole["price_disk"], whole["credit_discount_max"]) = (json!(0.1), json!(0));
        let (mut disk, mut discount) = (whole.clone(), whole.clone());
        disk["price_disk"] = json!(0.15);
        discount["credit_discount_max"] = json!(0.4);
        for (listing, there, theirs) in [
            ("create", None, theirs.clone()),
            ("change", Some(listed()), theirs),
            ("change", Some(whole.clone()), disk),
            ("change", Some(whole), discount),
        ] {
            let calls = {
                let scene = Scene::new();
                if let Some(there) = &there {
                    scene.vast.list_with(there.clone());
                }
                scene.is_set_up(listing);
                scene.host.calls()
            };
            // The row of the listing is written down, and then it is looked at.
            let last = calls.len() - 2;
            for (call, name) in calls.iter().enumerate().take(last) {
                let scene = Scene::new();
                if let Some(there) = &there {
                    scene.vast.list_with(there.clone());
                }
                let (vast, terms) = (scene.vast.machine(), theirs.clone());
                scene
                    .answer(listing)
                    .host
                    .before_call(call, move |_| vast.list_with(terms));
                let run = scene.setup();
                assert_ne!(run.exit, Exit::Ok, "{call} {name}: {}", run.text());
                assert!(scene.vast.listings().is_empty(), "{call} {name}");
                assert_eq!(scene.vast.listing(), Some(theirs.clone()));
            }
        }
    }

    #[test]
    fn an_uninstall_says_that_a_listing_may_be_there() {
        let scene = Scene::new();
        scene.vast.fault(|it| it.listing = Listing::MadeAndLost);
        scene
            .vast
            .fault(|it| it.listing_lag = Duration::from_secs(90));
        assert_eq!(scene.answer("create").setup().exit, Exit::Failed);
        let dry = scene.run(&["uninstall", "--dry-run"]);
        dry.says("the listing on Vast may be there");
        let run = scene.run(UNINSTALL);
        run.says("the listing on Vast, which may be there");
        assert!(!run.text().contains("stays: it cannot be undone"));
    }

    /// It is on record until the uninstall is through.
    #[test]
    fn a_stopped_uninstall_does_not_lose_a_listing_that_may_be_there() {
        for fault in [Fault::EndsBefore, Fault::EndsWithin, Fault::EndsAfter] {
            for call in 0.. {
                let scene = Scene::new();
                scene.vast.fault(|it| {
                    it.listing = Listing::MadeAndLost;
                    it.listing_lag = Duration::from_secs(900);
                });
                assert_eq!(scene.answer("create").setup().exit, Exit::Failed);
                scene.host.set_fault(call, fault);
                scene.run(UNINSTALL);
                if !scene.host.has_ended() {
                    assert!(call > 5);
                    break;
                }
                scene.host.restart();
                let has_record = !record(&scene.host).is_empty();
                let run = scene.run(UNINSTALL);
                // The last thing that goes is the record, and it goes once all is done.
                assert!(
                    !has_record
                        || run
                            .text()
                            .contains("which may be there: setup sent it or was"),
                    "{fault:?} {call}: {}",
                    run.text()
                );
            }
        }
    }

    #[test]
    fn a_listing_that_a_run_may_have_made_is_not_said_to_be_somebody_elses() {
        let scene = Scene::new();
        scene
            .vast
            .fault(|it| it.listing_lag = Duration::from_secs(60));
        assert_eq!(scene.answer("create").setup().exit, Exit::Failed);
        scene.clock.advance(Duration::from_secs(90));
        let run = scene.is_set_up("keep");
        run.says("a run of setup sent one or was about to, and this may be it");
        scene
            .run(&["uninstall", "--dry-run"])
            .says("this may be it");
    }

    /// Whether the second key is needed is known only once Vast has answered.
    #[test]
    fn a_lost_answer_does_not_ask_the_host_for_a_key_that_is_there() {
        let mut is_met = false;
        for first in 0..12 {
            let scene = Scene::new();
            scene.vast.fault(|it| it.fails = Some((first, 2)));
            let run = scene.answer("create").setup();
            if run.exit == Exit::Ok {
                continue;
            }
            assert_eq!(run.exit, Exit::Failed, "{first}: {}", run.text());
            is_met |= run
                .text()
                .contains("looked whether it needs the key `setup`");
            assert!(scene.vast.listings().is_empty(), "{first}");
            scene.is_set_up("create");
        }
        assert!(is_met);
    }

    #[test]
    fn a_minimum_bid_above_the_price_is_said() {
        let scene = Scene::new();
        assert!(
            !scene
                .answer("create")
                .run(DRY)
                .text()
                .contains("above your")
        );
        let text = answers("create").replace("minimum_bid: 0.10", "minimum_bid: 0.50");
        scene.host.put("/answers", &text);
        scene.run(DRY).says("It is above your price on demand");
    }

    #[test]
    fn a_yes_to_one_plan_sends_nothing_once_the_listing_is_another() {
        let digest = |scene: &Scene| {
            let text = scene.run(DRY).text();
            let (_, digest) = text.split_once("digest of this plan: ").expect("a digest");
            digest[..64].to_owned()
        };
        let scene = Scene::new();
        scene.vast.list_with(listed());
        let one = digest(scene.answer("change"));
        let mut other = listed();
        other["price_gpu"] = json!(0.51);
        scene.vast.list_with(other);
        assert_ne!(one, digest(&scene));
        let args = ["setup", "--answers", "/answers", "--yes", "--plan", &one];
        assert_eq!(scene.run(&args).exit, Exit::Attention);
        assert!(scene.vast.listings().is_empty());
    }
}

const REPAIR: &[&str] = &["repair", "--yes"];
const UNIT: &str = "/etc/systemd/system/hostmux.service";

/// The coordinator looks at the key's file, and Vast is not asked.
#[test]
fn a_key_that_is_gone_is_named_with_the_command_that_takes_a_new_one() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let asked = scene.vast.log().len();
    let kit = scene.kit();
    let look = || {
        let kept = kit.kept();
        let key = kept.iter().find(|(_, kept)| kept.step == "vast-key");
        key.expect("the step").1.look(&scene.host)
    };
    assert_eq!(look(), Finding::Holds);
    set_mode(&scene.host, KEY_FILE, 0o644);
    assert!(matches!(look(), Finding::Drifted(why) if why.contains("Others may have the key")));
    scene.host.break_down(KEY_FILE);
    assert!(matches!(look(), Finding::Unclear(_)));
    scene.host.mend();
    scene
        .host
        .change(|content| drop(content.items.remove(KEY_FILE)));
    assert!(matches!(look(), Finding::Drifted(why) if why.contains("hostmux setup")));

    let run = scene.run(REPAIR);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("Run `hostmux setup` again, with the key");
    let run = scene.run(&["status"]);
    assert_eq!(run.exit, Exit::Failed, "nobody answers at the socket");
    run.says("vast-key, which Vast needs, does not hold");
    run.says("`sudo hostmux setup`");
    assert_eq!(scene.vast.log().len(), asked, "Vast was asked");
    assert_eq!(scene.setup().exit, Exit::Ok);
    assert_eq!(look(), Finding::Holds);
}

const HOLDS: &str = "/var/lib/hostmux/holds.json";

/// Whether the coordinator runs, and does not end again and again.
fn is_up(host: &SimulatedHost) -> bool {
    (0..4).all(|_| host.service("hostmux").expect("a service").is_active)
}

fn restarts(host: &SimulatedHost) -> usize {
    let calls = host.calls();
    let is_one = |call: &&String| *call == "reload Coordinator";
    calls.iter().filter(is_one).count()
}

fn replace(content: &mut Content, path: &str, from: &str, to: &str) {
    let Some(Item::File(file)) = content.items.get_mut(path) else {
        panic!("{path}");
    };
    let text = String::from_utf8(file.bytes.clone()).expect("text");
    assert!(text.contains(from), "{text}");
    file.bytes = text.replace(from, to).into_bytes();
}

/// Changes a file, and leaves its owner and its rights.
fn alter(content: &mut Content, path: &str, change: impl FnOnce(&mut FileAt)) {
    match content.items.get_mut(path) {
        Some(Item::File(file)) => change(file),
        _ => panic!("{path}"),
    }
}

/// Has the settings name something else for one field.
fn set(content: &mut Content, field: &str, value: &str) {
    alter(content, SETTINGS, |file| {
        let mut settings: Value = serde_json::from_slice(&file.bytes).expect("JSON");
        settings[field] = Value::from(value);
        file.bytes = settings.to_string().into_bytes();
    });
}

// The ways out that the host is told.

fn sets_up_again(scene: &Scene) {
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
}

fn removes_the_key(scene: &Scene) {
    let host = &scene.host;
    host.change(|content| drop(content.items.remove(KEY_FILE)));
    sets_up_again(scene);
}

fn moves_the_settings_away(scene: &Scene) {
    let host = &scene.host;
    host.change(|content| drop(content.items.remove(SETTINGS)));
    sets_up_again(scene);
}

fn installs_the_program(scene: &Scene) {
    let program = SimulatedHost::ready().content().items["/usr/local/bin/hostmux"].clone();
    scene.host.change(|content| {
        let path = "/usr/local/bin/hostmux".to_owned();
        content.items.insert(path, program);
    });
}

/// The coordinator that runs is left until it stops by itself, or the host stops it.
fn begins_anew(scene: &Scene) {
    let recovers = || {
        let person = Typist {
            is_there: true,
            lines: ["yes".to_owned()].into(),
            ..Typist::default()
        };
        let args = &["repair", "--lost-holds"];
        run_at(&scene.clock, &scene.host, &scene.kit(), args, person, true)
    };
    let run = recovers();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("Leave it running");
    assert!(is_up(&scene.host));
    scene.host.run("hostmux", false).expect("it stops");
    // The service's own file is gone as well, which is another command's to put right.
    let run = recovers();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("The new file is there");
    run.says("the coordinator does not run yet");
    run.says("`hostmux repair` writes it");
    assert!(!run.text().contains("Nothing was changed"));
    scene
        .run(REPAIR)
        .says("`systemctl start hostmux` starts it");
    scene.host.run("hostmux", true).expect("it starts");
}

/// Vast's key is gone, the coordinator is stopped, and one that this build cannot connect has a
/// GPU. Setup says how to begin anew only if that would lead on and forget no number.
#[test]
fn nobody_is_told_to_begin_anew_where_vast_is_in_the_way() {
    type Edit = (&'static str, fn(&Scene));
    let changes: [Edit; 3] = [
        ("nothing", |_| {}),
        ("another number in the settings", |scene| {
            scene.host.change(|content| {
                let from = format!("\"machine\": {MACHINE}");
                replace(
                    content,
                    SETTINGS,
                    &from,
                    &format!("\"machine\": {OTHER_MACHINE}"),
                );
            });
        }),
        ("another number of the machine", |scene| {
            scene.host.put(NUMBER_FILE, &format!("{OTHER_MACHINE}\n"));
        }),
    ];
    for (what, changes) in changes {
        let scene = Scene::new();
        scene.is_set_up("later");
        support::hold(&scene.host);
        let book = scene.host.text(HOLDS).expect("the holds");
        scene.host.put(HOLDS, &book.replace("alpha", "omega"));
        scene.host.run("hostmux", false).expect("it stops");
        let key = scene.host.content().items[KEY_FILE].clone();
        scene
            .host
            .change(|content| drop(content.items.remove(KEY_FILE)));
        changes(&scene);
        scene.host.restart();

        let run = scene.setup();
        let text = run.text();
        assert_eq!(run.exit, Exit::Attention, "{what}: {text}");
        run.says(&format!(
            "`install -o hostmux -g hostmux -m 600 /dev/stdin {KEY_FILE}`"
        ));
        if what == "nothing" {
            run.says(&format!(
                "move {SETTINGS} away, and run `hostmux setup`. No GPU is protected from a double \
                 booking while the coordinator is stopped"
            ));
            moves_the_settings_away(&scene);
            continue;
        }
        assert!(!text.contains("json away"), "{what}: {text}");
        assert!(!text.contains("ove it away"), "{what}: {text}");
        run.says("Run `hostmux uninstall` first");

        // The key goes back by hand, the hold ends, and hostmux goes and comes back.
        scene
            .host
            .change(|content| drop(content.items.insert(KEY_FILE.to_owned(), key)));
        scene
            .setup()
            .says("`systemctl restart hostmux` starts it, also if it does not answer");
        scene.host.run("hostmux", true).expect("it starts");
        scene.host.put(HOLDS, &book_without_holds(&book));
        scene.host.restart();
        let run = scene.run(support::UNINSTALL);
        if what == "another number in the settings" {
            run.says(&format!(
                "{SETTINGS}: it was changed since. By hand: remove the file"
            ));
            scene
                .host
                .change(|content| drop(content.items.remove(SETTINGS)));
        }
        scene.host.restart();
        scene.run(support::UNINSTALL);
        assert!(scene.host.text(SETTINGS).is_none());
        scene.host.restart();
        sets_up_again(&scene);
    }
}

fn book_without_holds(book: &str) -> String {
    let mut book: Value = serde_json::from_str(book).expect("JSON");
    book["holds"] = json!([]);
    book.to_string()
}

/// What keeps a coordinator that runs from coming up again, what the host is told, the way
/// out that it is told, and how the host takes it.
struct Break {
    what: &'static str,
    breaks: fn(&mut Content),
    says: &'static str,
    way_out: &'static str,
    takes_it: fn(&Scene),
}

const BREAKS: &[Break] = &[
    Break {
        what: "no key",
        breaks: |it| drop(it.items.remove(KEY_FILE)),
        says: "vast.key is not there",
        way_out: "`hostmux setup` writes it, and needs the key",
        takes_it: sets_up_again,
    },
    Break {
        what: "a key that others read",
        breaks: |it| alter(it, KEY_FILE, |file| file.mode = 0o644),
        says: "vast.key: it must be a file that only its owner can read",
        way_out: "Remove it, and run `hostmux setup` again with the key",
        takes_it: removes_the_key,
    },
    Break {
        what: "a key of root's",
        breaks: |it| alter(it, KEY_FILE, |file| (file.uid, file.gid) = (0, 0)),
        says: "cannot use /etc/hostmux/vast.key",
        way_out: "Remove it, and run `hostmux setup` again with the key",
        takes_it: removes_the_key,
    },
    Break {
        what: "a damaged key",
        breaks: |it| replace(it, KEY_FILE, KEY, "two words"),
        says: "vast.key: it does not hold one key",
        way_out: "Remove it, and run `hostmux setup` again with the key",
        takes_it: removes_the_key,
    },
    Break {
        what: "a mistyped setting",
        breaks: |it| replace(it, SETTINGS, "never_displace", "never_displaces"),
        says: "coordinator.json",
        way_out: "move the file away first",
        takes_it: moves_the_settings_away,
    },
    Break {
        what: "a step that is not known",
        breaks: |it| replace(it, SETTINGS, "vast-key", "planted-key"),
        says: "names a step that this build",
        way_out: "move the file away first",
        takes_it: moves_the_settings_away,
    },
    Break {
        what: "a directory that the service cannot write",
        breaks: |it| set(it, "state_directory", "/srv/planted"),
        says: "`state_directory` is not /var/lib/hostmux",
        way_out: "move the file away first",
        takes_it: moves_the_settings_away,
    },
    Break {
        what: "a socket that the service cannot make",
        breaks: |it| set(it, "socket", "/srv/planted.sock"),
        says: "`socket` is not right in the directory of /run/hostmux/hostmux.sock",
        way_out: "move the file away first",
        takes_it: moves_the_settings_away,
    },
    Break {
        what: "settings that only root reads",
        breaks: |it| alter(it, SETTINGS, |file| file.mode = 0o600),
        says: "cannot use /etc/hostmux/coordinator.json",
        way_out: "`hostmux setup` writes the settings anew",
        takes_it: sets_up_again,
    },
    Break {
        what: "no program",
        breaks: |it| drop(it.items.remove("/usr/local/bin/hostmux")),
        says: "this program is not at /usr/local/bin/hostmux",
        way_out: "Put it there with",
        takes_it: installs_the_program,
    },
    Break {
        what: "another build",
        breaks: |it| match it.items.get_mut("/usr/local/bin/hostmux") {
            Some(Item::Program { build, .. }) => "other".clone_into(build),
            _ => panic!("the program"),
        },
        says: "another build of hostmux",
        way_out: "Put it there with",
        takes_it: installs_the_program,
    },
    Break {
        what: "a program that the service cannot reach",
        breaks: |it| {
            let closed = Item::Directory(0o700, 0, 0);
            it.items.insert("/usr/local/bin".to_owned(), closed);
        },
        says: "because of the rights of /usr/local/bin",
        way_out: "`chmod 755 /usr/local/bin`",
        takes_it: |scene| {
            scene.host.change(|content| {
                let open = Item::Directory(0o755, 0, 0);
                content.items.insert("/usr/local/bin".to_owned(), open);
            });
        },
    },
    Break {
        what: "damaged holds",
        breaks: |it| alter(it, HOLDS, |file| file.bytes = b"{ damaged".to_vec()),
        says: "holds.json, which has every hold, cannot be used",
        way_out: "While a coordinator runs, leave it running",
        takes_it: begins_anew,
    },
    Break {
        what: "no holds",
        breaks: |it| drop(it.items.remove(HOLDS)),
        says: "holds.json, which has every hold, is not there",
        way_out: "While a coordinator runs, leave it running",
        takes_it: begins_anew,
    },
    Break {
        what: "a lock of root's",
        breaks: |it| {
            let lock = FileAt {
                bytes: Vec::new(),
                mode: 0o600,
                uid: 0,
                gid: 0,
            };
            let path = "/var/lib/hostmux/lock".to_owned();
            it.items.insert(path, Item::File(lock));
        },
        says: "cannot use /var/lib/hostmux/lock",
        way_out: "`chown hostmux:hostmux /var/lib/hostmux/lock && chmod 600",
        takes_it: |scene| {
            scene.host.change(|content| {
                alter(content, "/var/lib/hostmux/lock", |file| {
                    (file.uid, file.gid) = (997, 997);
                });
            });
        },
    },
    Break {
        what: "no group docker",
        breaks: |it| replace(it, "/etc/group", "docker:", "docked:"),
        says: "no group docker",
        way_out: "`groupadd --system docker` makes it",
        takes_it: |scene| {
            scene
                .host
                .change(|content| replace(content, "/etc/group", "docked:", "docker:"));
        },
    },
];

/// A coordinator that runs has read its settings, its key and its holds. If a start would
/// fail on what is on the disk now, or forget who has a GPU, nothing that starts it again is
/// done. The host is told a way out, and it works.
#[test]
fn a_repair_never_stops_a_coordinator_that_could_not_come_back() {
    for it in BREAKS {
        let what = it.what;
        let scene = Scene::new();
        scene.is_set_up("later");
        // While every step holds, what is wrong with the next start is told all the same.
        scene.host.change(it.breaks);
        for args in [REPAIR, &["repair", "--dry-run"]] {
            let run = scene.run(args);
            assert_eq!(run.exit, Exit::Attention, "{what}: {}", run.text());
            run.says(match what {
                "another build" => {
                    "this copy of hostmux cannot tell whether it would come up again"
                }
                _ => "the coordinator runs, and would not come up again",
            });
            run.says(it.says);
        }
        scene
            .host
            .change(|content| drop(content.items.remove(UNIT)));
        scene.host.restart();
        for args in [&["repair", "--dry-run"], REPAIR] {
            let run = scene.run(args);
            assert_eq!(run.exit, Exit::Attention, "{what}: {}", run.text());
            run.says(
                "machine-service: this starts the coordinator again, and it would not come up",
            );
            run.says(it.says);
            run.says(it.way_out);
            assert!(!run.text().contains("planted"), "{what}: {}", run.text());
            // The settings are not what is wrong then.
            let is_of_settings = run.text().contains("move the file away first");
            assert!(
                !what.contains("key") || !is_of_settings,
                "{what}: {}",
                run.text()
            );
        }
        assert_eq!(restarts(&scene.host), 0, "{what}");
        assert!(is_up(&scene.host), "{what}");
        assert!(scene.host.text(UNIT).is_none(), "{what}");

        (it.takes_it)(&scene);
        let run = scene.run(REPAIR);
        assert_eq!(run.exit, Exit::Ok, "{what}: {}", run.text());
        assert!(scene.host.text(UNIT).is_some(), "{what}");
        assert_eq!(scene.kit().comes_up(&scene.host, &[]), Ok(()), "{what}");
        assert!(is_up(&scene.host), "{what}");
    }

    // One that does not run loses nothing.
    let scene = Scene::new();
    scene.is_set_up("later");
    scene.host.change(|content| {
        content.items.remove(KEY_FILE);
        content.items.remove(UNIT);
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_active = false;
    });
    let run = scene.run(REPAIR);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    assert!(scene.host.text(UNIT).is_some(), "{}", run.text());
}

/// Vast still says who rents there, and how much hostmux blocks.
#[test]
fn a_way_back_shows_what_vast_says() {
    let scene = Scene::new();
    scene.is_set_up("later");
    scene.host.run("hostmux", false).expect("it stops");
    scene
        .host
        .change(|content| drop(content.items.remove(HOLDS)));
    scene.vast.list(false);
    scene.vast.rent_through(1, Class::OnDemand);
    let args = &["repair", "--lost-holds", "--dry-run"];
    let run = scene.run(args);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Vast: 1 of 2 GPUs have a renter there, and hostmux blocks 0");
    scene.vast.fault(|faults| faults.status = Some(500));
    scene.run(args).says("Vast: it cannot be told");
}

/// A build without Vast would refuse the settings that the running one reads.
#[test]
fn a_repair_by_a_build_without_vast_leaves_the_coordinator_alone() {
    let scene = Scene::new();
    scene.is_set_up("later");
    scene
        .host
        .change(|content| drop(content.items.remove(UNIT)));
    scene.host.restart();
    let list = list::read(include_str!("../marketplaces.yaml")).expect("the list");
    let kit = Kit::new(list, |_| false, Vec::new());
    let nobody = Typist::default();
    let run = run_at(&scene.clock, &scene.host, &kit, REPAIR, nobody, true);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("this build of hostmux has no adapter for");
    assert_eq!(restarts(&scene.host), 0);
    assert!(is_up(&scene.host));
}

/// Setup puts back the service, the key and the settings one after the other. The
/// coordinator that runs is started again once a start succeeds, and not before, wherever
/// the run is cut off.
#[test]
fn setup_never_stops_a_coordinator_that_could_not_come_back() {
    let all = [UNIT, KEY_FILE, SETTINGS];
    for which in 1..8 {
        let gone: Vec<&str> = (0..3)
            .filter(|at| which >> at & 1 == 1)
            .map(|at| all[at])
            .collect();
        // The coordinator read what is there after it was written last, whatever run did that.
        let is_read = |calls: &[String], when: &str| {
            let last = |is_one: &dyn Fn(&String) -> bool| calls.iter().rposition(is_one);
            let written = last(&|call| all.iter().any(|path| *call == format!("write {path}")));
            let read = last(&|call| call == "reload Coordinator");
            assert!(read >= written, "{when}: {calls:?}");
        };
        let broken = || {
            let scene = Scene::new();
            scene.is_set_up("later");
            scene.host.change(|content| {
                content.items.retain(|path, _| !gone.contains(&&**path));
            });
            scene.host.restart();
            scene
        };
        let scene = broken();
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Ok, "{gone:?}: {}", run.text());
        assert!(is_up(&scene.host), "{gone:?}");
        assert_eq!(restarts(&scene.host), 1, "{gone:?}");
        for call in 0..scene.host.calls().len() {
            for fault in [Fault::FailsBefore, Fault::EndsBefore, Fault::EndsAfter] {
                let scene = broken();
                scene.host.set_fault(call, fault);
                let cut = scene.setup();
                let mut calls = scene.host.calls();
                if fault == Fault::EndsBefore {
                    // It was not made.
                    calls.pop();
                }
                scene.host.restart();
                let when = format!("{gone:?}, {fault:?} at {call}: {}", cut.text());
                assert!(is_up(&scene.host), "{when}");
                let again = scene.setup();
                assert_eq!(again.exit, Exit::Ok, "{when}\n{}", again.text());
                assert!(is_up(&scene.host), "{when}");
                calls.extend(scene.host.calls());
                is_read(&calls, &when);
            }
        }
    }
}

/// What setup does not put right is in the way before anybody says yes.
#[test]
fn setup_says_before_the_yes_that_the_coordinator_would_not_come_back() {
    let scene = Scene::new();
    scene.is_set_up("later");
    scene.host.put(HOLDS, "{ damaged");
    scene
        .host
        .change(|content| drop(content.items.remove(UNIT)));
    scene.host.restart();
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("it would not come up: /var/lib/hostmux/holds.json");
    assert_eq!(scene.host.calls(), [""; 0]);
    assert!(is_up(&scene.host));
}

/// The start was left to the step that writes the settings, and somebody put them back
/// before its turn. The coordinator still starts again.
#[test]
fn a_start_that_was_put_off_is_made_up_for() {
    let scene = Scene::new();
    scene.is_set_up("later");
    let settings = scene.host.content().items[SETTINGS].clone();
    scene.host.change(|content| {
        content.items.remove(UNIT);
        content.items.remove(SETTINGS);
    });
    let copy = SimulatedHost::ready();
    copy.change(|content| *content = scene.host.content());
    copy.restart();
    // The coordinator of the copy names nobody but Vast.
    copy.set_coordinator(Some(Arc::new(|_, _, _| {
        Ok((200, json!({ "other_marketplaces": ["vast"] })))
    })));
    let nobody = Typist::default();
    run_at(
        &scene.clock,
        &copy,
        &scene.kit(),
        support::SETUP,
        nobody,
        true,
    );
    let calls = copy.calls();
    let write = format!("write {UNIT}");
    let at = calls.iter().position(|call| *call == write);
    scene.host.restart();
    scene
        .host
        .before_call(at.expect("the unit") + 1, move |content| {
            content.items.insert(SETTINGS.to_owned(), settings);
        });
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert_eq!(restarts(&scene.host), 1, "{:?}", scene.host.calls());
    assert!(is_up(&scene.host));
    // Nothing is owed any more.
    scene.host.restart();
    assert_eq!(scene.setup().exit, Exit::Ok);
    assert_eq!(scene.host.calls(), [""; 0]);
}

/// The key's file is as it was when its owner is gone. Nobody else has seen it.
#[test]
fn the_coordinators_user_is_put_back_beside_its_key() {
    let scene = Scene::new();
    scene.is_set_up("later");
    for table in ["/etc/passwd", "/etc/group"] {
        let rows = scene.host.text(table).expect("a table");
        let rows = rows.lines().filter(|row| !row.starts_with("hostmux:"));
        let rows: Vec<&str> = rows.collect();
        scene.host.put(table, &(rows.join("\n") + "\n"));
    }
    let dry = scene.run(&["repair", "--dry-run"]);
    dry.says("the user hostmux, whom /etc/hostmux/vast.key belongs to, is not there");
    assert!(!dry.text().contains("Others may have"), "{}", dry.text());
    let run = scene.run(REPAIR);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert!(is_up(&scene.host));
}

/// Setup was cut off after it wrote the key and before the coordinator had read it.
fn with_an_unread_key() -> Scene {
    let scene = Scene::new();
    scene.is_set_up("later");
    let gone = || {
        let host = &scene.host;
        host.change(|content| drop(content.items.remove(KEY_FILE)));
        host.restart();
    };
    gone();
    scene.setup();
    let calls = scene.host.calls();
    let write = format!("write {KEY_FILE}");
    let written = calls.iter().position(|call| *call == write);
    gone();
    scene
        .host
        .set_fault(written.expect("the key"), Fault::EndsAfter);
    scene.setup();
    scene.host.restart();
    assert!(scene.host.text(KEY_FILE).is_some());
    scene
}

/// A key that a cut-off setup wrote is nothing that a coordinator which runs has read. Every
/// command says so, and the next setup makes up for it without asking for the key again.
#[test]
fn a_key_that_the_coordinator_has_not_read_is_told_and_made_up_for() {
    let scene = with_an_unread_key();
    // The host closed it further, which every step takes.
    scene
        .host
        .change(|content| alter(content, KEY_FILE, |file| file.mode = 0o400));
    let run = scene.run(REPAIR);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("before the coordinator had read /etc/hostmux/vast.key. `hostmux setup` goes on");
    assert_eq!(restarts(&scene.host), 0);
    // The key is not where the answers say any more, and nobody needs it.
    scene
        .host
        .change(|content| drop(content.items.remove("/keys/coordinator")));
    let run = scene.setup();
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert_eq!(restarts(&scene.host), 1);
    assert_eq!(scene.run(REPAIR).exit, Exit::Ok);
}

/// The coordinator would not come back with a key that it cannot read, or that somebody else
/// can. Setup starts nothing for one, also if it became so after the plan.
#[test]
fn an_unread_key_that_is_no_good_starts_nothing() {
    let changes: [fn(&mut FileAt); 5] = [
        |file| file.mode = 0,
        |file| file.mode = 0o200,
        |file| file.mode = 0o640,
        |file| file.mode = 0o604,
        |file| file.uid = 0,
    ];
    for (at, change) in changes.into_iter().enumerate() {
        for is_after_the_plan in [false, true] {
            let scene = with_an_unread_key();
            let host = &scene.host;
            match is_after_the_plan {
                true => host.before_call(0, move |content| alter(content, KEY_FILE, change)),
                false => host.change(|content| alter(content, KEY_FILE, change)),
            }
            let run = scene.setup();
            let when = format!("{at} {is_after_the_plan}: {}", run.text());
            assert_ne!(run.exit, Exit::Ok, "{when}");
            assert_eq!(restarts(host), 0, "{when}");
            assert!(is_up(host), "{when}");
        }
    }
}

/// A command as Vast's console gives it, with a key that is made up.
const INSTALLS: &str = "wget https://console.vast.ai/install -O install; sudo python3 install \
                        planted0installer0key01 --interactive; history -d $((HISTCMD-1))";
const INSTALL_KEY: &str = "planted0installer0key01";
const INSTALLER: &[u8] = b"#!/usr/bin/env python3\n# a double of Vast's installer\n";

/// How the double of Vast's script ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ends {
    Well,
    /// Before it writes anything.
    RefusesPasswords,
    /// After it registered the machine, and before Docker.
    WithoutDocker,
    /// The same, with Docker's files moved aside.
    WithFilesAside,
    /// Its service was started and was not seen to work.
    WaitingInVain,
    /// With all of it there but the service.
    WithoutService,
    /// The same but Docker's own.
    WithoutDockersService,
    /// Well, and only the end of what it said can be read.
    WellAndCut,
}

/// Has Vast's installer do what the text of the real one does, in its order: the number is there
/// long before the end, nearly every failure ends with status 0, and the reason is in its log.
fn plays(host: &SimulatedHost, ends: Ends) {
    host.set_installer(Arc::new(move |content: &mut Content, args: &[String]| {
        // What it can see of itself: nobody but root reads it or its directory.
        let mode = |path: &str| content.items.get(path).map(|it| format!("{it:?}"));
        let is_own = mode("/var/lib/hostmux-setup/work")
            == Some(format!("{:?}", Item::Directory(0o700, 0, 0)))
            && matches!(&content.items.get("/var/lib/hostmux-setup/work/install"),
                Some(Item::File(it)) if (it.mode, it.uid) == (0o600, 0));
        assert!(is_own, "others can read it");
        play(content, &args[1], ends)
    }));
}

fn play(content: &mut Content, key: &str, ends: Ends) -> Ended {
    let begun = "\u{1b}[32m=> Begin vast host software install\n\u{1b}[m";
    let failed = |said: &str, reason: &str| Ended {
        log: format!(
            "[2026-12-31 10:00:00+00:00 UTC] process_open():355: Popen(['x', '{key}'])\n\
             E: apt's own words\n[2026-12-31 10:00:01+00:00 UTC] <module>():2036: Traceback \
             (most recent call last):\n  File \"/var/lib/hostmux-setup/work/install\", line 1652, \
             in <module>\n    docker_install(args.allow_partitioning)\n{reason}\n\n"
        ),
        ..hostmux::engine::simulated::ended(
            0,
            &format!(
                "{begun}{said}\n\u{1b}[33;1m Install failed. Relevant logs have been put \
                 into\n\u{1b}[33;1m the file \
                 /var/lib/hostmux-setup/work/vastai_install_logs.tar.gz.\u{1b}[m"
            ),
        )
    };
    if ends == Ends::RefusesPasswords {
        return failed(
            "\u{1b}[31m=> SSH password login is enabled on this machine.\n   Vast.ai machines must \
             accept SSH public keys only.\n\u{1b}[m",
            "InstallFailed: SSH password login is enabled; refusing to install.",
        );
    }
    let mut put = |path: &str, item: Item| drop(content.items.insert(path.to_owned(), item));
    put("/var/lib/vastai_kaalia", Item::Directory(0o755, 0, 0));
    let number = Item::File(FileAt {
        bytes: format!("{MACHINE}").into_bytes(),
        mode: 0o644,
        uid: 0,
        gid: 0,
    });
    put(NUMBER_FILE, number);
    let mut service = SimulatedHost::ready().content().services["docker"];
    service.is_active = false;
    content.services.insert("vastai".to_owned(), service);
    let mut log = |text: &str| {
        let file = Item::File(FileAt {
            bytes: text.as_bytes().to_vec(),
            mode: 0o644,
            uid: 0,
            gid: 0,
        });
        content.items.insert(SERVICES_LOG.to_owned(), file);
    };
    match ends {
        Ends::WaitingInVain => log("connecting\n"),
        Ends::Well | Ends::WithoutService | Ends::WithoutDockersService | Ends::WellAndCut => {
            log("connecting\nsending 1\n")
        }
        _ => {}
    }
    if ends == Ends::WithFilesAside {
        put_aside(content);
    }
    if matches!(ends, Ends::WithoutDocker | Ends::WithFilesAside) {
        return failed(
            "=> Install docker",
            "InstallFailed: Failed to mount /var/lib/docker/",
        );
    }
    let ready = SimulatedHost::ready().content();
    let runtime = "/usr/bin/nvidia-container-runtime";
    let program = ready.items[runtime].clone();
    content.items.insert(runtime.to_owned(), program);
    content.commands.extend(ready.commands);
    let mut docker = ready.services["docker"];
    docker.is_active = ends != Ends::WithoutDockersService;
    content.services.insert("docker".to_owned(), docker);
    service.is_active = ends != Ends::WithoutService;
    content.services.insert("vastai".to_owned(), service);
    match ends {
        Ends::WaitingInVain => failed("Waiting timed out", "InstallFailed"),
        _ => Ended {
            is_cut: ends == Ends::WellAndCut,
            ..hostmux::engine::simulated::ended(
                0,
                &format!(
                    "{begun}=> Done!\n\n    Now go to https://vast.ai/list to set your\nfinish"
                ),
            )
        },
    }
}

const SERVICES_LOG: &str = "/var/lib/vastai_kaalia/kaalia.log";
const ASIDE: &str = "/var/lib/docker-temporarily-renamed";

fn put_aside(content: &mut Content) {
    let directory = Item::Directory(0o755, 0, 0);
    content.items.insert(ASIDE.to_owned(), directory);
}

/// A machine without Vast's software, Docker and the toolkit, and with a driver.
fn without_vast() -> Scene {
    let scene = Scene::new();
    let host = &scene.host;
    for path in [NUMBER_FILE, "/var/lib/vastai_kaalia"] {
        host.change(|content| drop(content.items.remove(path)));
    }
    host.change(|content| {
        content.items.remove("/usr/bin/nvidia-container-runtime");
        content.commands.remove("docker");
        content.services.remove("docker");
        content.commands.remove("nvidia-container-runtime");
        // What Vast's installer needs of Ubuntu, which a fresh machine has here.
        let fresh = SimulatedHost::fresh().content();
        content.commands.extend(fresh.commands);
        content.packages.extend(fresh.packages);
    });
    let answers = answers("later").replace(
        "    keys:\n",
        "    ports: 40000-40200\n    keys:\n      install_command: { variable: VAST_COMMAND }\n",
    );
    let answers = format!("{answers}accept_installs: [install-vast]\n");
    host.put("/answers", &answers);
    host.set_variable("VAST_COMMAND", INSTALLS);
    plays(host, Ends::Well);
    let location = format!("Location: {}/store/installer", scene.vast.address());
    scene.vast.put_page("/install", 301, &location, b"", false);
    scene
        .vast
        .put_page("/store/installer", 200, "", INSTALLER, false);
    scene
}

/// Vast's own installer is fetched for the plan, run as the plan says and followed by the setup
/// that there was before.
#[test]
fn vasts_own_installer_is_run_and_setup_goes_on() {
    let scene = without_vast();
    let shown = scene.run(&["check", "--answers", "/answers"]);
    assert_eq!(shown.exit, Exit::Ok, "{}", shown.text());
    let command = "python3 install <your install_command> --ports 40000 40200";
    shown.says(command);
    shown.says(&hostmux::digest::sha256(INSTALLER));
    shown.says("It CHANGES DOCKER'S STORAGE AND YOUR DISKS");
    assert_eq!(scene.host.ran(), [""; 0]);
    assert_eq!(scene.vast.log(), [], "Vast's API is not asked");

    let part = scene.setup();
    assert_eq!(part.exit, Exit::Attention, "{}", part.text());
    part.says("This part of setup is done");
    assert_eq!(
        scene.host.ran(),
        ["install", INSTALL_KEY, "--ports", "40000", "40200"]
    );
    // Once for each run, the check and the setup.
    let asked = ["/install", "/store/installer"];
    assert_eq!(scene.vast.pages_asked(), [asked, asked].concat());
    for item in scene.host.content().items.values() {
        if let Item::File(file) = item {
            assert!(!String::from_utf8_lossy(&file.bytes).contains(INSTALL_KEY));
        }
    }
    assert!(!format!("{}{}", shown.text(), part.text()).contains(INSTALL_KEY));

    // The number is of a machine that Vast knows, so the rest goes as it always did.
    let rest = scene.setup();
    assert_eq!(rest.exit, Exit::Ok, "{}", rest.text());
    assert!(!rest.text().contains("Run Vast's own installer"));
    let undone = scene.run(UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    undone.says("hostmux cannot undo what Vast's installer did");
}

/// A file that is cut, wrong or from somebody else is no installer, and nothing is run.
#[test]
fn an_installer_that_did_not_come_from_vast_whole_is_not_run() {
    let long = [b"#!/bin/sh\n".to_vec(), vec![b'a'; 3 << 20]].concat();
    type Page<'a> = (&'a str, u16, &'a str, &'a [u8], bool, &'a str);
    let cases: [Page<'_>; 9] = [
        (
            "/store/installer",
            200,
            "",
            INSTALLER,
            true,
            "cannot be fetched from",
        ),
        (
            "/store/installer",
            200,
            "",
            b"<!DOCTYPE html>",
            false,
            "is no script",
        ),
        ("/store/installer", 200, "", b"", false, "is no script"),
        (
            "/store/installer",
            200,
            "",
            b"#!\xff\xfe",
            false,
            "is no script",
        ),
        (
            "/store/installer",
            200,
            "",
            &long,
            false,
            "cannot be fetched from",
        ),
        (
            "/store/installer",
            503,
            "",
            b"",
            false,
            "answered with status 503",
        ),
        (
            "/store/installer",
            302,
            "Location: /install",
            b"",
            false,
            "with status 302",
        ),
        (
            "/install",
            302,
            "Location: https://s3.amazonaws.com/public.vast.ai.example/x",
            b"",
            false,
            "sent hostmux on for Vast's installer to a place that is not known",
        ),
        ("/install", 302, "", b"", false, "a place that is not known"),
    ];
    for (path, status, header, body, is_cut, says) in cases {
        let scene = without_vast();
        scene.vast.put_page(path, status, header, body, is_cut);
        let before = scene.host.content();
        let stopped = scene.setup();
        assert_eq!(stopped.exit, Exit::Failed, "{says}: {}", stopped.text());
        stopped.says(says);
        assert_eq!(scene.host.ran(), [""; 0]);
        assert_eq!(scene.host.calls(), [""; 0]);
        support::assert_same(&scene.host.content(), &before, says);
    }
}

/// The step in the record, if it is there.
fn installs(scene: &Scene) -> Option<State> {
    let rows = record(&scene.host).changes;
    let row = rows.iter().find(|row| row.step == "install-vast");
    row.map(|row| row.state)
}

/// Vast's script ends with status 0 after most failures, and the machine's number is there by
/// then. That is no success: the reason is said, and Vast's installer is offered again and not
/// another Docker.
#[test]
fn an_installer_of_vasts_that_failed_is_never_taken_as_done() {
    for (ends, reason) in [
        (
            Ends::RefusesPasswords,
            "=> SSH password login is enabled on this machine.",
        ),
        (
            Ends::WithoutDocker,
            "InstallFailed: Failed to mount /var/lib/docker/",
        ),
        (Ends::WithFilesAside, "there is no `docker`"),
        (Ends::WaitingInVain, "it did not say `finish`"),
        (Ends::WithoutService, "the service `vastai` does not run"),
        (
            Ends::WithoutDockersService,
            "the service `docker` does not run",
        ),
        (Ends::WellAndCut, "it said more than hostmux reads"),
    ] {
        let scene = without_vast();
        plays(&scene.host, ends);
        // Also with a number that an earlier try left.
        if ends == Ends::WithoutDocker {
            let mut before = scene.host.content();
            play(&mut before, "x", Ends::WithoutDocker);
            scene.host.change(|content| *content = before);
        }
        let failed = scene.setup();
        assert_eq!(failed.exit, Exit::Failed, "{ends:?}: {}", failed.text());
        failed.says("hostmux cannot tell that it did");
        failed.says(reason);
        assert!(!failed.text().contains("part of setup is done"));
        // What is said of the way back is true.
        failed.says("is yours to put back. On this machine");
        assert!(!failed.text().contains(".."), "{}", failed.text());
        failed.says("again to go on. `hostmux uninstall` does not remove what was installed");
        assert!(!failed.text().contains("undo it all"));
        assert_eq!(installs(&scene), Some(State::Started), "{ends:?}");
        // The cause is shown, and neither the key, a place in Python nor a file that is gone.
        for hidden in [
            INSTALL_KEY,
            "vastai_install_logs",
            "docker_install(",
            "[33;1m",
        ] {
            assert!(
                !failed.text().contains(hidden),
                "{hidden}: {}",
                failed.text()
            );
        }
        let ended_well = [
            Ends::WithoutService,
            Ends::WithoutDockersService,
            Ends::WellAndCut,
        ];
        if !ended_well.contains(&ends) {
            failed.says("Popen(['x', '(hidden)'])");
            failed.says("E: apt's own words");
            failed.says("Install failed. / The end of its log:");
        }

        plays(&scene.host, Ends::Well);
        let again = scene.setup();
        assert!(!again.text().contains("Install Docker"), "{}", again.text());
        // One that did all of its work and could not be seen to is not run again.
        let is_offered = again
            .text()
            .contains("This is Vast's installer as it came from");
        let is_due = !matches!(
            ends,
            Ends::WellAndCut
                | Ends::WithFilesAside
                | Ends::WaitingInVain
                | Ends::WithoutDockersService
                | Ends::WithoutService
        );
        assert_eq!(is_offered, is_due, "{ends:?}: {}", again.text());
        match ends {
            Ends::WithFilesAside => {
                again.says("moved Docker's files to /var/lib/docker-temporarily-renamed");
                assert_eq!(again.exit, Exit::Attention);
                assert_eq!(installs(&scene), Some(State::Started));
                scene
                    .host
                    .change(|content| drop(content.items.remove(ASIDE)));
                scene.setup().says("This part of setup is done");
            }
            // It has reached Vast, so it is there, and a service is stopped.
            Ends::WithoutDockersService | Ends::WithoutService => {
                assert_eq!(again.exit, Exit::Attention);
                again.says("does not run. `systemctl status vastai docker` says why");
                again.says("`sudo systemctl start docker vastai`");
                assert_eq!(installs(&scene), Some(State::Started));
                scene.host.change(|content| {
                    for name in ["docker", "vastai"] {
                        content.services.get_mut(name).expect("it").is_active = true;
                    }
                });
                scene.setup().says("This part of setup is done");
            }
            // All of it runs, and nothing says that it reached Vast.
            Ends::WaitingInVain => {
                assert_eq!(again.exit, Exit::Attention);
                again.says("hostmux cannot tell whether all of it is done");
                assert_eq!(installs(&scene), Some(State::Started));
                scene.host.put(SERVICES_LOG, "connecting\nsending 1\n");
                scene.setup().says("This part of setup is done");
            }
            _ => {
                assert_eq!(again.exit, Exit::Attention, "{}", again.text());
                again.says("This part of setup is done");
            }
        }
        assert_eq!(scene.setup().exit, Exit::Ok);
        assert!(installs(&scene) != Some(State::Started), "{ends:?}");
    }
}

/// A run that was taken as failed, on a machine that works by now, and has rentals.
fn works_after_all() -> Scene {
    let scene = without_vast();
    plays(&scene.host, Ends::WithoutService);
    assert_eq!(scene.setup().exit, Exit::Failed);
    scene.host.change(|content| {
        for name in ["docker", "vastai"] {
            if let Some(service) = content.services.get_mut(name) {
                service.is_active = true;
            }
        }
        let renters = ("C.1234".to_owned(), "nvidia".to_owned());
        content.containers.extend([renters]);
    });
    scene
}

/// Vast's service writes into its log for as long as it runs. Whatever is in it, a machine that
/// runs gets no installer, and nobody is told to remove a renter's container.
#[test]
fn a_machine_of_vasts_that_works_is_seen_whatever_its_log_says() {
    let filler = "health check\n".repeat(200_000);
    for (log, is_sure) in [
        (format!("connecting\nsending 1\n{filler}"), true),
        (format!("{filler}sending 9\n"), true),
        (format!("{filler}sending 9\n{filler}"), false),
        ("connecting\n".to_owned(), false),
    ] {
        let scene = works_after_all();
        scene.host.put(SERVICES_LOG, &log);
        let before = scene.host.content();
        let run = scene.setup();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        assert!(!run.text().contains("as it came from"), "{}", run.text());
        assert!(!run.text().contains("Remove"), "{}", run.text());
        if is_sure {
            run.says("This part of setup is done");
        } else {
            run.says("hostmux cannot tell whether all of it is done");
            run.says("wait some minutes and run setup again");
            run.says("run Vast's command yourself");
            run.says("`sudo hostmux uninstall`, which forgets that the installer began");
            support::assert_same(&scene.host.content(), &before, "nothing is changed");
            // The way that it names.
            assert_eq!(scene.run(UNINSTALL).exit, Exit::Ok);
        }
        let last = scene.setup();
        assert_eq!(last.exit, Exit::Ok, "{}", last.text());
        assert!(scene.host.content().containers.contains_key("C.1234"));
        assert_eq!(scene.host.ran()[0], "install");
    }
}

/// Vast's software of which something is missing. Its installer is offered only if its service
/// neither runs nor has ever reached Vast, and beside a renter's container not even then.
#[test]
fn vasts_installer_is_not_offered_over_what_works_or_has_worked() {
    type Takes = fn(&mut Content);
    let without: [(Takes, &str); 4] = [
        (
            |content| drop(content.items.remove(NUMBER_FILE)),
            "But /var/lib/vastai_kaalia/machine_num_id is not there",
        ),
        (
            |content| assert!(content.commands.remove("docker")),
            "But there is no `docker`",
        ),
        (
            |content| content.services.get_mut("docker").expect("it").is_active = false,
            "But the service `docker` does not run",
        ),
        (
            |content| content.services.get_mut("vastai").expect("it").is_active = false,
            "But the service `vastai` does not run",
        ),
    ];
    let offer = "This is Vast's installer as it came from";
    for (take, says) in without {
        for (log, runs) in [
            ("sending 1\n", true),
            ("sending 1\n", false),
            ("connecting\n", true),
            ("connecting\n", false),
        ] {
            for has_containers in [false, true] {
                let scene = works_after_all();
                scene.host.put(SERVICES_LOG, log);
                scene.host.change(|content| {
                    if !has_containers {
                        content.containers.clear();
                    }
                    // The host's own, which comes first by its name.
                    let own = ("A".to_owned(), "nvidia".to_owned());
                    content.containers.extend(has_containers.then_some(own));
                    content.services.get_mut("vastai").expect("it").is_active = runs;
                    take(content);
                });
                let runs = scene.host.content().services["vastai"].is_active;
                let has_docker = scene.host.content().commands.contains("docker");
                let when = format!("{says}, {log:?}, runs: {runs}, containers: {has_containers}");
                let before = scene.host.content();
                let ran = scene.setup();
                let text = ran.text();
                if !text.contains(offer) {
                    support::assert_same(&scene.host.content(), &before, &when);
                }
                if log == "sending 1\n" || runs {
                    assert_eq!(ran.exit, Exit::Attention, "{when}: {text}");
                    assert!(text.contains(says), "{when}: {text}");
                    assert!(!text.contains(offer), "{when}: {text}");
                } else if says.contains("`docker` does not run") {
                    // Nobody can tell which containers there are.
                    ran.says("docker does not run");
                    assert!(!text.contains(offer), "{when}: {text}");
                } else if !has_docker {
                    // Nor here, because Docker's service runs.
                    ran.says("a Docker runs here, or did since this machine started");
                    assert!(!text.contains(offer), "{when}: {text}");
                } else if has_containers {
                    ran.says("one of them C.1234. It has the name of a renter's on Vast");
                    ran.says("NEVER REMOVE A RENTER'S CONTAINER");
                    ran.says("`sudo hostmux uninstall` forgets that the installer began");
                } else {
                    assert!(text.contains(offer), "{when}: {text}");
                }
            }
        }
    }
}

/// Nobody is asked for what only the installer needs if it will not run.
#[test]
fn no_ports_are_asked_for_where_vasts_installer_is_not_offered() {
    let scene = works_after_all();
    scene.host.put(SERVICES_LOG, "sending 1\n");
    scene.host.change(|content| {
        content.services.get_mut("vastai").expect("it").is_active = false;
    });
    let person = Typist {
        is_there: true,
        lines: ["vast"].map(str::to_owned).into(),
        ..Typist::default()
    };
    let ran = run_at(
        &scene.clock,
        &scene.host,
        &scene.kit(),
        &["setup"],
        person,
        true,
    );
    ran.says("`sudo systemctl start docker vastai` starts both");
    assert!(!ran.text().contains("Which range"), "{}", ran.text());
}

/// A log that cannot be read says neither that the service has reached Vast nor that it has not.
#[test]
fn a_log_that_cannot_be_read_proves_nothing() {
    for runs in [true, false] {
        let scene = works_after_all();
        scene.host.change(|content| {
            content.containers.clear();
            content.services.get_mut("vastai").expect("it").is_active = runs;
            content.items.insert(SERVICES_LOG.to_owned(), Item::Link);
        });
        let before = scene.host.content();
        let ran = scene.setup();
        match runs {
            true => ran.says("hostmux cannot tell whether all of it is done"),
            false => assert_eq!(ran.exit, Exit::Failed, "{}", ran.text()),
        }
        assert!(!ran.text().contains("as it came from"), "{}", ran.text());
        support::assert_same(&scene.host.content(), &before, "nothing is changed");
        assert_eq!(installs(&scene), Some(State::Started));
    }
}

/// A Docker whose `docker` hostmux does not find can have containers that nobody sees.
#[test]
fn vasts_installer_does_not_run_over_a_docker_that_is_not_seen() {
    for is_begun in [false, true] {
        let scene = without_vast();
        if is_begun {
            plays(&scene.host, Ends::RefusesPasswords);
            assert_eq!(scene.setup().exit, Exit::Failed);
        }
        scene.host.change(|content| {
            let socket = Item::Directory(0o660, 0, 0);
            content.items.insert("/run/docker.sock".to_owned(), socket);
        });
        scene.host.restart();
        let stopped = scene.setup();
        stopped.says("a Docker runs here, or did since this machine started");
        assert_eq!(scene.host.calls(), [""; 0]);
    }
}

/// Vast's installer brings a Docker of its own, so it does not run beside one that is a snap,
/// whether that runs or not. Where Vast's software works, a snap is in nobody's way.
#[test]
fn vasts_installer_does_not_run_beside_docker_as_a_snap() {
    for is_begun in [false, true] {
        for (path, runs, has_another) in [
            ("/snap/docker", false, false),
            ("/snap/docker", true, false),
            ("/snap/bin/docker", false, false),
            // The one that answers is asked for its containers, and the snap's stay unseen.
            ("/snap/docker", false, true),
            ("/snap/docker", true, true),
        ] {
            let scene = without_vast();
            if is_begun {
                plays(&scene.host, Ends::RefusesPasswords);
                assert_eq!(scene.setup().exit, Exit::Failed);
            }
            let has_run = scene.host.ran();
            scene.host.change(|content| {
                let directory = Item::Directory(0o755, 0, 0);
                content.items.insert(path.to_owned(), directory.clone());
                if runs {
                    content
                        .items
                        .insert("/run/docker.sock".to_owned(), directory);
                }
                if has_another {
                    let docker = SimulatedHost::ready().content().services["docker"];
                    content.commands.insert("docker".to_owned());
                    content.services.insert("docker".to_owned(), docker);
                }
            });
            scene.host.restart();
            let before = scene.host.content();
            for args in [DRY, support::SETUP] {
                let stopped = scene.run(args);
                let when = format!("{path} {runs} {has_another} {is_begun}: {}", stopped.text());
                assert_eq!(stopped.exit, Exit::Attention, "{when}");
                stopped.says("install-vast: Docker is installed as a snap");
                stopped.says("`sudo snap remove docker`");
                assert!(!stopped.text().contains("/usr/local/bin"), "{when}");
            }
            support::assert_same(&scene.host.content(), &before, "nothing is changed");
            assert_eq!(scene.host.ran(), has_run);
            // It is taken away, and setup goes on.
            scene.host.change(|content| {
                content.items.remove(path);
                content.items.remove("/run/docker.sock");
            });
            plays(&scene.host, Ends::Well);
            scene.host.restart();
            scene.setup().says("This part of setup is done");
            assert_eq!(installs(&scene), Some(State::Done));
        }
    }
    for (log, service_runs, says) in [
        ("sending 1\n", true, "This part of setup is done"),
        ("connecting\n", true, "Vast's software runs here"),
        (
            "sending 1\n",
            false,
            "Vast's software is here and runs, or its log says",
        ),
    ] {
        let scene = works_after_all();
        scene.host.put(SERVICES_LOG, log);
        scene.host.change(|content| {
            let directory = Item::Directory(0o755, 0, 0);
            content.items.insert("/snap/docker".to_owned(), directory);
            let service = content.services.get_mut("vastai").expect("Vast's");
            service.is_active = service_runs;
        });
        let ran = scene.setup();
        ran.says(says);
        assert!(!ran.text().contains("as a snap"), "{}", ran.text());
    }
}

/// Vast's installer calls apt, which would finish `nvidia-docker2` with NVIDIA's packages over a
/// toolkit that the host built.
#[test]
fn vasts_installer_does_not_finish_a_package_over_the_hosts_toolkit() {
    for has_runtime in [true, false] {
        let scene = without_vast();
        scene.host.change(|content| {
            let mut package = content.packages["wget"].clone();
            package.is_whole = false;
            content
                .packages
                .insert("nvidia-docker2".to_owned(), package);
            if has_runtime {
                let ready = SimulatedHost::ready().content();
                let runtime = "/usr/bin/nvidia-container-runtime";
                let program = ready.items[runtime].clone();
                content.items.insert(runtime.to_owned(), program);
            }
        });
        let stopped = scene.setup();
        assert_eq!(stopped.exit, Exit::Attention, "{}", stopped.text());
        stopped.says(match has_runtime {
            true => {
                "install-vast: NVIDIA's container toolkit is not whole. Only in part there: \
                     nvidia-docker2"
            }
            false => "install-vast: the package nvidia-docker2 is installed only in part",
        });
        let names_it = stopped.text().contains("--configure");
        assert_eq!(names_it, !has_runtime, "{}", stopped.text());
        assert_eq!(scene.host.ran(), [""; 0]);
        assert_eq!(scene.host.calls(), [""; 0]);
    }
}

/// Vast's installer calls apt, which would finish a cut driver over the one that the host
/// installed since. An uninstall has forgotten by then that the step of the driver began.
#[test]
fn vasts_installer_does_not_finish_a_cut_driver_over_the_hosts_own() {
    let offer = "This is Vast's installer as it came from";
    let version = "/proc/driver/nvidia/version";
    let cut = || {
        let scene = without_vast();
        let host = &scene.host;
        let text = host.text("/answers").expect("the answers");
        let both = "accept_installs: [install-driver, install-vast]";
        host.put(
            "/answers",
            &text.replace("accept_installs: [install-vast]", both),
        );
        host.uninstall_command("nvidia-smi");
        host.change(|content| drop(content.items.remove(version)));
        host.set_apt(Apt {
            stops_early: true,
            ..Apt::default()
        });
        assert_eq!(scene.setup().exit, Exit::Failed);
        host.set_apt(Apt::default());
        host.change(|content| {
            let mut package = content.packages["wget"].clone();
            package.is_whole = false;
            content
                .packages
                .insert("nvidia-dkms-open".to_owned(), package);
            content.commands.insert("nvidia-uninstall".to_owned());
        });
        host.put(version, "NVRM version: NVIDIA  8.0  Release\n");
        host.restart();
        assert_eq!(scene.run(UNINSTALL).exit, Exit::Ok);
        host.restart();
        let before = host.content();
        for args in [DRY, support::SETUP] {
            let ran = scene.run(args);
            assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
            ran.says(
                "install-vast: NVIDIA's driver is not whole. Only in part there: nvidia-dkms-open",
            );
            ran.says("once no renter is on this machine");
            for not in [
                offer,
                "remove",
                "purge",
                "--configure",
                "--fix-broken",
                "--reinstall",
            ] {
                assert!(!ran.text().contains(not), "{not}: {}", ran.text());
            }
        }
        support::assert_same(&host.content(), &before, "nothing is changed");
        assert_eq!(host.ran(), [""; 0]);
        scene
    };

    // The cut packages go, and the host's driver stays.
    let scene = cut();
    scene.host.change(|content| {
        for name in ["libnvidia-compute", "nvidia-dkms-open"] {
            content.packages.remove(name);
        }
    });
    scene.host.restart();
    scene.setup().says("This part of setup is done");
    assert_ne!(scene.host.ran(), [""; 0]);
    let in_use = scene.host.text(version).expect("a driver");
    assert!(in_use.contains("8.0"), "{in_use}");

    // Or the host's own goes, and the packages are finished.
    let scene = cut();
    scene.host.uninstall_command("nvidia-uninstall");
    scene.host.reboot();
    let ran = scene.setup();
    ran.says("`sudo dpkg --configure -a` goes on with it");
    assert!(!ran.text().contains(offer), "{}", ran.text());
    scene.host.change(|content| {
        for package in content.packages.values_mut() {
            package.is_whole = true;
        }
    });
    scene.host.restart();
    scene.setup().says("This part of setup is done");

    // Where Vast's software works there is nothing to run, and nothing in the way.
    let scene = works_after_all();
    scene.host.put(SERVICES_LOG, "sending 1\n");
    scene.host.change(|content| {
        let package = content.packages.get_mut("wget").expect("it");
        package.is_whole = false;
    });
    scene.setup().says("This part of setup is done");
    assert_eq!(installs(&scene), Some(State::Done));
}

/// Only `C.` and a number is a renter's by its name, and only what began can be forgotten.
#[test]
fn a_message_about_containers_says_what_is_so() {
    for (name, is_renters) in [
        ("C.12", true),
        ("C.x", false),
        ("C.", false),
        ("C.1a", false),
    ] {
        let scene = without_vast();
        scene.host.change(|content| {
            content.commands.insert("docker".to_owned());
            let docker = SimulatedHost::ready().content().services["docker"];
            content.services.insert("docker".to_owned(), docker);
            let one = (name.to_owned(), "runc".to_owned());
            content.containers.extend([one]);
        });
        let ran = scene.setup();
        ran.says(&format!("one of them {name}."));
        let says = "It has the name of a renter's on Vast";
        assert_eq!(ran.text().contains(says), is_renters, "{}", ran.text());
        assert!(!ran.text().contains("forgets that"), "{}", ran.text());
        assert_eq!(scene.host.ran(), [""; 0]);
    }
}

const SCRIPT: &str = "/var/lib/vastai_kaalia/start_self_test.sh";

/// A process as `/proc` shows it: its command line, its program, its four users and its numbers.
struct Process<'a> {
    words: &'a [&'a str],
    exe: &'a str,
    uid: &'a str,
    numbers: &'a str,
}

/// Vast's own self-test.
const TESTS: Process<'_> = Process {
    words: &["/bin/bash", SCRIPT, "7", "48", INSTALL_KEY],
    exe: "/usr/bin/bash",
    uid: "0 0 0 0",
    numbers: "4300",
};

fn show(content: &mut Content, number: u32, process: &Process<'_>) {
    let at = format!("/proc/{number}");
    let directory = Item::Directory(0o555, 0, 0);
    content.items.insert(at.clone(), directory);
    let link = Item::LinkTo(process.exe.to_owned());
    content.items.insert(format!("{at}/exe"), link);
    let line = format!("{}\0", process.words.join("\0"));
    let (uid, numbers) = (process.uid, process.numbers);
    let status = format!("Name:\tbash\nPid:\t{number}\nUid:\t{uid}\nNSpid:\t{numbers}\n");
    for (name, text) in [("cmdline", line), ("status", status)] {
        let file = hostmux::engine::host::FileAt {
            bytes: text.replace(' ', "\t").into_bytes(),
            mode: 0o444,
            uid: 0,
            gid: 0,
        };
        content
            .items
            .insert(format!("{at}/{name}"), Item::File(file));
    }
}

/// Vast's self-test, as process 4300.
fn tests(scene: &Scene) {
    scene.host.change(|content| show(content, 4300, &TESTS));
}

fn ends(scene: &Scene) {
    let is_it = |path: &str| path.starts_with("/proc/4300");
    scene
        .host
        .change(|content| content.items.retain(|path, _| !is_it(path)));
}

/// Vast's self-test lists the machine and ends the listing. Nothing is set up while it runs.
#[test]
fn setup_waits_for_the_end_of_vasts_self_test() {
    let scene = Scene::new();
    scene.answer("later");
    tests(&scene);
    // Others beside it do not hide it: one that is gone, one that cannot be read, a stranger's.
    scene.host.change(|content| {
        let directory = Item::Directory(0o555, 0, 0);
        content
            .items
            .insert("/proc/17".to_owned(), directory.clone());
        content.items.insert("/proc/18".to_owned(), directory);
        content
            .items
            .insert("/proc/18/cmdline".to_owned(), Item::Link);
        let stranger = Process {
            uid: "1000 1000 1000 1000",
            ..TESTS
        };
        show(content, 19, &stranger);
    });
    let before = scene.host.content();
    let stopped = scene.setup();
    assert_eq!(stopped.exit, Exit::Attention, "{}", stopped.text());
    stopped.says("Vast's self-test still runs, as process 4300");
    stopped.says("Do not list this machine before it has ended");
    assert!(!stopped.text().contains(INSTALL_KEY));
    support::assert_same(&scene.host.content(), &before, "nothing is changed");
    // Its shell was replaced by a newer one meanwhile.
    let deleted = Process {
        exe: "/usr/bin/bash (deleted)",
        ..TESTS
    };
    scene.host.change(|content| show(content, 4300, &deleted));
    scene.setup().says("Vast's self-test still runs");
    ends(&scene);
    assert_eq!(scene.setup().exit, Exit::Ok);
    // Nor is a listing made, which the self-test would end.
    scene.answer("create");
    tests(&scene);
    let stopped = scene.run(&["list", "vast", "--answers", "/answers", "--dry-run"]);
    assert_eq!(stopped.exit, Exit::Attention, "{}", stopped.text());
    stopped.says("Vast's self-test still runs, as process 4300");
}

/// Whoever is not root on this machine cannot hold up setup or a listing, whatever they start.
#[test]
fn nobody_else_can_pass_for_vasts_self_test() {
    for (what, process) in [
        (
            "a reader",
            Process {
                words: &["less", SCRIPT],
                exe: "/usr/bin/less",
                ..TESTS
            },
        ),
        (
            "another script",
            Process {
                words: &["/bin/bash", "-c", SCRIPT],
                ..TESTS
            },
        ),
        (
            "a user's own",
            Process {
                uid: "1000 1000 1000 1000",
                ..TESTS
            },
        ),
        (
            "a renter, root in a container",
            Process {
                numbers: "4300 12",
                ..TESTS
            },
        ),
        (
            "the same with users of its own",
            Process {
                uid: "231072 231072 231072 231072",
                numbers: "4300 1",
                ..TESTS
            },
        ),
        (
            "a user in a namespace of their own",
            Process {
                uid: "1000 1000 1000 1000",
                numbers: "4300 1",
                ..TESTS
            },
        ),
        // `sudo` at its question for the password, before and after it made itself root.
        (
            "sudo",
            Process {
                words: &["sudo", SCRIPT],
                exe: "/usr/bin/sudo",
                uid: "1000 0 0 0",
                ..TESTS
            },
        ),
        (
            "sudo as root",
            Process {
                words: &["sudo", SCRIPT],
                exe: "/usr/bin/sudo",
                ..TESTS
            },
        ),
        (
            "a shell that somebody made root's",
            Process {
                uid: "1000 0 0 0",
                ..TESTS
            },
        ),
        (
            "sudo that calls itself a shell",
            Process {
                exe: "/usr/bin/sudo",
                ..TESTS
            },
        ),
        (
            "a shell that gave up what root may",
            Process {
                uid: "0 1000 1000 1000",
                ..TESTS
            },
        ),
        (
            "a file named bash",
            Process {
                exe: "/home/u/bash",
                ..TESTS
            },
        ),
        (
            "one whose status says nothing",
            Process {
                uid: "",
                numbers: "",
                ..TESTS
            },
        ),
    ] {
        let scene = Scene::new();
        scene.host.change(|content| show(content, 4300, &process));
        assert_eq!(scene.answer("later").setup().exit, Exit::Ok, "{what}");
        scene.answer("create");
        let list = scene.run(&["list", "vast", "--answers", "/answers", "--dry-run"]);
        assert!(!list.text().contains("self-test still runs"), "{what}");
    }
}

/// Vast's installer starts the self-test at its end. It is not run again under it, also not if
/// the self-test came after the plan was read.
#[test]
fn vasts_installer_does_not_run_during_its_self_test() {
    let failed = || {
        let scene = without_vast();
        plays(&scene.host, Ends::RefusesPasswords);
        assert_eq!(scene.setup().exit, Exit::Failed);
        plays(&scene.host, Ends::Well);
        scene.host.restart();
        scene
    };
    let scene = failed();
    tests(&scene);
    for args in [DRY, support::SETUP] {
        let ran = scene.run(args);
        assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
        ran.says("Vast's self-test still runs, as process 4300");
        assert!(!ran.text().contains("as it came from"), "{}", ran.text());
        assert_eq!(scene.host.calls(), [""; 0]);
    }
    // Nor is anything else advised, such as to have apt finish a package.
    let half = |is_whole| {
        scene.host.change(|content| {
            content.packages.get_mut("wget").expect("it").is_whole = is_whole;
        });
    };
    half(false);
    let ran = scene.setup();
    ran.says("Vast's self-test still runs, as process 4300");
    assert!(!ran.text().contains("--configure"), "{}", ran.text());
    half(true);
    ends(&scene);
    scene.setup().says("This part of setup is done");

    // The plan is read, and then it starts.
    let scene = failed();
    let host = scene.host.clone();
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        unseen: Default::default(),
        meanwhile: Some(Box::new(move || {
            host.change(|content| show(content, 4300, &TESTS));
        })),
    };
    let args = ["setup", "--answers", "/answers"];
    let ran = run_at(&scene.clock, &scene.host, &scene.kit(), &args, person, true);
    ran.says("the machine is not as the plan had it, at install-vast");
    let calls = scene.host.calls();
    assert!(
        !calls.iter().any(|call| call.contains("an installer")),
        "{calls:?}"
    );

    // What works is seen to work, also during its self-test.
    let scene = works_after_all();
    tests(&scene);
    scene.setup().says("This part of setup is done");
    assert_eq!(installs(&scene), Some(State::Done));

    // Whatever else is said of Vast's software, the first thing is to wait. Its own command, which
    // the other messages name, would run under the self-test.
    for is_stopped in [false, true] {
        let scene = works_after_all();
        scene.host.put(SERVICES_LOG, "connecting\n");
        if is_stopped {
            scene.host.put(SERVICES_LOG, "sending 1\n");
            scene.host.change(|content| {
                content.services.get_mut("vastai").expect("it").is_active = false;
            });
        }
        scene.setup().says("run Vast's command yourself");
        tests(&scene);
        let ran = scene.setup();
        ran.says("Vast's self-test still runs, as process 4300");
        assert!(
            !ran.text().contains("run Vast's command yourself"),
            "{}",
            ran.text()
        );
    }

    // A good end counts, also if the self-test runs by then.
    let scene = without_vast();
    scene.host.set_installer(Arc::new(|content, args| {
        show(content, 4300, &TESTS);
        play(content, &args[1], Ends::Well)
    }));
    let done = scene.setup();
    done.says("This part of setup is done");
    assert_eq!(installs(&scene), Some(State::Done));
    scene.setup().says("Vast's self-test still runs");
}

/// An uninstall names Vast's script that removes its software. That is not for a machine with
/// renters.
#[test]
fn an_uninstall_warns_before_vasts_software_is_removed() {
    let scene = without_vast();
    scene.setup();
    assert_eq!(scene.setup().exit, Exit::Ok);
    let undone = scene.run(UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    undone.says("NEVER RUN THAT WHILE A RENTER IS ON THIS MACHINE");
}

/// Whoever goes on without Vast after its installer failed learns where Docker's files went.
#[test]
fn a_host_who_leaves_vast_out_is_told_of_dockers_old_files() {
    let scene = without_vast();
    plays(&scene.host, Ends::WithFilesAside);
    assert_eq!(scene.setup().exit, Exit::Failed);
    let answers = "format: 1\nmarketplaces: {}\naccept_installs: [install-docker]\n";
    scene.host.put("/answers", answers);
    let says = "moved what Docker had before to /var/lib/docker-temporarily-renamed";
    let shown = scene.setup();
    assert!(shown.text().contains("Install Docker"), "{}", shown.text());
    shown.says(says);
    // The last note can be the reason to stop, so this one comes before the others.
    let text = shown.text();
    assert!(
        text.find(says) < text.find("This is a part of setup by itself"),
        "{text}"
    );
    let page = scene.page();
    let review = page.goes_on("/marketplaces", &[], "/review");
    review.says(says);
    drop(page);
    scene
        .host
        .change(|content| drop(content.items.remove(ASIDE)));
    let without = scene.run(DRY);
    assert!(!without.text().contains(says), "{}", without.text());
}

/// Vast's service may take a moment.
#[test]
fn the_service_of_vast_is_waited_for() {
    let scene = without_vast();
    plays(&scene.host, Ends::WithoutService);
    let before = scene.clock.elapsed();
    assert_eq!(scene.setup().exit, Exit::Failed);
    let waited = scene.clock.elapsed() - before;
    assert!((60..90).contains(&waited.as_secs()), "{waited:?}");

    let scene = without_vast();
    plays(&scene.host, Ends::WithoutService);
    let host = scene.host.clone();
    scene.clock.during_sleep(move || {
        host.change(|content| {
            if let Some(service) = content.services.get_mut("vastai") {
                service.is_active = true;
            }
        });
    });
    let part = scene.setup();
    part.says("This part of setup is done");
}

/// Whoever ran Vast's command by hand, and it failed, has its directory and its number, and no
/// Docker. Vast's installer is what is missing there.
#[test]
fn what_a_failed_run_by_hand_left_is_not_vasts_software() {
    let scene = without_vast();
    let mut left = scene.host.content();
    play(&mut left, "x", Ends::WithoutDocker);
    scene.host.change(|content| *content = left);
    let shown = scene.run(&["check", "--answers", "/answers"]);
    shown.says("Run Vast's own installer");
    assert!(!shown.text().contains("Install Docker"), "{}", shown.text());
}

/// A link among apt's sources is not followed, so nobody can tell what is in it.
#[test]
fn a_source_that_is_a_link_stops_vasts_installer() {
    let scene = without_vast();
    scene.host.change(|content| {
        let path = "/etc/apt/sources.list.d/docker.list".to_owned();
        content.items.insert(path, Item::Link);
    });
    let stopped = scene.setup();
    assert_eq!(stopped.exit, Exit::Attention, "{}", stopped.text());
    stopped.says("/etc/apt/sources.list.d/docker.list is a link or another special file");
    assert_eq!(scene.host.ran(), [""; 0]);
}

/// An installer that failed left its directory. At a terminal the host is asked for the ports and
/// the command again, and it is run again.
#[test]
fn vasts_installer_is_asked_for_again_after_it_failed() {
    let scene = without_vast();
    plays(&scene.host, Ends::WithoutDocker);
    let failed = scene.setup();
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    let person = Typist {
        is_there: true,
        lines: ["vast", "40000-40200", "yes", "yes", "no"]
            .map(str::to_owned)
            .into(),
        unseen: [INSTALLS.to_owned()].into(),
        meanwhile: None,
    };
    let host = &scene.host;
    let again = run_at(&scene.clock, host, &scene.kit(), &["setup"], person, true);
    assert_eq!(again.exit, Exit::Attention);
    again.says("Which range, for example 40000-40200?");
    again.says("there was no yes to install-vast");
    assert!(!again.text().contains(INSTALL_KEY));
}

/// On the page the yes to Vast's installer is given beside all that it does, and each new plan
/// has the installer that Vast gives then.
#[test]
fn the_page_says_beside_the_tick_what_vasts_installer_does() {
    let scene = without_vast();
    let page = scene.page();
    page.goes_on("/marketplaces", &[("of:vast", "yes")], "/keys");
    let given = [
        ("key:vast:install_command", INSTALLS),
        ("ports:vast", "40000-40200"),
    ];
    let review = page.goes_on("/keys", &given, "/review");
    let html = &review.body;
    let cards = html.split("<div class=\"card risk\">");
    let cards: Vec<&str> = cards
        .filter(|it| it.contains("install:install-vast"))
        .collect();
    let [card] = cards[..] else {
        panic!("{html}");
    };
    let card = page::words(card, true);
    for says in [
        "It CHANGES DOCKER'S STORAGE AND YOUR DISKS",
        "This cannot be undone: hostmux cannot undo what Vast's installer did",
        "the self-test that it starts goes on after its end",
        "self-test LISTS THIS MACHINE FOR RENT",
        "Setup waits for it",
    ] {
        assert!(card.contains(says), "{says}: {card}");
    }
    let without = page::consent(&review).without("install:install-vast");
    let reply = page.form("/review", &without.pairs());
    reply.says("The step install-vast is done only if you tick this");

    // Vast changes its installer: what was agreed to is not what is there now.
    let old = page::consent(&page.get("/review"));
    let newer = b"#!/usr/bin/env python3\n# a newer one\n";
    scene
        .vast
        .put_page("/store/installer", 200, "", newer, false);
    let review = page.get("/review");
    review.says(&hostmux::digest::sha256(newer));
    assert_eq!(page.form("/review", &old.pairs()).status, 422);
    assert_eq!(scene.host.ran(), [""; 0]);
    // While it runs, what runs is what the plan named, whatever Vast has by then.
    let asked = scene.vast.pages_asked().len();
    let end = page.does_it();
    assert_eq!(end.headline(), "This part of setup is done");
    assert_eq!(scene.host.ran().len(), 5);
    // Once more for the plan that is agreed to, and never for the run.
    assert_eq!(scene.vast.pages_asked().len(), asked + 2);
}

/// Another tab may look at the plan while the installer runs. What runs stays what was agreed to.
#[test]
fn no_look_at_the_plan_fetches_the_installer_during_a_run() {
    let scene = without_vast();
    let kit = scene.kit();
    let host = page::Machine(scene.host.clone(), true);
    let wizard = Wizard::new(&kit, &host, None);
    let form = |fields: &[(&str, &str)]| -> Form {
        let fields = fields.iter();
        fields
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    };
    wizard.choose(&["vast".to_owned()].into()).expect("Vast");
    let _ = wizard.review();
    let command = ("key:vast:install_command", INSTALLS);
    let given = form(&[command, ("ports:vast", "40000-40200")]);
    wizard.give(&given).expect("the key");
    let review = wizard.review();
    assert!(review.is_ready, "{:?}", review.troubles);
    let mut yes = form(&[("yes", "yes"), ("install:install-vast", "yes")]);
    yes.insert("plan".to_owned(), review.digest.clone());
    let risks = review.risks.iter();
    yes.extend(risks.map(|risk| (format!("risk:{}", risk.id), "yes".to_owned())));
    let run = wizard.agree(&yes);
    assert!(run.is_ok());
    let asked = scene.vast.pages_asked().len();
    let _ = wizard.review();
    assert_eq!(scene.vast.pages_asked().len(), asked);
}

/// The same in a real browser: the yes stands right below all that it is a yes to.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_step_of_vasts_installer_is_for_everyone() {
    let scene = without_vast();
    let page = page::Page::start_at(
        scene.clock.clone(),
        &scene.host,
        scene.kit(),
        true,
        page::limits(),
    );
    let mut browser = browser::Browser::start();
    let at = |browser: &mut browser::Browser, path: &str| {
        browser.wait(&format!(
            "location.pathname === '{path}' && document.readyState === 'complete' && \
             !document.querySelector('.next:disabled')"
        ));
    };
    browser.go(&page.link);
    browser.click("button");
    at(&mut browser, "/");
    browser.click("a.next");
    at(&mut browser, "/marketplaces");
    if browser.eval("document.querySelector('[name=\"of:vast\"]').checked") != true {
        browser.click("[name='of:vast']");
    }
    browser.click(".next");
    at(&mut browser, "/keys");
    browser.type_into("[name='ports:vast']", "40000-40200");
    browser.type_into("[name='key:vast:install_command']", INSTALLS);
    browser.click(".next");
    at(&mut browser, "/review");
    browser.picture("v1-vast");
    browser::is_for_everyone(&mut browser, "v1-vast");
    browser.type_into("[name='yes']", "yes");
    browser.click(".next");
    browser.wait("document.activeElement.id === 'problem'");
    let problem = browser.eval("document.activeElement.innerText").to_string();
    assert!(problem.contains("The step install-vast"), "{problem}");
    browser::is_for_everyone(&mut browser, "v2-without-the-yes");
    // A failure has its reason on the page, and not the key.
    plays(&scene.host, Ends::RefusesPasswords);
    let boxes = [
        "risk:vast-dedicated-machines",
        "risk:vast-reliability",
        "install:install-vast",
    ];
    for name in boxes {
        browser.click(&format!("[name='{name}']"));
    }
    browser.eval("document.querySelector(\"[name='yes']\").value = ''");
    browser.type_into("[name='yes']", "yes");
    browser.click(".next");
    at(&mut browser, "/run");
    browser.wait("document.querySelector('#page').dataset.screen === 'ended'");
    let text = browser.eval("document.body.innerText").to_string();
    assert!(text.contains("SSH password login is enabled"), "{text}");
    assert!(!text.contains(INSTALL_KEY));
    browser::is_for_everyone(&mut browser, "v3-refused");
    // How far a step is stays one word.
    let lines = "(() => { const all = document.createRange(); \
                 all.selectNodeContents(document.querySelector('.progress .state')); \
                 return all.getClientRects().length; })()";
    assert_eq!(browser.eval(lines), 1);
    // It runs by now, and nothing says that it reached Vast.
    let review = format!("http://{}/review", page.address);
    scene.host.change(|content| {
        play(content, INSTALL_KEY, Ends::WaitingInVain);
        let renters = ("C.1234".to_owned(), "nvidia".to_owned());
        content.containers.extend([renters]);
    });
    browser.go(&review);
    let text = browser.eval("document.body.innerText").to_string();
    assert!(text.contains("cannot tell whether all of it"), "{text}");
    browser::is_for_everyone(&mut browser, "v4-cannot-tell");
    // It did, and its self-test runs.
    scene.host.put(SERVICES_LOG, "sending 1\n");
    scene.setup();
    tests(&scene);
    // The next part needs a key, so the page asks for that first.
    browser.eval(&format!("location.href = '{review}'"));
    at(&mut browser, "/keys");
    browser.type_into("[name='key:vast:coordinator']", KEY);
    browser.click(".next");
    at(&mut browser, "/price");
    browser.click("[name='listing:vast'][value='later']");
    browser.click(".next");
    browser.wait("location.pathname !== '/price' && document.readyState === 'complete'");
    while browser.eval("location.pathname") != "/review" {
        let from = browser.eval("location.pathname");
        browser.click(".next");
        browser.wait(&format!(
            "location.pathname !== {from} && document.readyState === 'complete'"
        ));
    }
    let text = browser.eval("document.body.innerText").to_string();
    assert!(
        text.contains("self-test still runs, as process 4300"),
        "{text}"
    );
    browser::is_for_everyone(&mut browser, "v5-self-test");
}

/// What is in the way of Vast's installer, before anything is fetched.
#[test]
fn what_is_in_the_way_of_vasts_installer_is_said() {
    type Prepares = fn(&SimulatedHost);
    let cases: &[(Prepares, &str)] = &[
        (
            |host| host.set_processor("aarch64"),
            "hostmux installs Vast's software on x86-64 only",
        ),
        (
            |host| host.uninstall_command("wget"),
            "Vast's installer needs `wget`",
        ),
        (
            |host| host.change(|it| drop(it.packages.remove("python3-requests"))),
            "Vast's installer needs Python's `requests`",
        ),
        (
            |host| {
                let source = "deb [signed-by=/etc/apt/keyrings/docker.asc] \
                              https://download.docker.com/linux/ubuntu noble stable\n";
                host.put("/etc/apt/sources.list.d/docker.list", source);
            },
            "names Docker's package source with a key of its own",
        ),
        (
            |host| {
                host.change(|it| {
                    it.commands.insert("docker".to_owned());
                    let docker = SimulatedHost::ready().content().services["docker"];
                    it.services.insert("docker".to_owned(), docker);
                    it.containers.insert("web".to_owned(), "runc".to_owned());
                });
            },
            "There are containers here, one of them web. One can be a renter's: Vast names those \
             `C.` and a number. NEVER REMOVE A RENTER'S CONTAINER",
        ),
        (
            |host| {
                let answers = host.text("/answers").expect("the answers");
                let answers = answers.replace("40000-40200", "40000-40003");
                host.put("/answers", &answers);
            },
            "40000-40003 are 4 ports, and Vast wants at least 5 for each of the 2 GPUs",
        ),
        (
            |host| host.set_variable("VAST_COMMAND", "curl https://vast.example | sh"),
            "this is not the command that Vast's console gives for a new machine",
        ),
        (
            |host| {
                let answers = host.text("/answers").expect("the answers");
                let answers = answers.replace("accept_installs: [install-vast]\n", "");
                host.put("/answers", &answers);
            },
            "does not say yes to these steps: Step install-vast",
        ),
    ];
    for (prepare, says) in cases {
        let scene = without_vast();
        prepare(&scene.host);
        let stopped = scene.setup();
        assert_eq!(stopped.exit, Exit::Attention, "{says}: {}", stopped.text());
        stopped.says(says);
        assert_eq!(scene.host.ran(), [""; 0], "{says}");
        assert_eq!(scene.host.calls(), [""; 0], "{says}");
        assert!(!stopped.text().contains("vast.example"));
    }
}
