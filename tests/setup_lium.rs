//! Setup, `verify`, `remove` and `uninstall` with Lium's recipe, on the simulated machine and
//! before a double of Lium. Nothing here reaches a real machine or marketplace.

#![cfg(feature = "lium")]

#[path = "../tools/liumdouble/mod.rs"]
#[allow(dead_code)]
mod liumdouble;
#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
mod temp;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hostmux::Exit;
use hostmux::adapter::lium::{self, Lium, Pace, Pass};
use hostmux::adapter::{Adapter, Block};
use hostmux::clock::ManualClock;
use hostmux::engine::host::FileAt;
use hostmux::engine::simulated::{Item, SimulatedHost};
use hostmux::names::{Class, NodeId};
use hostmux::recipe::lium::{KEY_FILE, LiumRecipe};
use hostmux::recipe::{Choice, Choices, Kit, TWO_WATCHED, list};
use liumdouble::{KEY, LAST_DAY, NODE, OTHER_NODE, SECRETS, Server};
use serde_json::{Value, json};
use support::{Run, SETUP, Typist, UNINSTALL, run_at};

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
const GIVEN: &str = "/keys/coordinator";
const DRY: &[&str] = &["setup", "--answers", "/answers", "--dry-run"];
const REMOVE: &[&str] = &["remove", "lium", "--yes"];

fn answers(listing: &str, price: &str) -> String {
    format!(
        "format: 1\nmarketplaces:\n  lium:\n    listing: {listing}\n    machine: {NODE}\n    keys:\n      \
         coordinator: {{ file: {GIVEN} }}\nprices: {{ Simulated GPU: {price} }}\n\
         accept_risks: [lium-gpu-use, lium-key, lium-paused]\n"
    )
}

fn file(text: &str) -> Item {
    Item::File(FileAt {
        bytes: text.as_bytes().to_vec(),
        mode: 0o600,
        uid: 0,
        gid: 0,
    })
}

/// Where the coordinator writes down that it paused the node.
fn note() -> String {
    format!("/var/lib/hostmux/{}", hostmux::adapter::lium::NOTE)
}

/// What the coordinator's adapter leaves written down after this, on a Lium of its own.
fn written(happens: impl FnOnce(&Lium, &Server)) -> String {
    let clock = Arc::new(ManualClock::default());
    let server = Server::start(2, clock.clone());
    let directory = temp::TempDir::new();
    let file = directory.path().join(lium::NOTE);
    let adapter = Lium::new(lium::Parts {
        address: server.address(),
        limits: None,
        node: NodeId::try_from(NODE).expect("a node's ID"),
        pass: Pass::new(&format!("{KEY}@{LAST_DAY}")).expect("a key and its last day"),
        machine: server.machine(),
        clock,
        pace: Pace::default(),
        note: Some(file.clone()),
        is_alone: false,
    })
    .expect("an adapter");
    happens(&adapter, &server);
    std::fs::read_to_string(file).expect("a note")
}

/// A block for somebody who has a GPU elsewhere.
fn held() -> Block {
    let gpus = [liumdouble::Double::gpu(0)];
    Block {
        gpus: gpus.clone().into(),
        held: gpus.into(),
        ..Block::default()
    }
}

fn while_held() -> String {
    written(|adapter, _| adapter.block(&held()).expect("a pause"))
}

/// A machine that is on Lium, and a host with their key.
struct Scene {
    host: SimulatedHost,
    lium: Server,
    clock: Arc<ManualClock>,
}

/// Setup never pauses a node or resumes one, and shows no key to who publishes the limits.
impl Drop for Scene {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for (method, target, has_key) in self.lium.log() {
            assert!(!target.contains("new-rentals"), "{method} {target}");
            assert!(!has_key || target != "/api/machines", "{method} {target}");
        }
    }
}

impl Scene {
    fn new() -> Self {
        let clock = Arc::new(ManualClock::default());
        let lium = Server::start(2, clock.clone());
        let host = SimulatedHost::ready();
        let scene = Self { host, lium, clock };
        scene.gives(&format!("{KEY} {LAST_DAY}\n"));
        scene
    }

    /// The host has this in their own file.
    fn gives(&self, text: &str) {
        self.host
            .change(|content| drop(content.items.insert(GIVEN.to_owned(), file(text))));
    }

