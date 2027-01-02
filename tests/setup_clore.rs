//! Setup, `verify`, `remove` and `uninstall` with Clore.ai's recipe, on the simulated machine and
//! before a double of Clore.ai. Nothing here reaches a real machine or marketplace.

#![cfg(feature = "clore")]

#[path = "../tools/cloredouble/mod.rs"]
#[allow(dead_code)]
mod cloredouble;
#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cloredouble::{KEY, NAME, SERVER, Server};
use hostmux::Exit;
use hostmux::adapter::clore::{CALLS, Pace};
use hostmux::clock::ManualClock;
use hostmux::engine::Step;
use hostmux::engine::host::FileAt;
use hostmux::engine::simulated::{Content, Item, SimulatedHost, ended};
use hostmux::names::Class;
use hostmux::recipe::clore::{CloreRecipe, KEY_FILE};
use hostmux::recipe::{At, Choices, Kit, Recipe, Setting, list};
use serde_json::{Value, json};
use support::{Run, SETUP, Typist, UNINSTALL, run_at};

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
const SOFTWARE: &str = "/opt/clore-hosting";
const AUTH: &str = "/opt/clore-hosting/client/auth";
const DRY: &[&str] = &["setup", "--answers", "/answers", "--dry-run"];
const REMOVE: &[&str] = &["remove", "clore", "--yes"];
const TOKEN: &str = "planted0token0of0a0server";
const NO_KEY: &str = "the file with the coordinator's key is not there";
const INSTALLER: &str = "#!/bin/bash\n# a double of Clore.ai's installer\n";