    fn kit(&self) -> Kit {
        let address = self.lium.address();
        let recipe = LiumRecipe::new((&address, &address), self.clock.clone(), Pace::default());
        let list = list::read(include_str!("../marketplaces.yaml")).expect("the list");
        let mut kit = Kit::new(list, |_| true, vec![Box::new(recipe)]);
        // Every build asks the same questions here.
        kit.can_displace = false;
        kit
    }

    fn run_as(&self, args: &[&str], person: Typist) -> Run {
        let run = run_at(&self.clock, &self.host, &self.kit(), args, person, true);
        for secret in [KEY, SECRETS] {
            assert!(!run.text().contains(secret), "{}", run.text());
        }
        run
    }

    #[track_caller]
    fn is(&self, args: &[&str], exit: Exit) -> Run {
        let run = self.run_as(args, Typist::default());
        assert_eq!(run.exit, exit, "{args:?}: {}", run.text());
        run
    }

    #[track_caller]
    fn setup(&self, listing: &str, price: &str, exit: Exit) -> Run {
        self.host.put("/answers", &answers(listing, price));
        self.is(SETUP, exit)
    }

    /// The run ends so, and neither the machine nor the price is another one after it.
    #[track_caller]
    fn refuses(&self, listing: &str, price: &str, exit: Exit, says: &str) {
        self.host.put("/answers", &answers(listing, price));
        let (before, sent) = (self.host.content(), self.lium.sent().len());
        self.is(SETUP, exit).says(says);
        assert!(before == self.host.content(), "{listing}: {says}");
        assert_eq!(self.lium.sent().len(), sent, "{listing}: {says}");
    }

    fn settings(&self) -> Value {
        let settings = self.host.text(SETTINGS).expect("settings");
        serde_json::from_str(&settings).expect("JSON")
    }

    /// The coordinator paused the node, and wrote that down.
    fn is_paused_by_hostmux(&self) {
        self.lium.pause_by_hand(true);
        let pause = self.lium.pause_now();
        let text = json!({"format": 1, "node": NODE, "state": "paused", "pause": pause});
        self.host.put(&note(), &text.to_string());
    }

    fn verify(&self) -> (Exit, Value) {
        let run = self.run_as(&["verify", "--json"], Typist::default());
        let answer: Value = serde_json::from_str(&run.out).expect("JSON alone");
        (run.exit, answer["marketplaces"][0].clone())
    }
}

#[test]
fn the_key_is_connected_with_its_day_and_the_coordinator_is_told() {
    let scene = Scene::new();
    let run = scene.setup("keep", "2.5", Exit::Ok);
    let entry = json!({ "marketplace": "lium", "machine": NODE, "key_file": KEY_FILE });
    assert_eq!(scene.settings()["watched"], json!([entry]));
    let kept = scene.host.text(KEY_FILE).expect("the key");
    assert_eq!(kept.trim(), format!("{KEY}@{LAST_DAY}"));
    for (path, item) in &scene.host.content().items {
        let Item::File(file) = item else { continue };
        let has_key = String::from_utf8_lossy(&file.bytes).contains(KEY);
        assert!(!has_key || path == KEY_FILE || path == GIVEN, "{path}");
    }
    run.says("so this one can change your prices too");
    // Without the ID in the answers, the settings say which node it is.
    let text = answers("keep", "2.5").replace(&format!("    machine: {NODE}\n"), "");
    scene.host.put("/answers", &text);
    let before = scene.host.content();
    scene.is(SETUP, Exit::Ok);
    assert!(before == scene.host.content());
    assert!(scene.lium.sent().is_empty(), "setup changed the price");
}

/// Each risk takes a yes of its own, and Lium's rule is there in its own words.
#[test]
fn nothing_is_connected_without_each_yes() {
    for risk in ["lium-gpu-use", "lium-key", "lium-paused"] {
        let scene = Scene::new();
        let text = answers("keep", "2.5");
        let text = text
            .replace(&format!("{risk}, "), "")
            .replace(&format!(", {risk}"), "");
        scene.host.put("/answers", &text);
        let before = scene.host.content();
        scene.is(SETUP, Exit::Attention).says(risk);
        assert!(before == scene.host.content(), "{risk}");
    }
    let scene = Scene::new();
    scene.host.put("/answers", &answers("keep", "2.5"));
    let plan = scene.is(&["check", "--answers", "/answers"], Exit::Ok);
    plan.says("only Lium and its renters may use the node's GPUs");
    plan.says("breaks this rule as it is written");
    plan.says("hides nothing from these checks");
}

#[test]
fn what_cannot_be_watched_is_refused_before_anything_changes() {
    type Case = (fn(&Scene), Exit, &'static str);
    let cases: [Case; 8] = [
        (
            |it| it.gives(&format!("lpk_of-somebody-else {LAST_DAY}")),
            Exit::Attention,
            "does not answer as it does to the owner",
        ),
        (
            |it| it.gives(KEY),
            Exit::Attention,
            "does not say when the key ends",
        ),
        (
            |it| {
                it.host.put(
                    "/answers",
                    &it.host
                        .text("/answers")
                        .expect("them")
                        .replace(NODE, OTHER_NODE),
                )
            },
            Exit::Attention,
            "does not answer as it does to the owner",
        ),
        (
            |it| {
                let unknown = NODE.replace("0a1b", "0a1c");
                let text = it.host.text("/answers").expect("the answers");
                it.host.put("/answers", &text.replace(NODE, &unknown));
            },
            Exit::Attention,
            "Lium knows no node with this ID",
        ),
        (
            |it| {
                let text = it.host.text("/answers").expect("the answers");
                it.host.put("/answers", &text.replace(NODE, "1234"));
            },
            Exit::Failed,
            "`machine` is the marketplace's ID for this machine",
        ),
        (
            |it| {
                let other = json!({"specs": {"gpu": {"details": [{"uuid": "GPU-00000000"}]}}});
                it.lium
                    .fault(|it| drop(it.fields.insert("executor_info", other)));
            },
            Exit::Attention,
            "1 of them are in this machine, which has 2",
        ),
        (
            |it| {
                it.lium
                    .fault(|it| drop(it.fields.insert("executor_info", Value::Null)))
            },
            Exit::Attention,
            "does not name the GPUs",
        ),
        // Once connected, hostmux would resume a node that it paused before.
        (
            Scene::is_paused_by_hostmux,
            Exit::Attention,
            "hostmux did that when it watched Lium before",
        ),
    ];
    for (spoil, exit, says) in cases {
        let scene = Scene::new();
        scene.host.put("/answers", &answers("later", "2.5"));
        spoil(&scene);
        let before = scene.host.content();
        scene.is(SETUP, exit).says(says);
        assert!(before == scene.host.content(), "{says}");
    }
}

/// A key that setup wrote is used before one that is given, so the host has to take it away.
#[test]
fn a_key_that_ended_comes_with_what_to_do() {
    let scene = Scene::new();
    scene.setup("later", "2.5", Exit::Ok);
    scene.lium.fault(|it| it.key_is_over = true);
    scene.refuses(
        "later",
        "2.5",
        Exit::Attention,
        "Then remove /etc/hostmux/lium.key and run setup again with the new key",
    );
    // As it ends, `verify` says so, and the node is well otherwise.
    scene.lium.fault(|it| it.key_is_over = false);
    assert_eq!(scene.verify().0, Exit::Ok);
    scene.clock.advance(Duration::from_secs(355 * 86_400));
    let (exit, answer) = scene.verify();
    assert_eq!(exit, Exit::Attention, "{answer}");
    assert!(
        answer.to_string().contains("ends on 2026-12-31, in 9 days"),
        "{answer}"
    );
}

#[test]
fn the_price_is_the_hosts_and_within_what_lium_takes() {
    let scene = Scene::new();
    for (price, says) in [
        ("0.5", "from 1 to 4 dollars"),
        ("4.5", "from 1 to 4 dollars"),
    ] {
        scene.refuses("change", price, Exit::Attention, says);
    }
    scene.host.put("/answers", &answers("change", "2.5"));
    let plan = scene.is(DRY, Exit::Ok);
    plan.says("price_per_gpu = 2.5, now 2");
    plan.says("keeps their price until their rental ends");
    assert!(!plan.text().contains("soft limit"), "{}", plan.text());
    scene.host.put("/answers", &answers("change", "3.5"));
    scene.is(DRY, Exit::Ok).says("earns no idle pay");
    assert!(scene.lium.sent().is_empty());

    scene.setup("change", "2.5", Exit::Ok);
    let sent = json!({"price_per_gpu": 2.5, "apply_after_current_rental": true});
    assert_eq!(scene.lium.sent(), [sent]);
    // It has the price already.
    scene.setup("change", "2.5", Exit::Ok);
    scene.setup("keep", "9", Exit::Ok);
    assert_eq!(scene.lium.sent().len(), 1);

    // A Spot node has another least price.
    let scene = Scene::new();
    scene.lium.price_by_hand(2.0, "spot", None);
    scene.refuses(
        "change",
        "0.001",
        Exit::Attention,
        "from 0.005 to 4 dollars",
    );
    scene.setup("change", "0.5", Exit::Ok);
    assert_eq!(scene.lium.sent().len(), 1);
    // Lium's soft limit is about idle pay, which such a node does not get.
    scene.host.put("/answers", &answers("change", "3.5"));
    let plan = scene.is(DRY, Exit::Ok);
    assert!(!plan.text().contains("soft limit"), "{}", plan.text());
}

#[test]
fn a_price_is_not_changed_where_that_is_not_clear() {
    let scene = Scene::new();
    scene.refuses(
        "create",
        "2.5",
        Exit::Attention,
        "no listing that hostmux could make",
    );
    scene.lium.price_by_hand(2.0, "secure", Some(1.0));
    scene.refuses("change", "2.5", Exit::Attention, "Follow the market is on");
    scene.lium.price_by_hand(2.0, "secure", None);
    scene
        .lium
        .fault(|it| drop(it.fields.insert("gpu_type", json!("No such GPU"))));
    scene.refuses("change", "2.5", Exit::Attention, "publishes no limits");
    scene.lium.fault(|it| it.fields.clear());
    scene.setup("keep", "2.5", Exit::Ok);
    scene.is_paused_by_hostmux();
    scene.refuses("change", "2.5", Exit::Attention, "has the node paused");

    // Lium takes it and nothing comes of it. It is not sent again by itself.
    let scene = Scene::new();
    scene.lium.fault(|it| it.ignores = true);
    scene
        .setup("change", "2.5", Exit::Failed)
        .says("does not show the price");
    assert_eq!(scene.lium.sent().len(), 1);
}

/// Lets this come right after the answer to so many looks at the node.
fn at_look(
    lium: &liumdouble::Double,
    looks: usize,
    host: SimulatedHost,
    comes: fn(&SimulatedHost, &liumdouble::Double),
) {
    lium.after_node(move |lium| match looks {
        1 => comes(&host, lium),
        _ => at_look(lium, looks - 1, host, comes),
    });
}

/// Counts the looks at the node until a price is sent.
fn count_looks(lium: &liumdouble::Double, looks: Arc<AtomicUsize>) {
    lium.after_node(move |lium| {
        if lium.sent().is_empty() {
            looks.fetch_add(1, Ordering::SeqCst);
            count_looks(lium, looks);
        }
    });
}

/// The note stays once a hold has ended. It keeps no price from being changed after that.
#[test]
fn a_price_is_changed_after_a_hold_has_ended() {
    let over = written(|adapter, _| {
        adapter.block(&held()).expect("a pause");
        adapter.unblock(&Block::default()).expect("its end");
    });
    assert!(over.contains("\"state\":\"lifted\""), "{over}");
    let scene = Scene::new();
    scene.setup("change", "2.5", Exit::Ok);
    scene.host.put(&note(), &over);
    scene.setup("change", "3", Exit::Ok);
    assert_eq!(scene.lium.sent().len(), 2);
}

/// Otherwise nothing is sent, and the host is told what is so.
#[test]
fn a_price_is_not_changed_while_the_node_is_or_may_be_paused() {
    let lost = |adapter: &Lium, server: &Server| {
        server.fault(|it| it.loses_answer = true);
        assert!(adapter.block(&held()).is_err());
    };
    let cases = [
        (while_held(), "\"paused\"", "hostmux has the node paused"),
        (
            written(lost),
            "\"asking\"",
            "does not know yet what came of that",
        ),
        (
            written(|adapter, server| {
                lost(adapter, server);
                adapter.observe().expect("an observation");
            }),
            "\"lifted\"",
            "can still come",
        ),
        (
            written(|adapter, server| {
                adapter.block(&held()).expect("a pause");
                server.fault(|it| it.refuses = Some((403, "forbidden")));
                assert!(adapter.unblock(&Block::default()).is_err());
            }),
            "\"resuming\"",
            "is lifting its pause",
        ),
        ("{}".to_owned(), "{}", "cannot be understood"),
        (
            while_held().replace(NODE, OTHER_NODE),
            OTHER_NODE,
            "another node",
        ),
    ];
    for (text, state, says) in cases {
        assert!(text.contains(state), "{text}");
        let scene = Scene::new();
        scene.setup("change", "2.5", Exit::Ok);
        scene.host.put(&note(), &text);
        scene.refuses("change", "3", Exit::Attention, says);
    }
}

#[test]
fn a_price_is_sent_only_over_the_one_that_the_plan_shows() {
    type Comes = fn(&SimulatedHost, &liumdouble::Double);
    let cases: [(Comes, usize, &str); 5] = [
        (
            |host, _| host.put(&note(), &while_held()),
            0,
            "hostmux has the node paused",
        ),
        (|host, _| host.put(&note(), "{}"), 0, "cannot be understood"),
        (
            |host, _| support::hold(host),
            0,
            "this could offer a GPU that someone has",
        ),
        (
            |_, lium| lium.price_by_hand(3.0, "secure", None),
            1,
            "another one than the plan shows",
        ),
        // The price is the same, and Lium will replace whatever is sent.
        (
            |_, lium| lium.price_by_hand(2.0, "secure", Some(1.0)),
            1,
            "another one than the plan shows",
        ),
    ];
    // The looks of a run that goes through, up to the one before the request.
    let scene = Scene::new();
    scene.setup("later", "2.5", Exit::Ok);
    let looks = Arc::new(AtomicUsize::new(0));
    count_looks(&scene.lium, looks.clone());
    scene.setup("change", "2.5", Exit::Ok);
    let looks = looks.load(Ordering::SeqCst);
    for (comes, earlier, says) in cases {
        let scene = Scene::new();
        scene.setup("later", "2.5", Exit::Ok);
        at_look(&scene.lium, looks - earlier, scene.host.clone(), comes);
        scene.setup("change", "2.5", Exit::Failed).says(says);
        assert!(scene.lium.sent().is_empty(), "{says}");
    }
}

#[test]
fn verify_says_whether_a_renter_can_rent_it_and_why_not() {
    let scene = Scene::new();
    scene.setup("keep", "2.5", Exit::Ok);
    let says = |exit: Exit, listed: bool, what: &str| {
        let (got, answer) = scene.verify();
        assert_eq!(got, exit, "{answer}");
        assert_eq!(answer["listed"], json!(listed), "{answer}");
        assert!(answer.to_string().contains(what), "{what}: {answer}");
    };
    says(Exit::Ok, true, "can rent this node now");
    scene.lium.rent_through(&[0], Class::OnDemand);
    says(Exit::Ok, true, "have 1 of this node's 2 GPUs");
    scene.lium.rent_through(&[1], Class::OnDemand);
    says(Exit::Ok, true, "have every GPU");
    scene.lium.finish(0);
    scene.lium.finish(1);
    scene.lium.fault(|it| {
        it.fields = [
            ("listing_state", json!("validating")),
            ("computed_status", json!({"status": "VALIDATION_FAILED"})),
        ]
        .into();
    });
    says(Exit::Attention, false, "validating (VALIDATION_FAILED)");
    scene.lium.fault(|it| it.fields.clear());
    scene.lium.pause_by_hand(true);
    says(Exit::Attention, false, "Click Resume New Rentals");
    scene.host.put(&note(), "{}");
    says(Exit::Ok, true, "hostmux paused it for another marketplace");
}

/// What a rehearsal and `remove` go by.
#[test]
fn what_it_offers_tells_hostmuxs_pause_from_the_hosts_own() {
    let scene = Scene::new();
    scene.setup("keep", "2.5", Exit::Ok);
    let kit = scene.kit();
    let recipe = kit.recipe("lium").expect("the recipe");
    let setting = scene.settings()["watched"][0].clone();
    let offers = || {
        let offers = recipe.offers(&setting, &scene.host).expect("it is watched");
        let it = offers.expect("an answer");
        let sizes: Vec<usize> = it.offered.into_iter().collect();
        (it.is_listed, sizes, it.rented, it.displaceable, it.blocked)
    };
    assert_eq!(offers(), (true, vec![2], 0, 0, 0));
    scene.lium.rent_through(&[1], Class::OnDemand);
    assert_eq!(offers(), (true, vec![], 1, 0, 0));
    scene.lium.pause_by_hand(true);
    assert_eq!(offers(), (false, vec![], 1, 0, 0));
    scene.host.put(&note(), "{}");
    assert_eq!(offers(), (true, vec![], 1, 0, 1));
    scene.lium.finish(1);
    scene.lium.rent_through(&[0, 1], Class::Interruptible);
    assert_eq!(offers(), (true, vec![], 0, 2, 0));
}

/// A key that was read before is in no message either, with its day or without.
#[test]
fn a_key_from_before_is_hidden_too() {
    let scene = Scene::new();
    scene.setup("keep", "2.5", Exit::Ok);
    let kit = scene.kit();
    let recipe = kit.recipe("lium").expect("the recipe");
    let setting = scene.settings()["watched"][0].clone();
    let offers = || recipe.offers(&setting, &scene.host).expect("it is watched");
    offers().expect("an answer");
    let other = file(&format!("lpk_another-key@{LAST_DAY}"));
    scene
        .host
        .change(|content| drop(content.items.insert(KEY_FILE.to_owned(), other)));
    let body = json!({"error": {"code": KEY}}).to_string();
    scene.lium.fault(|it| it.answer = Some((400, body)));
    let said = offers().expect_err("no answer");
    assert!(said.contains("400") && !said.contains(KEY), "{said}");
}

/// Nothing watches it after that, so whoever takes it out is told and decides when it goes on.
#[test]
fn a_node_that_hostmux_paused_stays_paused_and_is_named_when_hostmux_goes() {
    let scene = Scene::new();
    scene.setup("keep", "2.5", Exit::Ok);
    scene.is_paused_by_hostmux();
    scene
        .is(REMOVE, Exit::Attention)
        .says("Run this again then");
    let run = scene.is(UNINSTALL, Exit::Attention);
    run.says(&format!(
        "hostmux paused new rentals of your node {NODE} on Lium"
    ));
    run.says("Once none of them has a GPU here, resume them");
    assert!(scene.lium.is_paused());

    // A pause of the host's own is nothing that hostmux leaves behind.
    let scene = Scene::new();
    scene.setup("keep", "2.5", Exit::Ok);
    scene.lium.pause_by_hand(true);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.lium.is_paused() && scene.host.text(KEY_FILE).is_none());
}