fn answers(listing: &str) -> String {
    let values = match listing {
        "create" | "change" => "    commitments: { longest_rental: 48, minimum_bid: 0.10 }\n",
        _ => "",
    };
    format!(
        "format: 1\nmarketplaces:\n  clore:\n    listing: {listing}\n    machine: {SERVER}\n\
         {values}    keys:\n      coordinator: {{ file: /keys/coordinator }}\n\
         prices: {{ Simulated GPU: 0.42 }}\n\
         accept_risks: [clore-key, clore-whole-listing, clore-part, clore-renewals]\n"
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

/// Where the coordinator writes down that it hid the server.
fn note() -> String {
    format!("/var/lib/hostmux/{}", hostmux::adapter::clore::NOTE)
}

fn directory() -> Item {
    Item::Directory(0o755, 0, 0)
}

/// A machine that is on Clore.ai, and a host with their key.
struct Scene {
    host: SimulatedHost,
    clore: Server,
    clock: Arc<ManualClock>,
}

fn loses_the_key(scene: &Scene) {
    let host = &scene.host;
    host.change(|content| drop(content.items.remove(KEY_FILE)));
}

/// Every request that a test made is one that the document lists, and none came too soon.
impl Drop for Scene {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for (method, path) in self.clore.log() {
            let is_known = |it: &(&str, &str, &str)| it.0 == method && it.1 == path;
            assert!(CALLS.iter().any(is_known), "{method} {path}");
        }
        assert_eq!(self.clore.too_soon(), 0, "one request a second");
    }
}

impl Scene {
    fn new() -> Self {
        let clock = Arc::new(ManualClock::default());
        let clore = Server::start(2, clock.clone());
        let host = SimulatedHost::ready();
        host.change(|content| {
            content.items.insert(SOFTWARE.to_owned(), directory());
            content.items.insert(AUTH.to_owned(), file("a secret"));
            let key = "/keys/coordinator".to_owned();
            content.items.insert(key, file(KEY));
        });
        Self { host, clore, clock }
    }

    fn hidden() -> Self {
        let scene = Self::new();
        scene.clore.by_hand(|it| *it.is_hidden = true);
        scene
    }

    fn kit(&self) -> Kit {
        let address = self.clore.address();
        let recipe = CloreRecipe::new(&address, &address, self.clock.clone(), Pace::default());
        let list = list::read(include_str!("../marketplaces.yaml")).expect("the list");
        let mut kit = Kit::new(list, |_| true, vec![Box::new(recipe)]);
        // Every build asks the same questions here.
        kit.can_displace = false;
        kit
    }

    fn run_as(&self, args: &[&str], person: Typist) -> Run {
        // Another process knows nothing of the last request of the one before.
        self.clock.advance(Duration::from_secs(2));
        let run = run_at(&self.clock, &self.host, &self.kit(), args, person, true);
        for secret in [KEY, TOKEN, cloredouble::INIT_TOKEN] {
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
    fn setup(&self, listing: &str, exit: Exit) -> Run {
        self.host.put("/answers", &answers(listing));
        self.is(SETUP, exit)
    }

    /// The run ends so, and neither the machine nor the server is another one after it.
    #[track_caller]
    fn refuses(&self, listing: &str, exit: Exit, says: &str) {
        self.host.put("/answers", &answers(listing));
        let (before, sent) = (self.host.content(), self.clore.sent().len());
        self.is(SETUP, exit).says(says);
        assert!(before == self.host.content(), "{listing}: {says}");
        assert_eq!(self.clore.sent().len(), sent, "{listing}: {says}");
    }

    fn settings(&self) -> Value {
        let settings = self.host.text(SETTINGS).expect("settings");
        serde_json::from_str(&settings).expect("JSON")
    }

    /// The coordinator hid the server, and wrote that down.
    fn is_hidden_by_hostmux(&self) {
        self.clore.by_hand(|it| *it.is_hidden = true);
        self.host.put(&note(), "{}");
    }

    fn verify(&self) -> (Exit, Value) {
        let run = self.run_as(&["verify", "--json"], Typist::default());
        let answer: Value = serde_json::from_str(&run.out).expect("JSON alone");
        (run.exit, answer["marketplaces"][0].clone())
    }
}

#[test]
fn the_key_is_connected_and_the_coordinator_is_told() {
    let scene = Scene::new();
    let run = scene.setup("keep", Exit::Ok);
    let entry = json!({ "marketplace": "clore", "machine": SERVER, "key_file": KEY_FILE });
    assert_eq!(scene.settings()["watched"], json!([entry]));
    assert_eq!(scene.host.text(KEY_FILE).expect("the key").trim(), KEY);
    for (path, item) in &scene.host.content().items {
        let Item::File(file) = item else { continue };
        let has_key = String::from_utf8_lossy(&file.bytes).contains(KEY);
        let is_its_own = path == KEY_FILE || path == "/keys/coordinator";
        assert!(!has_key || is_its_own, "{path}");
    }
    run.says("so this one can change your prices and your account too");
    // Without the number in the answers, the settings say which server it is.
    let text = answers("keep").replace(&format!("    machine: {SERVER}\n"), "");
    scene.host.put("/answers", &text);
    let before = scene.host.content();
    scene.is(SETUP, Exit::Ok);
    assert!(before == scene.host.content());
    assert!(scene.clore.sent().is_empty(), "setup changed the server");
    // Another marketplace's kind of ID is no number, and is not passed over for the one that the
    // settings have.
    let other = answers("keep").replace(
        &format!("machine: {SERVER}"),
        "machine: 0a1b2c3d-0000-4000-8000-000000000001",
    );
    scene.host.put("/answers", &other);
    let before = scene.host.content();
    scene
        .is(SETUP, Exit::Failed)
        .says("`machine` is the marketplace's number for this machine, above 0");
    assert!(before == scene.host.content());
    // Each of its risks takes a yes of its own.
    let text = answers("keep").replace("clore-key, ", "");
    let scene = Scene::new();
    scene.host.put("/answers", &text);
    let before = scene.host.content();
    scene.is(SETUP, Exit::Attention).says("clore-key");
    assert!(before == scene.host.content());
}

#[test]
fn what_cannot_be_watched_is_refused_before_anything_changes() {
    type Case = (fn(&Scene), Exit, &'static str);
    let cases: [Case; 7] = [
        (
            |it| {
                it.host.change(|content| {
                    drop(
                        content
                            .items
                            .insert("/keys/coordinator".to_owned(), file("another-key-0000")),
                    )
                })
            },
            Exit::Attention,
            "Clore.ai does not know the key",
        ),
        (
            |it| it.clore.fault(|it| drop(it.fields.insert("id", json!(77)))),
            Exit::Attention,
            "this key's account has no server 5100",
        ),
        (
            |it| {
                it.clore.fault(|it| {
                    drop(
                        it.fields
                            .insert("specs", json!({"gpu": "3x Simulated GPU"})),
                    )
                })
            },
            Exit::Attention,
            "Clore.ai counts 3 GPUs on server 5100, and the driver here 2",
        ),
        (
            |it| {
                it.clore
                    .fault(|it| drop(it.fields.insert("specs", json!(null))))
            },
            Exit::Failed,
            "does not say clearly how many GPUs",
        ),
        // It could not hide a server whose listing it does not understand.
        (
            |it| {
                it.clore
                    .by_hand(|it| *it.autoprice = json!("profitability"))
            },
            Exit::Attention,
            "hostmux cannot send this one again",
        ),
        (
            |it| {
                it.host
                    .change(|content| drop(content.items.remove(SOFTWARE)))
            },
            Exit::Attention,
            "Clore.ai",
        ),
        // Once connected, hostmux would show a server that it hid before.
        (
            Scene::is_hidden_by_hostmux,
            Exit::Attention,
            "hostmux did that when it watched Clore.ai before",
        ),
    ];
    for (spoil, exit, says) in cases {
        let scene = Scene::new();
        spoil(&scene);
        scene.refuses("later", exit, says);
    }
    let scene = Scene::new();
    let text = answers("later").replace(&format!("    machine: {SERVER}\n"), "");
    scene.host.put("/answers", &text);
    scene
        .is(SETUP, Exit::Attention)
        .says("`marketplaces.clore.machine`");
}

/// A key that setup wrote is used before one that is given, so the host has to take it away.
#[test]
fn a_key_that_clore_refuses_later_comes_with_what_to_do() {
    let scene = Scene::new();
    scene.setup("later", Exit::Ok);
    scene.host.change(|content| {
        let Some(Item::File(key)) = content.items.get_mut(KEY_FILE) else {
            panic!("the key");
        };
        key.bytes = b"another-key-0000".to_vec();
    });
    scene.refuses(
        "later",
        Exit::Attention,
        "Then remove /etc/hostmux/clore.key and run setup again with the new key",
    );
}

/// The price of two GPUs for a day, and nothing that the host did not say.
#[test]
fn a_listing_is_made_with_the_values_of_the_plan_and_no_others() {
    let scene = Scene::hidden();
    scene.host.put("/answers", &answers("create"));
    let plan = scene.is(DRY, Exit::Ok);
    plan.says("CLORE-Blockchain_on_demand = \"20.16 USD\", now 240");
    plan.says("availability = true, now false");
    plan.says("mrl = 48, now 72");
    plan.says("15% more of what is not paid in CLORE");
    assert!(scene.clore.sent().is_empty());
    scene.setup("create", Exit::Ok);
    let sent = scene.clore.sent();
    assert_eq!(
        sent,
        [json!({
            "name": NAME,
            "availability": true,
            "mrl": 48,
            "enabled-CLORE-Blockchain": true,
            "enabled-USD-Blockchain": false,
            "enabled-bitcoin": false,
            "bitcoin_on_demand": 0.1,
            "bitcoin_spot": 0.1,
            "autoprice": {"CLORE-Blockchain": "usd"},
            "usd_pricing": {"CLORE-Blockchain": {"on_demand": 20.16, "spot": 4.8}},
        })]
    );
    assert!(!scene.clore.is_hidden());
    plan.says("so 0.1 BTC goes with it");
    // It has the values already.
    scene.setup("create", Exit::Ok);
    scene.setup("change", Exit::Ok);
    assert_eq!(scene.clore.sent().len(), 1);
    // The other currencies, only for who asks for them.
    let all = answers("change").replace(
        "    keys:\n",
        "    advanced: { enabled-USD-Blockchain: 1, enabled-bitcoin: 1 }\n    keys:\n",
    );
    scene.host.put("/answers", &all);
    scene.is(SETUP, Exit::Ok);
    let sent = scene.clore.sent().pop().expect("the settings");
    assert_eq!(sent["USD-Blockchain_on_demand"], json!(20.16));
    assert_eq!(sent["usd_pricing"]["bitcoin"]["spot"], json!(4.8));
}

#[test]
fn a_listing_is_changed_only_by_the_answer_that_names_it() {
    let listed = Scene::new;
    for (scene, listing, says) in [
        (listed(), "create", "`change` gives it your values"),
        (Scene::hidden(), "keep", "there is no listing to keep"),
        (Scene::hidden(), "change", "no listing to change"),
    ] {
        scene.refuses(listing, Exit::Attention, says);
    }
    let scene = listed();
    let text = answers("change").replace("longest_rental: 48", "longest_rental: 5");
    scene.host.put("/answers", &text);
    scene
        .is(SETUP, Exit::Attention)
        .says("from 6 to 3000 hours");
    assert!(scene.clore.sent().is_empty());
    scene.setup("change", Exit::Ok).says("now 240");
    assert_eq!(scene.clore.sent().len(), 1);
    // While hostmux hides it, new values would show it.
    scene.setup("keep", Exit::Ok);
    scene.is_hidden_by_hostmux();
    scene.setup("keep", Exit::Ok);
    scene.clore.by_hand(|it| *it.hours = 24);
    scene.refuses("change", Exit::Attention, "New values would show it again");
}

/// Lets this come right after the answer to so many looks at the server.
fn at_look(
    clore: &cloredouble::Double,
    looks: usize,
    host: SimulatedHost,
    comes: fn(&SimulatedHost, &cloredouble::Double),
) {
    clore.after_config(move |clore| match looks {
        1 => comes(&host, clore),
        _ => at_look(clore, looks - 1, host, comes),
    });
}

/// Has hostmux hide the server once a request was refused, and Clore.ai take the next one.
fn after_a_refusal(clore: &cloredouble::Double, host: SimulatedHost) {
    clore.after_config(move |clore| match clore.sent().is_empty() {
        true => after_a_refusal(clore, host),
        false => {
            clore.fault(|it| it.refuses = None);
            host.put(&note(), "{}");
        }
    });
}

/// The coordinator saw a renter on another marketplace that does not ask it.
fn rents_elsewhere(host: &SimulatedHost) {
    support::hold(host);
    let path = "/var/lib/hostmux/holds.json";
    let text = host.text(path).expect("the holds");
    let mut book: Value = serde_json::from_str(&text).expect("JSON");
    book["holds"] = json!([]);
    book["rentals"] = json!([{
        "marketplace": "alpha",
        "gpu": "GPU-00000000",
        "class": "on_demand",
        "since": "2027-01-01T00:00:00Z",
    }]);
    host.put(path, &book.to_string());
}

/// Counts the looks at the server until something is sent.
fn count_looks(clore: &cloredouble::Double, looks: Arc<AtomicUsize>) {
    clore.after_config(move |clore| {
        if clore.sent().is_empty() {
            looks.fetch_add(1, Ordering::SeqCst);
            count_looks(clore, looks);
        }
    });
}

#[test]
fn a_listing_is_sent_once_and_only_over_the_one_that_the_plan_shows() {
    type Comes = fn(&SimulatedHost, &cloredouble::Double);
    let cases: [(Comes, usize, &str); 4] = [
        (
            |host, _| host.put(&note(), "{}"),
            0,
            "hostmux hides the server now for another marketplace",
        ),
        (
            |host, _| support::hold(host),
            0,
            "this could offer a GPU that someone has",
        ),
        (
            |host, _| rents_elsewhere(host),
            0,
            "A renter of alpha has GPU-00000000",
        ),
        (
            |_, clore| clore.by_hand(|it| *it.hours = 24),
            1,
            "another one than the plan shows",
        ),
    ];
    // The looks of a run that goes through, up to the one before the request.
    let scene = Scene::new();
    scene.setup("later", Exit::Ok);
    let looks = Arc::new(AtomicUsize::new(0));
    count_looks(&scene.clore, looks.clone());
    scene.setup("change", Exit::Ok);
    let looks = looks.load(Ordering::SeqCst);
    for (comes, earlier, says) in cases {
        let scene = Scene::new();
        scene.setup("later", Exit::Ok);
        at_look(&scene.clore, looks - earlier, scene.host.clone(), comes);
        scene.setup("change", Exit::Failed).says(says);
        assert!(scene.clore.sent().is_empty(), "{says}");
    }
    // Nor is it sent a second time without another look, if Clore.ai did not take the first.
    let scene = Scene::new();
    scene.setup("later", Exit::Ok);
    scene.clore.fault(|it| it.refuses = Some(5));
    after_a_refusal(&scene.clore, scene.host.clone());
    scene.setup("change", Exit::Failed).says(cases[0].2);
    assert_eq!(scene.clore.sent().len(), 1);
    // No answer, and it is there.
    let scene = Scene::hidden();
    scene.clore.fault(|it| it.loses_answer = true);
    scene.setup("create", Exit::Ok);
    assert_eq!(scene.clore.sent().len(), 1);
    // Said to be there, and it is not.
    let scene = Scene::hidden();
    scene.clore.fault(|it| it.ignores = true);
    let run = scene.setup("create", Exit::Failed);
    run.says("It was sent once and is not sent again by itself");
    assert_eq!(scene.clore.sent().len(), 1);
}

/// A renter of another watched marketplace is in the way before anybody is asked for a yes, also if
/// nobody says which GPUs they have.
#[test]
fn a_listing_waits_for_a_renter_of_another_watched_marketplace() {
    for (unplaced, says) in [
        (false, "A renter of alpha has GPU-00000000"),
        (true, "Somebody rents a part of this machine on alpha"),
    ] {
        let scene = Scene::new();
        scene.setup("later", Exit::Ok);
        rents_elsewhere(&scene.host);
        let path = "/var/lib/hostmux/holds.json";
        let text = scene.host.text(path).expect("the holds");
        let text = text.replace("\"gpu\"", &format!("\"unplaced\":{unplaced},\"gpu\""));
        scene.host.put(path, &text);
        scene.host.put("/answers", &answers("change"));
        let run = scene.is(
            &["list", "clore", "--answers", "/answers", "--yes"],
            Exit::Attention,
        );
        run.says(says);
        run.says("Run this again once the GPUs are free");
    }
}

#[test]
fn verify_says_whether_a_renter_can_rent_it_and_why_not() {
    let scene = Scene::new();
    scene.setup("keep", Exit::Ok);
    let says = |exit: Exit, listed: bool, what: &str| {
        let (got, answer) = scene.verify();
        assert_eq!(got, exit, "{answer}");
        assert_eq!(answer["listed"], json!(listed), "{answer}");
        assert!(answer.to_string().contains(what), "{what}: {answer}");
    };
    says(Exit::Ok, true, "2 of its 2 GPUs are free");
    scene.clore.rent_through(0, Class::OnDemand);
    says(Exit::Ok, true, "1 of its 2 GPUs are free");
    says(Exit::Ok, true, "only if all are of one model");
    scene
        .clore
        .fault(|it| drop(it.fields.insert("tenants", json!([]))));
    says(Exit::Ok, true, "does not say clearly how many GPUs");
    scene.clore.fault(|it| it.fields.clear());
    scene.clore.rent_through(1, Class::OnDemand);
    says(Exit::Ok, true, "have every GPU");
    scene.clore.finish(0);
    scene.clore.finish(1);
    scene
        .clore
        .fault(|it| drop(it.fields.insert("online", json!(false))));
    says(Exit::Attention, true, "does not hear from this server");
    scene.clore.fault(|it| it.fields.clear());
    scene.clore.by_hand(|it| *it.is_hidden = true);
    says(Exit::Attention, false, "Make it available");
    scene.host.put(&note(), "{}");
    says(Exit::Ok, true, "hostmux hides it for another marketplace");
}

fn sets_up_again(scene: &Scene) {
    scene.setup("keep", Exit::Ok);
}

fn moves_the_settings_away(scene: &Scene) {
    let host = &scene.host;
    host.change(|content| drop(content.items.remove(SETTINGS)));
    sets_up_again(scene);
}

/// Without the key's file, or without what the settings say of Clore.ai, the host is told what to
/// do, and that leads on.
#[test]
fn verify_says_what_to_do_if_clore_cannot_be_asked() {
    type Case = (fn(&Scene), &'static str, &'static str, fn(&Scene));
    let cases: [Case; 2] = [
        (
            loses_the_key,
            NO_KEY,
            "Run `hostmux setup` again, with the key",
            sets_up_again,
        ),
        (
            |scene| {
                let settings = scene.host.text(SETTINGS).expect("settings");
                let settings = settings.replace("\"key_file\"", "\"no_file\"");
                scene.host.put(SETTINGS, &settings);
            },
            "the coordinator's settings do not give Clore.ai's number",
            "move the file away first",
            moves_the_settings_away,
        ),
    ];
    for (breaks, why, next, leads_on) in cases {
        let scene = Scene::new();
        scene.setup("keep", Exit::Ok);
        breaks(&scene);
        let (exit, answer) = scene.verify();
        assert_eq!(exit, Exit::Attention, "{answer}");
        let wait = &answer["waits"][0];
        assert_eq!(wait["who"], "you", "{answer}");
        let what = wait["what"].as_str().expect("what it waits for");
        assert!(what.contains(why) && what.contains(next), "{what}");
        leads_on(&scene);
        let (_, answer) = scene.verify();
        assert!(!answer.to_string().contains(why), "{answer}");
    }
}

/// Who takes Clore.ai away is told to look at the server there, and not to connect it again.
#[test]
fn whoever_takes_clore_away_without_the_key_is_not_sent_back_to_setup() {
    let untold = format!("Who is there now cannot be told: {NO_KEY}");
    let look_at_it = format!("{NO_KEY}. Look at it in");
    for (args, says) in [
        (&["remove", "clore", "--dry-run"][..], &untold),
        (REMOVE, &untold),
        (&["uninstall", "--dry-run"], &look_at_it),
        (UNINSTALL, &look_at_it),
    ] {
        let scene = Scene::new();
        scene.setup("keep", Exit::Ok);
        scene.is_hidden_by_hostmux();
        loses_the_key(&scene);
        let run = scene.run_as(args, Typist::default());
        run.says(says);
        assert!(!run.text().contains("with the key"), "{}", run.text());
    }
}

/// A rehearsal only says why it cannot tell. `verify`, which comes after it, has the way on.
#[test]
fn a_rehearsal_without_clores_key_says_only_why_it_cannot_tell() {
    let scene = Scene::new();
    scene.setup("keep", Exit::Ok);
    loses_the_key(&scene);
    scene.host.set_coordinator(Some(Arc::new(|method, path, _| {
        assert_eq!(method, "GET", "nothing is taken");
        let gpu = json!({ "state": "free", "holds": [] });
        let sharing = json!({ "state": "not_yet_proven" });
        Ok((
            200,
            match path {
                "/v1/gpus" => json!({ "gpus": [gpu] }),
                _ => json!({ "sharing": sharing }),
            },
        ))
    })));
    let run = scene.run_as(&["verify", "--json", "--rehearse"], Typist::default());
    let answer: Value = serde_json::from_str(&run.out).expect("JSON alone");
    assert_eq!(answer["rehearsal"]["state"], "unclear", "{answer}");
    let says = format!("Clore.ai: {NO_KEY}");
    assert_eq!(answer["rehearsal"]["says"], says, "{answer}");
}

/// What a rehearsal and `remove` go by: a server that hostmux hides is listed and blocked, and one
/// that the host hides is neither.
#[test]
fn what_it_offers_tells_hostmuxs_block_from_the_hosts_own() {
    let scene = Scene::new();
    scene.setup("keep", Exit::Ok);
    scene.clock.advance(Duration::from_secs(2));
    let kit = scene.kit();
    let recipe = kit.recipe("clore").expect("the recipe");
    let setting = scene.settings()["watched"][0].clone();
    let offers = || {
        let offers = recipe.offers(&setting, &scene.host).expect("it is watched");
        let it = offers.expect("an answer");
        let sizes: Vec<usize> = it.offered.into_iter().collect();
        (it.is_listed, sizes, it.rented, it.displaceable, it.blocked)
    };
    assert_eq!(offers(), (true, vec![1, 2], 0, 0, 0));
    scene.clore.rent_through(1, Class::OnDemand);
    assert_eq!(offers(), (true, vec![1], 1, 0, 0));
    scene.clore.by_hand(|it| *it.is_hidden = true);
    assert_eq!(offers(), (false, vec![], 1, 0, 0));
    scene.host.put(&note(), "{}");
    assert_eq!(offers(), (true, vec![], 1, 0, 1));
    scene.clore.finish(1);
    scene.clore.rent_through(0, Class::Interruptible);
    assert_eq!(offers(), (true, vec![], 0, 2, 0));
}

/// Nothing watches it after that, so whoever takes it out is told and decides when it shows.
#[test]
fn a_server_that_hostmux_hid_stays_hidden_and_is_named_when_hostmux_goes() {
    let scene = Scene::new();
    scene.setup("keep", Exit::Ok);
    scene.is_hidden_by_hostmux();
    let refused = scene.is(REMOVE, Exit::Attention);
    refused.says("Run this again then");
    let run = scene.is(UNINSTALL, Exit::Attention);
    run.says("hostmux hid your server 5100 on Clore.ai, and it stays hidden");
    run.says("Once none of them has a GPU here, make it available");
    assert!(scene.clore.is_hidden() && scene.clore.sent().is_empty());

    let scene = Scene::new();
    scene.setup("keep", Exit::Ok);
    scene.clore.by_hand(|it| *it.is_hidden = true);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.clore.sent().is_empty() && scene.host.text(KEY_FILE).is_none());
}

/// A person is asked for the number, the key, the listing and each of its values.
#[test]
fn a_person_is_asked_for_everything_that_is_sent() {
    let scene = Scene::hidden();
    let server = SERVER.to_string();
    let lines = [
        "clore", &server, "create", "5x", "48", "0.10", "0.42", "", "", "yes", "yes", "yes", "yes",
        "yes", "yes",
    ];
    let person = Typist {
        is_there: true,
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        unseen: [KEY.to_owned()].into(),
        meanwhile: None,
    };
    let run = scene.run_as(&["setup"], person);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("hours are a whole number");
    run.says("enabled-USD-Blockchain = 0");
    run.says("Replace the values of your listing on Clore.ai");
    assert_eq!(scene.clore.sent().len(), 1);
}

#[test]
fn the_page_asks_for_the_same_values() {
    let scene = Scene::hidden();
    let clock = scene.clock.clone();
    let page = page::Page::start_at(clock, &scene.host, scene.kit(), true, page::limits());
    page.open();
    page.goes_on("/marketplaces", &[("of:clore", "yes")], "/keys");
    let server = SERVER.to_string();
    let keys = [
        ("machine:clore", server.as_str()),
        ("key:clore:coordinator", KEY),
    ];
    let other = [
        ("machine:clore", "0a1b2c3d-0000-4000-8000-000000000001"),
        ("key:clore:coordinator", KEY),
    ];
    page.form("/keys", &other)
        .says("This has to be a number above 0");
    page.goes_on("/keys", &keys, "/price");
    page.get("/price").says("You have no listing there");
    let values = |hours: &'static str| {
        [
            ("listing:clore", "create"),
            ("commitment:clore:longest_rental", hours),
            ("commitment:clore:minimum_bid", "0.10"),
            ("advanced:clore:enabled-bitcoin", "1"),
            ("price:0", "0.42"),
        ]
    };
    let wrong = page.form("/price", &values("2 days"));
    wrong.says("hours are a whole number");
    page.goes_on("/price", &values("48"), "/last");
}

/// A machine without Clore.ai's software and Docker, and with a driver.
fn without_clore() -> Scene {
    let scene = Scene::hidden();
    scene.host.change(|content| {
        for path in [SOFTWARE, AUTH, "/usr/bin/nvidia-container-runtime"] {
            content.items.remove(path);
        }
        content.commands.remove("docker");
        content.services.remove("docker");
        content.commands.remove("nvidia-container-runtime");
        let fresh = SimulatedHost::fresh().content();
        content.commands.extend(fresh.commands);
        content.packages.extend(fresh.packages);
    });
    let text = answers("later").replace(
        "    keys:\n",
        "    keys:\n      init_token: { variable: CLORE_TOKEN }\n",
    );
    let text = format!("{text}accept_installs: [install-clore]\n");
    scene.host.put("/answers", &text);
    scene.host.set_variable("CLORE_TOKEN", TOKEN);
    let installer = Some((200, INSTALLER.to_owned()));
    scene.clore.fault(|it| it.installer = installer);
    plays(&scene.host, |_| {});
    scene
}

/// Has the double of Clore.ai's installer bring all of it, and then undo some. It ends with the
/// status 0 whatever became of it.
fn plays(host: &SimulatedHost, spoil: fn(&mut Content)) {
    host.set_installer(Arc::new(move |content: &mut Content, _: &[String]| {
        let ready = SimulatedHost::ready().content();
        content.items.insert(SOFTWARE.to_owned(), directory());
        content.items.insert(AUTH.to_owned(), file("a secret"));
        let runtime = "/usr/bin/nvidia-container-runtime";
        let program = ready.items[runtime].clone();
        content.items.insert(runtime.to_owned(), program);
        content.commands.extend(ready.commands);
        let docker = ready.services["docker"];
        content.services.insert("docker".to_owned(), docker);
        let own = "clore-hosting".to_owned();
        content.services.insert(own, docker);
        spoil(content);
        ended(0, &format!("registered with {TOKEN}"))
    }));
}

#[test]
fn clores_own_installer_is_run_and_setup_goes_on() {
    let scene = without_clore();
    let shown = scene.is(&["check", "--answers", "/answers"], Exit::Ok);
    shown.says("bash install --init-token <your init_token>`");
    shown.says(&hostmux::digest::sha256(INSTALLER.as_bytes()));
    shown.says("WHOEVER IS LOGGED IN HERE CAN SEE THE TOKEN");
    shown.says("ON OFFER RIGHT AFTER THAT");
    assert_eq!(scene.host.ran(), [""; 0]);
    let part = scene.is(SETUP, Exit::Attention);
    part.says("This part of setup is done");
    assert_eq!(scene.host.ran(), ["install", "--init-token", TOKEN]);
    assert_eq!(scene.clore.installers(), 2, "once for each run");
    assert!(scene.clore.log().is_empty(), "its API is not asked");
    for (path, item) in &scene.host.content().items {
        let Item::File(file) = item else { continue };
        assert!(
            !String::from_utf8_lossy(&file.bytes).contains(TOKEN),
            "{path}"
        );
    }
    let rest = scene.is(SETUP, Exit::Ok);
    assert!(!rest.text().contains("Run Clore.ai's own installer"));
    let undone = scene.is(UNINSTALL, Exit::Ok);
    undone.says("hostmux cannot undo what Clore.ai's installer did");
}

/// Status 0 is not enough, and what it left is never run over.
#[test]
fn an_installer_that_did_not_do_its_work_is_not_taken_and_not_run_again() {
    type Spoil = fn(&mut Content);
    let cases: [(Spoil, &str); 3] = [
        (|it| drop(it.items.remove(AUTH)), "client/auth is not there"),
        (
            |it| it.services.get_mut("clore-hosting").expect("it").is_active = false,
            "the service `clore-hosting` does not run",
        ),
        (
            |it| it.commands.retain(|name| name != "docker"),
            "there is no `docker`",
        ),
    ];
    for (spoil, says) in cases {
        let scene = without_clore();
        plays(&scene.host, spoil);
        scene.is(SETUP, Exit::Failed).says(says);
        let again = scene.is(SETUP, Exit::Attention);
        again.says("does not run it over what it left");
        again.says("start it again once nobody rents it");
        assert_eq!(scene.host.ran().len(), 3, "it ran once");
        // After the restart all of it runs.
        scene.host.change(|content| {
            content.items.insert(AUTH.to_owned(), file("a secret"));
            content
                .commands
                .extend(SimulatedHost::ready().content().commands);
            let own = content.services.get_mut("clore-hosting").expect("it");
            own.is_active = true;
        });
        scene
            .is(SETUP, Exit::Attention)
            .says("This part of setup is done");
        scene.is(SETUP, Exit::Ok);
    }
}

#[test]
fn an_installer_is_not_run_without_a_yes_beside_a_container_or_over_what_is_there() {
    type Spoil = fn(&Scene);
    let cases: [(Spoil, Exit, &str); 7] = [
        (
            |it| {
                let text = it.host.text("/answers").expect("the answers");
                let text = text.replace("accept_installs: [install-clore]\n", "");
                it.host.put("/answers", &text);
            },
            Exit::Attention,
            "install-clore",
        ),
        (
            |it| {
                it.host.change(|content| {
                    let ready = SimulatedHost::ready().content();
                    content.commands.extend(ready.commands);
                    content
                        .services
                        .insert("docker".to_owned(), ready.services["docker"]);
                    content
                        .containers
                        .insert("somebodys".to_owned(), "runc".to_owned());
                });
            },
            Exit::Attention,
            "NEVER REMOVE A RENTER'S CONTAINER",
        ),
        (
            |it| {
                it.host
                    .change(|content| drop(content.items.insert(SOFTWARE.to_owned(), directory())))
            },
            Exit::Attention,
            "hostmux does not run the installer over it",
        ),
        (
            |it| {
                it.clore
                    .fault(|it| it.installer = Some((302, String::new())))
            },
            Exit::Failed,
            "sends hostmux to another place",
        ),
        (
            |it| {
                it.clore
                    .fault(|it| it.installer = Some((200, "<html>".to_owned())))
            },
            Exit::Failed,
            "is no script",
        ),
        (
            |it| it.host.set_processor("aarch64"),
            Exit::Attention,
            "x86",
        ),
        (
            |it| {
                it.host
                    .set_variable("CLORE_TOKEN", "--onboarding-config abc")
            },
            Exit::Attention,
            "many machines at once",
        ),
    ];
    for (spoil, exit, says) in cases {
        let scene = without_clore();
        spoil(&scene);
        scene.is(SETUP, exit).says(says);
        assert_eq!(scene.host.ran(), [""; 0], "{says}");
    }
}

/// It installs Docker and the toolkit too. So a Docker from a snap is in its way, also one beside
/// another `docker`, and so is a toolkit that is there in part.
#[test]
fn an_installer_is_not_run_over_a_snap_or_a_toolkit_that_no_package_brought() {
    let runtime = "/usr/bin/nvidia-container-runtime";
    for (names, place, says, not) in [
        (&[][..], "/snap/docker", "as a snap", "/usr/local/bin"),
        (
            &["containerd.io"],
            "/snap/docker",
            "as a snap",
            "/usr/local/bin",
        ),
        // The one that answers says nothing of the snap's containers.
        (
            &["docker.io"],
            "/snap/docker",
            "as a snap",
            "/usr/local/bin",
        ),
        (
            &["nvidia-docker2!"],
            runtime,
            "so it installs nothing",
            "--configure -a",
        ),
    ] {
        let scene = without_clore();
        scene.host.change(|content| {
            content.items.insert(place.to_owned(), directory());
            for name in names {
                let mut package = content.packages["wget"].clone();
                package.is_whole = !name.ends_with('!');
                let name = name.trim_end_matches('!').to_owned();
                content.packages.insert(name, package);
            }
            if names.contains(&"docker.io") {
                content.commands.insert("docker".to_owned());
                let docker = SimulatedHost::ready().content().services["docker"];
                content.services.insert("docker".to_owned(), docker);
            }
        });
        let run = scene.is(SETUP, Exit::Attention);
        run.says(says);
        assert!(!run.text().contains(not), "{names:?}: {}", run.text());
        assert_eq!(scene.host.ran(), [""; 0], "{names:?}");
    }
}

/// Another marketplace, whose agent asks for each GPU, or which hostmux watches.
struct Beta {
    is_watched: bool,
}

impl Recipe for Beta {
    fn marketplace(&self) -> Option<&str> {
        Some("beta")
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        let entry = json!({ "marketplace": "beta", "uid": 1000 });
        Some(Setting::Cooperating(entry))
    }

    fn is_watched(&self) -> bool {
        self.is_watched
    }
}

/// A run on a machine that is to be on that one too.
fn beside_beta(scene: &Scene, is_watched: bool, args: &[&str]) -> Run {
    scene.clock.advance(Duration::from_secs(2));
    let answers = scene.host.text("/answers").expect("the answers");
    if !answers.contains("beta") {
        let beta = "marketplaces:\n  beta:\n    listing: later\n";
        let answers = answers.replace("marketplaces:\n", beta);
        scene.host.put("/answers", &answers);
    }
    let mut kit = scene.kit();
    let made_up = list::read(support::LIST).expect("the list");
    kit.marketplaces
        .extend(made_up.into_iter().filter(|it| it.name == "beta"));
    kit.recipes.push(Box::new(Beta { is_watched }));
    let person = Typist::default();
    run_at(&scene.clock, &scene.host, &kit, args, person, true)
}

/// Beside another marketplace there is no listing to end, because hostmux took it off.
#[test]
fn a_listing_that_hostmux_hides_is_not_the_hosts_to_end() {
    let scene = Scene::new();
    scene.host.put("/answers", &answers("keep"));
    let setup = beside_beta(&scene, false, SETUP);
    assert_eq!(setup.exit, Exit::Ok, "{}", setup.text());
    scene.is_hidden_by_hostmux();
    let refused = beside_beta(&scene, false, REMOVE);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("Do not make it available yourself");
}

/// The installer can put the machine on offer, so the yes to two comes before it.
#[test]
fn the_yes_to_a_second_watched_marketplace_comes_before_the_installer() {
    let scene = without_clore();
    let refused = beside_beta(&scene, true, SETUP);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("Risk two-watched");
    assert_eq!(scene.host.ran(), [""; 0]);
    let answers = scene.host.text("/answers").expect("the answers");
    let accepted = answers.replace("accept_risks: [", "accept_risks: [two-watched, ");
    scene.host.put("/answers", &accepted);
    beside_beta(&scene, true, SETUP).says("This part of setup is done");
    assert_eq!(scene.host.ran().len(), 3);
}

/// So it does if the second one is added to a machine that is set up.
#[test]
fn a_second_watched_marketplace_is_not_added_without_its_yes() {
    const ADD: &[&str] = &["add", "beta", "--answers", "/answers", "--yes"];
    let scene = Scene::new();
    scene.setup("keep", Exit::Ok);
    let beta = "format: 1\nmarketplaces:\n  beta:\n    listing: later\n";
    scene.host.put("/answers", beta);
    let before = scene.host.content();
    let refused = beside_beta(&scene, true, ADD);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("Risk two-watched");
    assert!(before == scene.host.content());
    let accepted = format!("{beta}accept_risks: [two-watched]\n");
    scene.host.put("/answers", &accepted);
    let added = beside_beta(&scene, true, ADD);
    assert_eq!(added.exit, Exit::Ok, "{}", added.text());
}

/// Two that do not ask are a risk of their own, and one installer runs at a time, Vast's first.
#[cfg(feature = "vast")]
#[test]
fn beside_vast_it_takes_one_more_yes_and_its_installer_waits() {
    use hostmux::engine::change::Keys;
    use hostmux::recipe::{Choice, TWO_WATCHED};

    let kit = Kit::of_this_build();
    let choices = |names: &[&str]| Choices {
        chosen: names
            .iter()
            .map(|name| ((*name).to_owned(), Choice::default()))
            .collect(),
        ..Choices::default()
    };
    let has_it = |names: &[&str]| {
        let choices = choices(names);
        let risks = kit.risks(&choices);
        risks.iter().any(|risk| risk.id == TWO_WATCHED)
    };
    assert!(has_it(&["clore", "vast"]) && !has_it(&["clore"]) && !has_it(&["vast"]));

    let installs = |host: &SimulatedHost| -> Vec<String> {
        let keys = Keys::new();
        let at = At {
            look: host,
            keys: &keys,
        };
        let part = kit.part(&choices(&["clore", "vast"]), at);
        let steps = part
            .into_iter()
            .flatten()
            .filter(|it| it.marketplace.is_some());
        steps.map(|it| it.id).collect()
    };
    let scene = without_clore();
    assert_eq!(installs(&scene.host), ["install-vast"]);
    scene.host.change(|content| {
        let path = "/var/lib/vastai_kaalia".to_owned();
        content.items.insert(path, directory());
        content
            .commands
            .extend(SimulatedHost::ready().content().commands);
    });
    // What Vast's installer left running stops the next one.
    assert_eq!(
        installs(&scene.host),
        ["vast-machine", "vast-self-test", "install-clore"]
    );
}