/// What is written down of a pause says whose it is. An answer that is behind does not.
#[test]
fn a_pause_that_shows_late_is_named_when_hostmux_goes() {
    let scene = Scene::new();
    scene.setup("keep", "2.5", Exit::Ok);
    scene.lium.pause_by_hand(true);
    let write = |pause: &str| {
        let text = json!({"format": 1, "node": NODE, "state": "paused", "pause": pause});
        scene.host.put(&note(), &text.to_string());
    };
    let kit = scene.kit();
    let recipe = kit.recipe("lium").expect("the recipe");
    let setting = scene.settings()["watched"][0].clone();
    let left = || {
        scene.lium.fault(|it| {
            it.fields = [
                ("new_rentals_pause_requested_at", Value::Null),
                ("pause_id", Value::Null),
                ("listing_state", json!("listed")),
            ]
            .into();
        });
        scene
            .lium
            .after_node(|lium| lium.fault(|it| it.fields.clear()));
        recipe.leftover(&setting, &scene.host, false)
    };
    write("0a1b2c3d-1111-4000-8000-000000000301");
    let said = left().expect("an answer");
    assert!(
        said.len() == 1 && said[0].contains("stay paused"),
        "{said:?}"
    );
    // The one that is there is another one.
    write("0a1b2c3d-1111-4000-8000-000000000299");
    assert_eq!(left().expect("an answer"), [] as [String; 0]);
}

/// hostmux asked for a pause and never learned its ID. It is named all the same. One that is over
/// is not, and then Lium is not asked either.
#[test]
fn a_pause_that_was_only_asked_for_is_named_when_hostmux_goes() {
    let scene = Scene::new();
    scene.setup("keep", "2.5", Exit::Ok);
    scene.lium.pause_by_hand(true);
    let pause = scene.lium.pause_now();
    let kit = scene.kit();
    let recipe = kit.recipe("lium").expect("the recipe");
    let setting = scene.settings()["watched"][0].clone();
    let left = |more: Value| {
        let mut text = json!({"format": 1, "node": NODE, "pause": null});
        for (name, value) in more.as_object().expect("fields") {
            text[name] = value.clone();
        }
        scene.host.put(&note(), &text.to_string());
        recipe.leftover(&setting, &scene.host, false)
    };
    let late = "2026-01-01T00:02:00Z";
    let said = left(json!({"state": "asking"})).expect("an answer");
    assert!(
        said.len() == 1 && said[0].contains("stay paused"),
        "{said:?}"
    );
    // One that came after a lost request may be the host's own.
    let said = left(json!({"state": "lifted", "late": late})).expect_err("no answer");
    assert!(said.contains("cannot be told"), "{said}");
    let before = scene.lium.log().len();
    let over = json!({"state": "lifted", "lifted": [pause]});
    assert_eq!(left(over).expect("an answer"), [] as [String; 0]);
    assert_eq!(scene.lium.log().len(), before);
}

/// A person is asked for the ID by its name, the key, the listing and the price.
#[test]
fn a_person_is_asked_for_everything_that_is_sent() {
    let scene = Scene::new();
    let lines = [
        "lium", "1x", "1234", NODE, "change", "2.5", "", "yes", "yes", "yes", "yes", "yes",
    ];
    let person = Typist {
        is_there: true,
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        unseen: [format!("{KEY}@{LAST_DAY}")].into(),
        meanwhile: None,
    };
    let run = scene.run_as(&["setup"], person);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Lium's node ID for this machine");
    run.says("Lium has this node for 2 dollars per GPU-hour");
    assert_eq!(scene.lium.sent().len(), 1);
}

#[test]
fn the_page_asks_for_the_same_values() {
    let scene = Scene::new();
    let clock = scene.clock.clone();
    let page = page::Page::start_at(clock, &scene.host, scene.kit(), true, page::limits());
    page.open();
    page.goes_on("/marketplaces", &[("of:lium", "yes")], "/keys");
    page.get("/keys").says("node ID");
    let key = format!("{KEY}@{LAST_DAY}");
    let number = [
        ("machine:lium", "1234"),
        ("key:lium:coordinator", key.as_str()),
    ];
    page.form("/keys", &number)
        .says("This has to be an ID such as");
    let keys = [
        ("machine:lium", NODE),
        ("key:lium:coordinator", key.as_str()),
    ];
    page.goes_on("/keys", &keys, "/price");
    page.get("/price").says("Lium has this node");
    let values = [("listing:lium", "change"), ("price:0", "2.5")];
    page.goes_on("/price", &values, "/last");
}

/// Two that do not ask are a risk of their own, and so are three.
#[test]
fn beside_another_watched_marketplace_it_takes_one_more_yes() {
    let kit = Kit::of_this_build();
    let has_it = |names: &[&str]| {
        let chosen = names
            .iter()
            .map(|name| ((*name).to_owned(), Choice::default()));
        let choices = Choices {
            chosen: chosen.collect(),
            ..Choices::default()
        };
        kit.risks(&choices)
            .iter()
            .any(|risk| risk.id == TWO_WATCHED)
    };
    assert!(!has_it(&["lium"]));
    #[cfg(feature = "vast")]
    assert!(has_it(&["lium", "vast"]));
    #[cfg(feature = "clore")]
    assert!(has_it(&["lium", "clore"]));
    #[cfg(all(feature = "vast", feature = "clore"))]
    assert!(has_it(&["lium", "vast", "clore"]));
}
