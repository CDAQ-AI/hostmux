//! `hostmux upgrade`: every state that it can meet, and what is there after it.
//!
//! The page of the releases is a double, and so is the machine. The two hostmuxes are played by
//! one process: "the installed one" and "build two" differ in what the machine takes them for.
#![cfg(feature = "upgrade")]

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/upgrade_text.rs"]
mod upgrade_text;

#[path = "../tools/releasedouble/mod.rs"]
mod releasedouble;

use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use hostmux::clock::{Clock, ManualClock, Timestamp};
use hostmux::engine::host::{Act, Look, Reload};
use hostmux::engine::program::{BEFORE, NOTE, PROGRAM};
use hostmux::engine::record::FILE;
use hostmux::engine::simulated::{Content, Fault, Item, SimulatedHost};
use hostmux::recipe::Kit;
use hostmux::release::{LIST, Place, SIGNATURE, Version, program_name};
use hostmux::setup::Hosts;
use hostmux::setup::desk::{Action, Kind, Talk};
use hostmux::setup::person::Person;
use hostmux::{Exit, Session};
use releasedouble::{Answer, Keys, Page, list, release};
use support::{BOOK, FAULTS, Run, SETUP, Typist, UNINSTALL, hold, host, run, run_with_release};
use temp::TempDir;
use upgrade_text::{Coordinator, Half, Moment};

const UNIT: &str = "/etc/systemd/system/hostmux.service";
const NEW: &str = "build two";
const THIRD: &str = "build three";
/// What a release's program is made of here. Only its digest matters.
const BYTES: &[u8] = b"the program of a release";
const THIRD_BYTES: &[u8] = b"the program of the release after it";
const OLD_BYTES: &[u8] = b"the program of the release before it";
const UPGRADE: &[&str] = &["upgrade", "--yes"];
const DRY_RUN: &[&str] = &["upgrade", "--dry-run"];

fn version(text: &str) -> Version {
    Version::read(text).expect("a version")
}

/// A machine, the page, and the keys of a test.
struct World {
    host: SimulatedHost,
    page: Rc<Page>,
    keys: Rc<Keys>,
    /// The version that calls itself installed, and the one of the program that is run.
    is: (&'static str, &'static str),
    /// What the program was run with.
    ran: RefCell<Vec<Vec<String>>>,
    /// The build that the installed one is.
    old: String,
    crashing: Cell<Option<&'static str>>,
    /// What each process of the last run said and did.
    halves: RefCell<Vec<Half>>,
    _directory: Rc<TempDir>,
}

impl World {
    /// Version 1.0.0 is installed, and 1.1.0 is the newest release.
    fn new(host: SimulatedHost) -> Self {
        let directory = TempDir::new();
        let keys = Keys::within(directory.path());
        let page = Page::start();
        page.publish("1.2.0", release(&keys, "ours", "1.2.0", THIRD_BYTES));
        page.publish("1.0.0", release(&keys, "ours", "1.0.0", OLD_BYTES));
        page.publish("1.1.0", release(&keys, "ours", "1.1.0", BYTES));
        Self::with(host, (page.into(), keys.into(), directory.into()))
    }

    /// Another machine that is set up, with the same page.
    fn beside(&self) -> Self {
        let page = (
            self.page.clone(),
            self.keys.clone(),
            self._directory.clone(),
        );
        Self::with(host_set_up(), page)
    }

    fn with(
        host: SimulatedHost,
        (page, keys, directory): (Rc<Page>, Rc<Keys>, Rc<TempDir>),
    ) -> Self {
        let old = host.build_at(PROGRAM).expect("a hostmux is there");
        host.set_version(&old, "1.0.0");
        host.set_version(NEW, "1.1.0");
        host.set_version(THIRD, "1.2.0");
        Self {
            old,
            host,
            page,
            keys,
            is: ("1.0.0", "1.1.0"),
            ran: RefCell::default(),
            crashing: Cell::default(),
            halves: RefCell::default(),
            _directory: directory,
        }
    }

    /// The same with hostmux set up by the installed one, and with a renter.
    fn set_up() -> Self {
        Self::new(host_set_up())
    }

    fn kit(&self, version: &str) -> Kit {
        let mut kit = support::kit(false);
        kit.releases = Ok(Place {
            site: self.page.site.clone(),
            stores: vec![self.page.store.clone()],
            keys: self.keys.public("ours"),
            version: self::version(version),
        });
        kit
    }

    fn old_kit(&self) -> Kit {
        self.kit(self.is.0)
    }

    fn upgrade_as(&self, args: &[&str], person: impl Fn() -> Typist) -> Run {
        self.upgrade_by(&self.old_kit(), &self.kit(self.is.1), args, person)
    }

    /// Runs the installed hostmux, which runs the other one.
    fn upgrade_by(&self, old: &Kit, new: &Kit, args: &[&str], person: impl Fn() -> Typist) -> Run {
        let theirs = RefCell::new(None);
        self.halves.borrow_mut().clear();
        let began = self.begin();
        let first = RefCell::new(None);
        let release = |bytes: &[u8], args: &[String]| -> io::Result<Option<i32>> {
            self.ran.borrow_mut().push(args.to_vec());
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let (third, oldest) = (self.kit("1.2.0"), self.kit("1.0.0"));
            let (build, kit) = match bytes {
                BYTES => (NEW, new),
                THIRD_BYTES => (THIRD, &third),
                OLD_BYTES => (self.old.as_str(), &oldest),
                _ => panic!("only what was checked is run"),
            };
            let host = self.host.as_build(build);
            // The first half changes nothing any more once this one runs.
            first.replace(Some((self.moment(), self.host.calls().len())));
            let began = self.begin();
            let ran = support::run_as(&host, kit, &args, person(), true);
            self.end(began, &ran, None, true);
            let code = i32::from(ran.exit.code());
            theirs.replace(Some(ran));
            Ok((!self.host.has_ended()).then_some(code))
        };
        let clock = ManualClock::default();
        let installed = match self.host.build_at(PROGRAM) {
            Some(it) if [NEW, THIRD].contains(&it.as_str()) => self.host.as_build(&it),
            _ => self.host.clone(),
        };
        let mut run = run_with_release(&clock, &installed, old, args, person(), &release);
        self.end(began, &run, first.take(), false);
        if let Some(theirs) = theirs.into_inner() {
            run.out.push_str(&theirs.out);
            run.err.push_str(&theirs.err);
        }
        run
    }

    /// Runs one process alone.
    fn alone(&self, build: &str, kit: &Kit, args: &[&str]) -> Run {
        self.halves.borrow_mut().clear();
        let began = self.begin();
        let ran = run(&self.host.as_build(build), kit, args);
        self.end(began, &ran, None, args.contains(&"--take-over"));
        ran
    }

    fn begin(&self) -> (Moment, usize) {
        (self.moment(), self.host.calls().len())
    }

    /// Notes what a process did that began then. `until` is where another one went on.
    fn end(
        &self,
        (before, from): (Moment, usize),
        ran: &Run,
        until: Option<(Moment, usize)>,
        takes_over: bool,
    ) {
        let calls = self.host.calls();
        let has_handed_over = until.is_some();
        let (after, to) = until.unwrap_or_else(|| (self.moment(), calls.len()));
        let is_whole = !self.host.has_ended();
        let half = Half {
            text: ran.text(),
            before,
            after,
            calls: calls[from..to].to_vec(),
            // What the other one makes of it is its own.
            exit: (is_whole && !has_handed_over).then_some(ran.exit),
            has_fault: self.host.is_disturbed(),
            crashing: self.crashing.get().map(|it| self.name(it).to_owned()),
            takes_over,
        };
        if is_whole {
            self.halves.borrow_mut().push(half);
        }
    }

    /// What a build calls itself.
    fn name(&self, build: &str) -> &'static str {
        match build {
            NEW => "1.1.0",
            THIRD => "1.2.0",
            _ => "1.0.0",
        }
    }

    fn moment(&self) -> Moment {
        let content = self.host.content();
        let service = content.services.get("hostmux").copied().unwrap_or_default();
        let coordinator = match self.host.build_in_use() {
            _ if !service.is_active => Coordinator::Stopped,
            _ if self.host.is_crashing() => Coordinator::Crashes,
            build => Coordinator::Runs(self.name(&build.unwrap_or_default()).to_owned()),
        };
        let program = |path: &str| self.host.build_at(path);
        Moment {
            version: self.name(&program(PROGRAM).unwrap_or_default()).to_owned(),
            kept: program(BEFORE).map(|it| self.name(&it).to_owned()),
            coordinator,
            content,
        }
    }

    /// Every sentence of the last run is one that is known, and is true.
    #[track_caller]
    fn says_what_is_so(&self, when: &str) {
        for half in self.halves.borrow().iter() {
            if let Err(why) = upgrade_text::is_true(half) {
                let (before, after) = (&half.before, &half.after);
                panic!(
                    "{why}\n{when}\ncalls: {:?}\nbefore: {} kept {:?} {:?}\nafter: {} kept {:?} {:?}",
                    half.calls,
                    before.version,
                    before.kept,
                    before.coordinator,
                    after.version,
                    after.kept,
                    after.coordinator,
                );
            }
        }
    }

    /// And so is what `status` and `repair` say of an upgrade that was not ended.
    #[track_caller]
    fn status_says_what_is_so(&self, when: &str) {
        let build = self.installed();
        for args in [&["status"][..], &["repair", "--dry-run"]] {
            self.host.restart();
            self.alone(&build, &self.kit(self.version()), args);
            for half in self.halves.borrow().iter() {
                if let Err(why) = upgrade_text::is_true_of_a_stopped_one(half) {
                    panic!("{args:?}: {why}\n{when}");
                }
            }
        }
    }

    fn upgrade(&self, args: &[&str]) -> Run {
        self.upgrade_as(args, Typist::default)
    }

    /// Runs whichever hostmux is installed, as the host would.
    fn again(&self) -> Run {
        self.again_with(UPGRADE)
    }

    fn again_with(&self, args: &[&str]) -> Run {
        let installed = self.kit(self.version());
        self.upgrade_by(&installed, &self.kit(self.is.1), args, Typist::default)
    }

    /// Runs what `install.sh` or the first half would run, without a page.
    fn take_over(&self, build: &str) -> Run {
        let kit = self.kit(self.name(build));
        let from = self.version();
        let mut args = vec!["upgrade", "--take-over", from];
        if self.name(build) == "1.0.0" {
            args.push("--exactly");
        }
        args.extend(["--yes", "--answers", "/answers"]);
        self.alone(build, &kit, &args)
    }

    /// `upgrade` where no release can be fetched.
    fn go_on(&self) -> Run {
        let mut kit = self.kit(self.version());
        let place = kit.releases.as_mut().expect("a place");
        place.site = "http://127.0.0.1:1/nobody".to_owned();
        self.alone(&self.installed(), &kit, UPGRADE)
    }

    /// What the installed one calls itself.
    fn version(&self) -> &'static str {
        match self.installed().as_str() {
            NEW => self.is.1,
            THIRD => "1.2.0",
            _ => self.is.0,
        }
    }

    fn status(&self) -> Run {
        let installed = self.host.as_build(&self.installed());
        run(&installed, &self.kit(self.version()), &["status"])
    }

    /// Ends the upgrade at a call whose name begins so, as a loss of power would.
    fn cut_at(&self, call: &str) {
        let probe = self.beside();
        probe.host.set_crashing_build(self.crashing.get());
        probe.upgrade(UPGRADE);
        let calls = probe.host.calls();
        let at = calls.iter().position(|it| it.starts_with(call));
        self.host.set_fault(
            at.unwrap_or_else(|| panic!("{call}: {calls:?}")),
            Fault::EndsAfter,
        );
        self.upgrade(UPGRADE);
        assert!(self.host.has_ended());
        self.host.restart();
    }

    /// The new one was seen to be down, and came up after all when the old one was in place again.
    fn cut_on_the_way_back(&self) {
        self.crash(Some(NEW));
        self.cut_at(&format!("copy {BEFORE}"));
        self.crash(None);
        assert_eq!(self.version(), "1.0.0");
        self.host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("a service");
            service.is_active = true;
        });
        self.host.settle();
        assert_eq!(self.in_use(), Some("1.1.0"));
    }

    /// Has the coordinator end at once with this build.
    fn crash(&self, build: Option<&'static str>) {
        self.crashing.set(build);
        self.host.set_crashing_build(build);
    }

    /// The same with the build that is the oldest.
    fn crash_old(&self) {
        self.crash(Some(self.oldest()));
    }

    /// The build that the installed one is. Every machine is made with the same one.
    fn oldest(&self) -> &'static str {
        static OLD: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let old = OLD.get_or_init(|| self.old.clone());
        assert_eq!(*old, self.old);
        old
    }

    /// The version that answers for the coordinator.
    fn in_use(&self) -> Option<&'static str> {
        let build = self.host.build_in_use();
        let is_up = |it: &String| self.is_active() && self.crashing.get() != Some(it.as_str());
        build.filter(is_up).map(|it| match it {
            it if it == NEW => "1.1.0",
            it if it == THIRD => "1.2.0",
            _ => "1.0.0",
        })
    }

    fn installed(&self) -> String {
        self.host.build_at(PROGRAM).expect("a whole hostmux")
    }

    fn is_active(&self) -> bool {
        self.host.content().services["hostmux"].is_active
    }

    /// Nothing of an upgrade is left.
    #[track_caller]
    fn is_clean(&self, when: &str) {
        let items = self.host.content().items;
        let mut left = items.keys().filter(|path| {
            [BEFORE, NOTE].contains(&path.as_str())
                || (path.starts_with(PROGRAM) && *path != PROGRAM)
        });
        assert_eq!(left.next(), None, "{when}");
    }
}

/// A machine that an older hostmux set up, which had another unit file, with a renter.
fn host_set_up() -> SimulatedHost {
    let host = host();
    let made = run(&host, &support::kit(false), SETUP);
    assert_eq!(made.exit, Exit::Ok, "{}", made.text());
    hold(&host);
    let unit = host.text(UNIT).expect("the unit");
    let older = unit.replacen("[Unit]", "[Unit]\n# An older hostmux wrote this.", 1);
    assert_ne!(unit, older);
    let as_json = |text: &str| serde_json::to_string(text).expect("text");
    let record = host.text(FILE).expect("a record");
    let changed = record.replace(&as_json(&unit), &as_json(&older));
    assert_ne!(record, changed);
    host.put(FILE, &changed);
    host.put(UNIT, &older);
    host.change(|content| {
        for path in [FILE, UNIT] {
            if let Some(Item::File(file)) = content.items.get_mut(path) {
                file.mode = if path == FILE { 0o600 } else { 0o644 };
            }
        }
    });
    host.run("hostmux", false).expect("it stops");
    host.run("hostmux", true).expect("it starts");
    host.restart();
    host
}

/// The machine, but for what a reading process may touch.
fn everything(host: &SimulatedHost) -> Content {
    host.content()
}

#[test]
fn an_upgrade_replaces_the_program_and_keeps_every_hold() {
    let world = World::set_up();
    let (book, before) = (world.host.text(BOOK), everything(&world.host));

    let dry = world.upgrade(DRY_RUN);
    assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
    for what in [
        "puts hostmux 1.1.0 in the place of hostmux 1.0.0",
        "It keeps every hold",
        "replaces /etc/systemd/system/hostmux.service, which setup wrote before",
        "This was a dry run. Nothing was changed.",
    ] {
        dry.says(what);
    }
    support::assert_same(&everything(&world.host), &before, "a dry run");
    assert_eq!(world.host.calls(), [""; 0]);

    let done = world.upgrade(UPGRADE);
    assert_eq!(done.exit, Exit::Ok, "{}", done.text());
    done.says("hostmux 1.1.0 is installed.");
    assert_eq!(world.installed(), NEW);
    assert_eq!(world.host.build_in_use().as_deref(), Some(NEW));
    assert!(world.is_active());
    assert_eq!(world.host.text(BOOK), book);
    assert!(!world.host.text(UNIT).expect("a unit").contains("An older"));
    world.is_clean("after an upgrade");

    let status = run(&world.host.as_build(NEW), &world.kit("1.1.0"), &["status"]);
    assert!(!status.text().contains("on its way"), "{}", status.text());
    let again = world.again();
    assert_eq!(again.exit, Exit::Ok, "{}", again.text());
    again.says("It is the newest release.");
}

/// What the page answers, what is asked for, and what is said. Nothing is run or changed.
#[test]
fn nothing_that_is_not_the_signed_release_is_ever_run() {
    type Change = fn(&World);
    let to: &[&str] = &["upgrade", "--yes", "--to", "1.1.0"];
    let list_at = "/1.1.0/SHA256SUMS";
    assert_eq!((LIST, SIGNATURE), ("SHA256SUMS", "SHA256SUMS.sig"));
    let cases: &[(&str, &[&str], Change, &str)] = &[
        (
            "a list that was changed after it was signed",
            UPGRADE,
            |world| {
                let text = list("1.1.0", b"another program");
                world
                    .page
                    .answer("/1.1.0/SHA256SUMS", Answer::File(text.into()));
            },
            "is not signed with a key that this build knows",
        ),
        (
            "a list that somebody else signed",
            UPGRADE,
            |world| {
                let files = release(&world.keys, "theirs", "1.1.0", BYTES);
                world.page.publish("1.1.0", files);
            },
            "is not signed with a key that this build knows",
        ),
        (
            "no signature",
            UPGRADE,
            |world| {
                world
                    .page
                    .answer("/1.1.0/SHA256SUMS.sig", Answer::File(Vec::new()))
            },
            "is not signed with a key that this build knows",
        ),
        (
            "another program than the one that was signed",
            UPGRADE,
            |world| {
                let at = format!("/1.1.0/{}", program_name(version("1.1.0")));
                world
                    .page
                    .answer(&at, Answer::File(b"a changed program".to_vec()));
            },
            "is not the file that was signed, so it was not run",
        ),
        (
            "a signed file for another purpose",
            UPGRADE,
            |world| {
                let text = b"I owe you a beer.\n".to_vec();
                let signature = world.keys.sign("ours", &text);
                world.page.answer("/1.1.0/SHA256SUMS", Answer::File(text));
                world
                    .page
                    .answer("/1.1.0/SHA256SUMS.sig", Answer::File(signature));
            },
            "is no list of a release",
        ),
        (
            "an older signed release in the place of the one that was asked for",
            to,
            |world| {
                for (name, bytes) in release(&world.keys, "ours", "0.9.0", BYTES) {
                    world
                        .page
                        .answer(&format!("/1.1.0/{name}"), Answer::File(bytes));
                }
            },
            "what was fetched as 1.1.0 is signed as 0.9.0",
        ),
        (
            "an older signed release as the newest",
            UPGRADE,
            |world| {
                let files = release(&world.keys, "ours", "0.9.0", BYTES);
                world.page.publish("0.9.0", files);
            },
            "is 0.9.0, which is older than this one",
        ),
        (
            "a login page",
            UPGRADE,
            |world| {
                world
                    .page
                    .answer_all(&Answer::File(b"<html>Log in</html>".to_vec()))
            },
            "A login page of this network or a proxy can be why",
        ),
        (
            "a login page somewhere else",
            UPGRADE,
            |world| {
                let elsewhere = Answer::To("http://login.example/".to_owned());
                world.page.answer_all(&elsewhere);
            },
            "sent hostmux on to a place that is none of GitHub's",
        ),
        (
            "a name before an at sign that looks like the page",
            UPGRADE,
            |world| {
                let host = world.page.store.clone();
                let elsewhere = Answer::To(format!("http://{host}@login.example/"));
                world.page.answer_all(&elsewhere);
            },
            "sent hostmux on to a place that is none of GitHub's",
        ),
        (
            "a circle",
            UPGRADE,
            |world| {
                let circle = "/hostmux/releases/latest/download/SHA256SUMS";
                world.page.answer(circle, Answer::To(circle.to_owned()));
            },
            "was sent on too often",
        ),
        (
            "a proxy's error",
            UPGRADE,
            |world| world.page.answer_all(&Answer::Status(503)),
            "answered with status 503",
        ),
        (
            "a release that is not there",
            &["upgrade", "--yes", "--to", "1.3.0"],
            |_| {},
            "There is no such release, or it is not whole",
        ),
        (
            "no answer to the first question",
            UPGRADE,
            |world| world.page.answer_all(&Answer::Nothing),
            "SHA256SUMS cannot be fetched from",
        ),
        (
            "no answer to the second one",
            UPGRADE,
            |world| world.page.answer("/1.1.0/SHA256SUMS.sig", Answer::Nothing),
            "SHA256SUMS.sig cannot be fetched from",
        ),
        (
            "half of the program",
            UPGRADE,
            |world| {
                let at = format!("/1.1.0/{}", program_name(version("1.1.0")));
                world.page.answer(&at, Answer::CutOff(BYTES[..9].to_vec()));
            },
            "cannot be fetched from",
        ),
        (
            "a list without an end",
            UPGRADE,
            |world| {
                let long = vec![b'#'; 70 * 1024];
                world.page.answer("/1.1.0/SHA256SUMS", Answer::File(long));
            },
            "SHA256SUMS cannot be fetched from",
        ),
        (
            "a program without an end",
            UPGRADE,
            |world| {
                let at = format!("/1.1.0/{}", program_name(version("1.1.0")));
                world.page.answer(&at, Answer::Claims(65 * 1024 * 1024));
            },
            "cannot be fetched from",
        ),
    ];
    let world = World::set_up();
    let before = everything(&world.host);
    for (what, args, change, says) in cases {
        let world = World::new(world.host.clone());
        change(&world);
        let ran = world.upgrade(args);
        assert_eq!(ran.exit, Exit::Failed, "{what}: {}", ran.text());
        ran.says(says);
        assert!(world.ran.borrow().is_empty(), "{what}: it was run");
        support::assert_same(&everything(&world.host), &before, what);
        assert_eq!(world.host.calls(), [""; 0], "{what}");
    }
    // The control: with nothing wrong it is fetched, by its version once that is known.
    assert_eq!(world.upgrade(DRY_RUN).exit, Exit::Ok);
    assert_eq!(world.ran.borrow().len(), 1);
    let asked = world.page.asked();
    assert!(asked.contains(&list_at.to_owned()), "{asked:?}");
}

#[test]
fn a_key_is_changed_by_a_release_that_has_both() {
    let world = World::set_up();
    let mut kit = world.old_kit();
    let place = kit.releases.as_mut().expect("a place");
    place.keys = format!(
        "The next one\n{}and the old one\n{}",
        world.keys.public("next"),
        world.keys.public("ours")
    );
    for key in ["ours", "next"] {
        let files = release(&world.keys, key, "1.1.0", BYTES);
        world.page.publish("1.1.0", files);
        let new = world.kit("1.1.0");
        let ran = world.upgrade_by(&kit, &new, DRY_RUN, Typist::default);
        assert_eq!(ran.exit, Exit::Ok, "{key}: {}", ran.text());
    }
    // What is no key of the kind that is used is not passed over.
    kit.releases.as_mut().expect("a place").keys =
        "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n".to_owned();
    let new = world.kit("1.1.0");
    let ran = world.upgrade_by(&kit, &new, DRY_RUN, Typist::default);
    assert_eq!(ran.exit, Exit::Failed);
    ran.says("a key that this build checks releases with cannot be used");
}

/// Whether or not the project has a key by now.
#[test]
fn a_build_without_a_key_says_so_and_asks_nobody() {
    let has_key = include_str!("../packaging/release-keys.pem").contains("-----BEGIN");
    let is_kind = cfg!(all(target_os = "linux", target_arch = "x86_64"));
    let place = Place::of_this_build();
    assert_eq!(place.is_ok(), has_key && is_kind);
    assert_eq!(Kit::of_this_build().releases.is_ok(), place.is_ok());
    // No test asks the real page, or is asked about it.
    assert!(support::kit(false).releases.is_err());

    let world = World::set_up();
    let mut kit = support::kit(false);
    kit.releases = Err("this build has no key to check a release with".to_owned());
    for args in [UPGRADE, DRY_RUN, &["upgrade", "--yes", "--to", "1.1.0"]] {
        let ran = run(&world.host, &kit, args);
        assert_eq!(ran.exit, Exit::NotBuilt, "{}", ran.text());
        ran.says("this build has no key to check a release with");
        ran.says("docs/upgrade.md#by-hand says how another one is put in its place");
    }
    assert!(world.page.asked().is_empty());
    assert_eq!(world.host.calls(), [""; 0]);
}

/// The machine before, the arguments, the exit status, what is said, and whether the new one is
/// there then.
#[test]
fn what_is_on_the_machine_decides_whether_it_may_be_replaced() {
    type Change = fn(&World);
    let cases: &[(&str, Change, Exit, &str, bool)] = &[
        (
            "the coordinator was stopped by the host",
            |world| world.host.run("hostmux", false).expect("it stops"),
            Exit::Attention,
            "It does not run, and this does not start it",
            true,
        ),
        (
            "the coordinator ends soon after each start, with the old one",
            |world| {
                world.host.set_crashing_build(Some(&world.old));
                world.host.run("hostmux", true).expect("it is started");
            },
            Exit::Ok,
            "hostmux 1.1.0 is installed",
            true,
        ),
        (
            "holds.json is gone, and the coordinator does not run",
            |world| {
                world.host.run("hostmux", false).expect("it stops");
                world
                    .host
                    .change(|content| drop(content.items.remove(BOOK)));
            },
            Exit::Attention,
            "hostmux 1.1.0 would not come up on this machine, so 1.0.0 stays in place",
            false,
        ),
        (
            "holds.json is gone, and the coordinator has the holds in memory",
            |world| {
                world
                    .host
                    .change(|content| drop(content.items.remove(BOOK)));
            },
            Exit::Attention,
            "would not come up on this machine",
            false,
        ),
        (
            "the holds are a newer hostmux's",
            |world| world.host.put(BOOK, r#"{"format":2}"#),
            Exit::Attention,
            "is a newer hostmux's",
            false,
        ),
        (
            "the record is a newer hostmux's",
            |world| {
                let record = world.host.text(FILE).expect("a record");
                let from = record.find("\"format\":").expect("a form") + 9;
                let to = from + record[from..].find(',').expect("an end");
                let newer = format!("{}99{}", &record[..from], &record[to..]);
                world.host.put(FILE, &newer);
            },
            Exit::Attention,
            "The hostmux that wrote it can use it",
            false,
        ),
        (
            "the settings are gone",
            |world| {
                let at = "/etc/hostmux/coordinator.json";
                world.host.change(|content| drop(content.items.remove(at)));
            },
            Exit::Attention,
            "or its settings are gone. `hostmux setup` writes them",
            false,
        ),
        (
            "systemd does not answer",
            |world| world.host.break_down("systemctl"),
            Exit::Failed,
            "whether the coordinator runs cannot be told",
            false,
        ),
        (
            "another setup runs",
            |world| world.host.set_locked(true),
            Exit::Attention,
            "is running",
            false,
        ),
        (
            "the program that is run is not the installed one",
            |world| {
                let other = Item::Program {
                    build: "some other".to_owned(),
                    mode: 0o755,
                    uid: 0,
                };
                let put = |content: &mut Content| content.items.insert(PROGRAM.to_owned(), other);
                world.host.change(|content| drop(put(content)));
            },
            Exit::Attention,
            "this is not the hostmux that is installed",
            false,
        ),
        (
            "there is no installed one",
            |world| {
                world
                    .host
                    .change(|content| drop(content.items.remove(PROGRAM)))
            },
            Exit::Attention,
            "there is none to replace",
            false,
        ),
        (
            "anybody can change the program",
            |world| {
                world.host.change(|content| {
                    if let Some(Item::Program { mode, .. }) = content.items.get_mut(PROGRAM) {
                        *mode = 0o777;
                    }
                });
            },
            Exit::Attention,
            PROGRAM,
            false,
        ),
        (
            "nobody is root",
            |world| world.host.become_user(),
            Exit::Attention,
            "needs root",
            false,
        ),
    ];
    for (what, change, exit, says, is_new) in cases {
        let world = World::set_up();
        change(&world);
        world.host.restart();
        let before = everything(&world.host);
        let ran = world.upgrade(UPGRADE);
        assert_eq!(ran.exit, *exit, "{what}: {}", ran.text());
        ran.says(says);
        match is_new {
            true => {
                assert_eq!(world.installed(), NEW, "{what}");
                assert_eq!(world.is_active(), *exit == Exit::Ok, "{what}");
                world.is_clean(what);
            }
            false => {
                let calls = world.host.calls();
                assert_eq!(calls, [""; 0], "{what}");
                support::assert_same(&everything(&world.host), &before, what);
            }
        }
    }
}

/// The program can run through a link, and `upgrade` and `install.sh`, whose arguments these are,
/// replace only a file. Both say so, with the command that puts it there.
#[test]
fn a_link_in_the_programs_place_is_named_with_the_way_on() {
    let world = World::set_up();
    world.host.change(|content| {
        content.items.insert(PROGRAM.to_owned(), Item::Link);
    });
    world.host.restart();
    let before = everything(&world.host);
    let over = hostmux::digest::sha256(OLD_BYTES);
    let installed = world.host.as_build(&world.old);
    let new = world.host.as_build(NEW);
    for (host, version, args) in [
        (&installed, "1.0.0", UPGRADE),
        (&installed, "1.0.0", DRY_RUN),
        (
            &new,
            "1.1.0",
            &["upgrade", "--take-over", "1.0.0", "--over", &over][..],
        ),
    ] {
        let ran = run(host, &world.kit(version), args);
        assert_eq!(ran.exit, Exit::Attention, "{args:?}: {}", ran.text());
        ran.says("/usr/local/bin/hostmux is a link");
        ran.says(
            "`install -o root -g root -m 755 \"$(readlink -f /usr/local/bin/hostmux)\" \
             /usr/local/bin/hostmux`",
        );
        ran.says("Nothing was changed");
        support::assert_same(&everything(&world.host), &before, "a link");
    }
}

/// Without a setup it is the program alone, and nothing of setup's is made.
#[test]
fn a_machine_that_is_not_set_up_gets_the_program_alone() {
    let world = World::new(host());
    let before = everything(&world.host);
    let ran = world.upgrade(UPGRADE);
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    ran.says("hostmux is not set up on this machine");
    let mut after = everything(&world.host);
    let there = after
        .items
        .insert(PROGRAM.to_owned(), before.items[PROGRAM].clone());
    assert!(matches!(there, Some(Item::Program { build, .. }) if build == NEW));
    support::assert_same(&after, &before, "only the program is another");
}

/// A renter, the holds and the old program: all as they were.
#[test]
fn a_new_one_that_does_not_stay_up_gives_the_place_back() {
    let world = World::set_up();
    world.host.set_crashing_build(Some(NEW));
    let before = everything(&world.host);
    let ran = world.upgrade(UPGRADE);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("the coordinator does not stay up with hostmux 1.1.0");
    ran.says("hostmux 1.0.0 is back in place. The coordinator runs with it, and has every hold");
    assert_eq!(world.installed(), world.old);
    assert!(world.is_active());
    assert_eq!(world.host.build_in_use().as_ref(), Some(&world.old));
    support::assert_same(&everything(&world.host), &before, "it is given back");

    // Neither of the two: it is said, and the old one is there.
    let world = World::set_up();
    world.host.set_crashes(true);
    let ran = world.upgrade(UPGRADE);
    assert_eq!(ran.exit, Exit::Failed);
    ran.says("does not stay up with it either");
    assert_eq!(world.installed(), world.old);

    // The new one has changed the form of the holds. The old one must not meet them.
    let world = World::set_up();
    world.host.set_crashing_build(Some(NEW));
    let calls = |world: &World| world.host.calls().len();
    let (when, _) = {
        let probe = World::set_up();
        probe.host.set_crashing_build(Some(NEW));
        probe.upgrade(UPGRADE);
        let calls = probe.host.calls();
        let at = calls
            .iter()
            .position(|it| it.starts_with("reload"))
            .expect("a restart");
        (at, calls)
    };
    world.host.before_call(when, |content| {
        if let Some(Item::File(file)) = content.items.get_mut(BOOK) {
            file.bytes = br#"{"format":2}"#.to_vec();
        }
    });
    let ran = world.upgrade(UPGRADE);
    assert_eq!(ran.exit, Exit::Failed);
    ran.says("hostmux 1.0.0 was not put back: the holds are not in the form any more");
    assert_eq!(world.installed(), NEW);
    assert!(calls(&world) > when);
}

/// Whatever becomes of any call: one whole hostmux is there, the holds are as they were, it is
/// said if something is left, and what `status` names brings the upgrade to its end.
#[test]
fn an_upgrade_that_is_cut_anywhere_can_be_gone_on_with() {
    for crashes in [false, true] {
        let start = || {
            let world = World::set_up();
            if crashes {
                world.host.set_crashing_build(Some(NEW));
            }
            world
        };
        let clean = start();
        let book = clean.host.text(BOOK);
        clean.upgrade(UPGRADE);
        let calls = clean.host.calls();
        assert!(calls.len() >= 7, "{calls:?}");
        for (call, name) in calls.iter().enumerate() {
            for fault in FAULTS {
                let when = format!("{fault:?} at {call}, {name}, crashes: {crashes}");
                let world = start();
                world.host.set_fault(call, fault);
                let ran = world.upgrade(UPGRADE);
                let has_ended = world.host.has_ended();
                if has_ended {
                    assert_eq!(ran.exit, Exit::Failed, "{when}: {}", ran.text());
                    ran.says("what it did cannot be told");
                }
                if ran.exit != Exit::Ok {
                    ran.says("hostmux:");
                }
                world.host.restart();
                let there = world.installed();
                assert!(there == NEW || there == world.old, "{when}: {there}");
                assert_eq!(world.host.text(BOOK), book, "{when}");
                if !crashes {
                    assert!(world.is_active(), "{when}");
                }
                // A coordinator that still runs the other one is always named.
                let version = if there == NEW { "1.1.0" } else { "1.0.0" };
                let now = world.host.as_build(&there);
                let status = run(&now, &world.kit(version), &["status"]);
                let is_other = world.host.build_in_use() != Some(there.clone());
                let has_note = world.host.text(NOTE).is_some();
                assert_eq!(
                    status.text().contains("was stopped on its way"),
                    has_note,
                    "{when}: {}",
                    status.text()
                );
                assert!(!is_other || has_note, "{when}");
                if !has_note {
                    let left = world.host.content().items.contains_key(BEFORE);
                    assert!(!left || fault != Fault::FailsBefore, "{when}");
                }

                // The way on, with whichever is there.
                world.host.set_crashing_build(None);
                let again = world.again();
                assert_eq!(again.exit, Exit::Ok, "{when}: {}", again.text());
                if world.installed() != NEW {
                    panic!("{when}: {}", again.text());
                }
                let last = run(
                    &world.host.as_build(NEW),
                    &world.kit("1.1.0"),
                    &["repair", "--yes"],
                );
                assert!(last.exit != Exit::Failed, "{when}: {}", last.text());
                assert!(world.is_active(), "{when}");
                assert_eq!(world.host.build_in_use().as_deref(), Some(NEW), "{when}");
                assert_eq!(world.host.text(BOOK), book, "{when}");
                assert!(
                    !world.host.text(UNIT).expect("a unit").contains("An older"),
                    "{when}"
                );
                world.is_clean(&when);
            }
        }
    }
}

/// Every read that gives no answer: nothing is called good, and the machine is left with one
/// whole hostmux.
#[test]
fn an_answer_that_does_not_come_is_never_taken_for_a_good_one() {
    let clean = World::set_up();
    assert_eq!(clean.upgrade(UPGRADE).exit, Exit::Ok);
    let reads = clean.host.reads();
    assert!(reads > 30, "{reads}");
    let mut refused = 0;
    for read in 0..reads {
        let world = World::set_up();
        let book = world.host.text(BOOK);
        world.host.set_silent_read(read);
        let ran = world.upgrade(UPGRADE);
        let there = world.installed();
        refused += usize::from(ran.exit != Exit::Ok);
        if ran.exit == Exit::Ok {
            assert_eq!(there, NEW, "{read}: {}", ran.text());
        }
        world.host.restart();
        assert!(world.is_active(), "{read}");
        assert_eq!(world.host.text(BOOK), book, "{read}");
        let again = world.again();
        assert_eq!(again.exit, Exit::Ok, "{read}: {}", again.text());
        assert_eq!(world.installed(), NEW, "{read}");
        world.is_clean(&format!("{read}"));
    }
    assert!(refused > reads / 2, "{refused} of {reads}");
}

#[test]
fn an_older_one_comes_only_if_it_is_asked_for_by_its_version() {
    let mut world = World::set_up();
    world.is = ("1.2.0", "1.1.0");
    let refused = world.upgrade(UPGRADE);
    assert_eq!(refused.exit, Exit::Failed, "{}", refused.text());
    refused.says("`hostmux upgrade --to 1.1.0`");
    let ran = world.upgrade(&["upgrade", "--yes", "--to", "1.1.0"]);
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    ran.says("which is an older version than the one that is there");
    assert_eq!(world.installed(), NEW);

    // An installer of an older release does not ask for it by itself.
    let args = ["upgrade", "--take-over", "1.2.0", "--yes"];
    let world = World::set_up();
    let ran = run(&world.host.as_build(NEW), &world.kit("1.1.0"), &args);
    assert_eq!(ran.exit, Exit::Attention);
    ran.says("only if it is asked for by its version");
    assert_eq!(world.installed(), world.old);
}

fn typing(lines: &[&str]) -> impl Fn() -> Typist {
    let lines: Vec<String> = lines.iter().map(|it| (*it).to_owned()).collect();
    move || Typist {
        is_there: true,
        lines: lines.clone().into(),
        ..Typist::default()
    }
}

/// The installer does not know which risks the installed one names. So each is asked for, and
/// nobody is told that it is a new one.
#[test]
fn risks_that_the_installer_cannot_tell_are_not_called_new() {
    let world = World::set_up();
    let new = world.host.as_build(NEW);
    let args = ["upgrade", "--take-over", "1.0.0", "--yes"];
    let ran = run(&new, &world.kit("1.1.0"), &args);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    ran.says("was not told which risks the installed one names");
    assert!(!ran.text().contains("did not. Each"), "{}", ran.text());
    assert_eq!(world.installed(), world.old);
}

/// `install.sh` takes no yes and no answers file. So without a terminal it is told what does, and
/// that works as it is named.
#[test]
fn without_a_terminal_the_installer_names_a_way_that_works() {
    for is_set_up in [true, false] {
        let world = World::set_up();
        if !is_set_up {
            support_empty_book(&world.host);
            let undone = world.again_with(&["uninstall", "--yes"]);
            assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
            world.host.restart();
        }
        let over = world.host.digest(PROGRAM).expect("it is there");
        let over = over.expect("it is there");
        let args = ["upgrade", "--take-over", "1.0.0", "--over", &over];
        let new = world.host.as_build(NEW);
        let ran = run(&new, &world.kit("1.1.0"), &args);
        assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
        assert_eq!(world.installed(), world.old);
        let mut way = vec!["upgrade", "--to", "1.1.0", "--yes"];
        match is_set_up {
            true => {
                ran.says("name each in `accept_risks`");
                ran.says("`sudo hostmux upgrade --to 1.1.0 --yes --answers <file>`");
                way.extend(["--answers", "/answers"]);
            }
            false => ran.says("or run `sudo hostmux upgrade --to 1.1.0 --yes`"),
        }
        let done = world.again_with(&way);
        assert_eq!(done.exit, Exit::Ok, "{}", done.text());
        assert_eq!(world.installed(), NEW);
    }
}

/// The new hostmux names a risk that the old one did not.
#[test]
fn a_new_risk_is_not_accepted_by_a_yes_to_the_plan() {
    let world = World::set_up();
    let mut old = world.old_kit();
    for marketplace in &mut old.marketplaces {
        marketplace.risks.clear();
    }
    let new = world.kit("1.1.0");
    let upgrade = |args: &[&str], person: &dyn Fn() -> Typist| {
        world.host.restart();
        world.upgrade_by(&old, &new, args, person)
    };
    let before = everything(&world.host);
    let refused = upgrade(UPGRADE, &Typist::default);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("names risks that the installed one did not");
    let refused = upgrade(&["upgrade"], &typing(&["no"]));
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    support::assert_same(&everything(&world.host), &before, "it was not accepted");

    // By the answers file, or by a yes for it and one for the plan.
    let dry = upgrade(
        &["upgrade", "--dry-run", "--answers", "/answers"],
        &Typist::default,
    );
    assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
    let done = upgrade(&["upgrade"], &typing(&["yes", "yes"]));
    assert_eq!(done.exit, Exit::Ok, "{}", done.text());
    assert_eq!(world.installed(), NEW);

    // The control: the risks that both name are not asked for again.
    let world = World::set_up();
    let done = world.upgrade_as(&["upgrade"], typing(&["yes"]));
    assert_eq!(done.exit, Exit::Ok, "{}", done.text());
    assert!(!done.text().contains("names risks"), "{}", done.text());
}

#[test]
fn without_a_yes_nothing_happens() {
    let world = World::set_up();
    let before = everything(&world.host);
    for (person, args) in [
        (typing(&["no"]), &["upgrade"][..]),
        (typing(&[]), &["upgrade"]),
    ] {
        let ran = world.upgrade_as(args, person);
        assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    }
    let ran = world.upgrade(&["upgrade"]);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    support::assert_same(&everything(&world.host), &before, "there was no yes");
    for args in [
        &["upgrade", "--to"][..],
        &["upgrade", "--to", "latest"],
        &["upgrade", "--take-over"],
        &["upgrade", "--knows", "x"],
        &["upgrade", "1.1.0"],
        &["upgrade", "--take-over", "1.0.0", "--to", "1.1.0"],
    ] {
        assert_eq!(world.upgrade(args).exit, Exit::Usage, "{args:?}");
    }
    assert!(!Typist::default().is_there());
}

/// An upgrade was cut once its program was in place, and a third one takes over from it. The one
/// to go back to is still the first, which was seen to run.
#[test]
fn the_way_back_is_to_the_program_that_was_seen_to_run() {
    let world = World::set_up();
    let calls = {
        let probe = World::set_up();
        probe.upgrade(UPGRADE);
        probe.host.calls()
    };
    let at = calls.iter().position(|it| it.starts_with("install "));
    world
        .host
        .set_fault(at.expect("it is put there"), Fault::EndsAfter);
    world.upgrade(UPGRADE);
    world.host.restart();
    assert_eq!(world.installed(), NEW);
    world.host.set_crashing_build(Some("build three"));
    let args = [
        "upgrade",
        "--take-over",
        "1.1.0",
        "--yes",
        "--answers",
        "/answers",
    ];
    let third = world.host.as_build("build three");
    let ran = run(&third, &world.kit("1.2.0"), &args);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("does not stay up with hostmux 1.2.0");
    ran.says("hostmux 1.0.0 is back in place. The coordinator runs with it");
    assert_eq!(world.installed(), world.old);
    world.is_clean("it was given back");
}

/// A coordinator that ran when the upgrade began, and ended while it was cut, is started again by
/// the run that goes on. One that did not run then stays stopped.
#[test]
fn what_goes_on_starts_a_coordinator_that_ran_before() {
    for ran in [true, false] {
        let world = World::set_up();
        if !ran {
            world.host.run("hostmux", false).expect("it stops");
            world.host.restart();
        }
        let calls = {
            let probe = World::set_up();
            probe.upgrade(UPGRADE);
            probe.host.calls()
        };
        let at = calls.iter().position(|it| it.starts_with("install "));
        world
            .host
            .set_fault(at.expect("it is put there"), Fault::EndsAfter);
        world.upgrade(UPGRADE);
        world.host.restart();
        world.host.run("hostmux", false).expect("it ends");
        world.host.restart();
        let again = world.again();
        again.says("was stopped on its way");
        assert_eq!(world.is_active(), ran, "{}", again.text());
        let exit = if ran { Exit::Ok } else { Exit::Attention };
        assert_eq!(again.exit, exit, "{}", again.text());
        world.is_clean("it went on");
    }
}

/// systemd stops answering once the coordinator was started again.
struct Deafened<'a>(ManualClock, &'a SimulatedHost);

impl Clock for Deafened<'_> {
    fn now(&self) -> Timestamp {
        self.0.now()
    }

    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, time: Duration) {
        self.1.break_down("systemctl");
        self.0.sleep(time);
    }
}

/// Nobody can tell whether the coordinator runs with the new program: it is not called good, and
/// not taken back either, because it may well run.
#[test]
fn a_start_that_nobody_can_see_ends_nothing() {
    let world = World::set_up();
    let clock = Deafened(ManualClock::default(), &world.host);
    let args = [
        "upgrade",
        "--take-over",
        "1.0.0",
        "--yes",
        "--answers",
        "/answers",
    ];
    let new = world.host.as_build(NEW);
    let kit = world.kit("1.1.0");
    let ran = support::run_by(&clock, &new, &kit, &args, Typist::default(), true);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("whether the coordinator runs with it cannot be told");
    ran.says("hostmux 1.0.0 is kept. `sudo hostmux upgrade` goes on from there");
    assert_eq!(world.installed(), NEW);
    assert_eq!(world.host.build_at(BEFORE).as_ref(), Some(&world.old));

    // The way that it names, still without an answer and then with one.
    let again = world.again();
    assert_eq!(again.exit, Exit::Failed, "{}", again.text());
    assert_eq!(world.host.build_at(BEFORE).as_ref(), Some(&world.old));
    world.host.mend();
    let again = world.again();
    assert_eq!(again.exit, Exit::Ok, "{}", again.text());
    world.is_clean("it was seen to run");
}

/// An uninstall after an upgrade that was cut leaves nothing of it.
#[test]
fn an_uninstall_removes_what_a_cut_upgrade_kept() {
    let world = World::set_up();
    let calls = {
        let probe = World::set_up();
        probe.upgrade(UPGRADE);
        probe.host.calls()
    };
    let at = calls
        .iter()
        .position(|it| it.starts_with("install "))
        .expect("it is put there");
    world.host.set_fault(at, Fault::EndsAfter);
    world.upgrade(UPGRADE);
    world.host.restart();
    assert!(world.host.text(NOTE).is_some());
    world
        .host
        .change(|content| drop(content.items.remove(BOOK)));
    support_empty_book(&world.host);
    let undone = run(&world.host.as_build(NEW), &world.kit("1.1.0"), UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    world.is_clean("after an uninstall");
}

/// The renter has gone.
fn support_empty_book(host: &SimulatedHost) {
    hold(host);
    let book = host.text(BOOK).expect("a book");
    let mut book: serde_json::Value = serde_json::from_str(&book).expect("a book");
    book["holds"] = serde_json::json!([]);
    host.put(BOOK, &book.to_string());
}

/// `status` asks for a newer version only if the host said that it may.
#[test]
fn a_newer_version_is_looked_for_only_if_the_host_said_so() {
    let at = "/etc/hostmux/look-for-newer-version";
    let answers = |may: &str| {
        let host = host();
        let text = host.text("/answers").expect("answers");
        host.put(
            "/answers",
            &format!("{text}look_for_newer_version: {may}\n"),
        );
        host
    };
    let set_up = |host: SimulatedHost| {
        let world = World::new(host);
        let made = run(&world.host, &world.old_kit(), SETUP);
        assert_eq!(made.exit, Exit::Ok, "{}", made.text());
        world
    };
    for host in [host(), answers("false")] {
        let world = set_up(host);
        assert_eq!(world.host.text(at), None);
        run(&world.host, &world.old_kit(), &["status"]);
        assert!(world.page.asked().is_empty());
    }
    let world = set_up(answers("true"));
    assert_eq!(world.host.text(at).as_deref(), Some("yes\n"));
    let status = run(&world.host, &world.old_kit(), &["status"]);
    status.says("hostmux 1.1.0 is there, and this is 1.0.0. `hostmux upgrade` shows");
    let exit = status.exit;
    // It never fetches the program, and never changes how the machine stands.
    let program = program_name(version("1.1.0"));
    assert!(!world.page.asked().iter().any(|it| it.contains(&program)));
    world.page.answer_all(&Answer::Status(503));
    let status = run(&world.host, &world.old_kit(), &["status"]);
    status.says("whether there is a newer version cannot be told");
    assert_eq!(status.exit, exit);
    let newest = run(&world.host, &world.kit("1.1.0"), &["status"]);
    assert_eq!(newest.exit, exit);

    // Setup asks a person, and Enter is a no.
    for (says, may) in [("", None), ("no", None), ("yes", Some("yes\n"))] {
        let world = World::new(host());
        let lines = [
            "",
            "create",
            "2027-03-01",
            "0.10",
            "0.42",
            "",
            says,
            "",
            "yes",
            "yes",
        ];
        let typed = support::run_typing(&world.host, &world.old_kit(), &["setup"], &lines);
        assert_eq!(typed.exit, Exit::Ok, "{says}: {}", typed.text());
        typed.says("May `hostmux status` ask GitHub each time");
        assert_eq!(world.host.text(at).as_deref(), may, "{says}");
    }

    // The host changes their mind, and an uninstall takes the file away.
    let text = world.host.text("/answers").expect("answers");
    world
        .host
        .put("/answers", &text.replace("version: true", "version: false"));
    let asked = world.page.asked().len();
    assert_eq!(run(&world.host, &world.old_kit(), SETUP).exit, Exit::Ok);
    run(&world.host, &world.old_kit(), &["status"]);
    assert_eq!(world.page.asked().len(), asked);
    let undone = run(&world.host, &world.old_kit(), UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    assert_eq!(world.host.text(at), None);
}

/// The old hostmux had the holds in another form than the new one, which cannot be told to it.
fn had_another_form(host: &SimulatedHost) {
    let note = host.text(NOTE).expect("a note");
    let changed = note.replacen("\"holds\":1", "\"holds\":0", 1);
    assert_ne!(note, changed);
    put_as_it_was(host, NOTE, &changed);
}

/// The plans that a run showed, each without what was done after it.
fn plans(ran: &Run) -> Vec<String> {
    let text = ran.text();
    let plans = text.split("The plan. Nothing has changed yet.").skip(1);
    let ends = [
        "- Looking whether the coordinator answers",
        "- Putting hostmux",
        "- Install the coordinator's service",
        "This was a dry run",
        "Fetching hostmux",
        "hostmux 1.0.0 is back in place",
        "This hostmux names risks",
        "This hostmux was not told",
        "hostmux:",
    ];
    let shown = plans.map(|plan| {
        let ends = ends.iter().filter_map(|end| plan.find(end));
        plan[..ends.min().unwrap_or(plan.len())].trim().to_owned()
    });
    shown.collect()
}

/// How a machine was before a run, to compare what the run said with what it did.
struct Shown {
    before: Content,
}

impl Shown {
    fn before(world: &World) -> Self {
        world.host.restart();
        Self {
            before: everything(&world.host),
        }
    }

    /// Every call that changes something is in a plan that was shown before it, and what a plan
    /// says is done if the run came to its end.
    #[track_caller]
    fn is_what_was_done(&self, world: &World, ran: &Run, when: &str) {
        let (calls, plans) = (world.host.calls(), plans(ran));
        let when = format!("{when}\ncalls: {calls:?}\nplans: {plans:#?}");
        let said = |what: &str| plans.iter().any(|plan| plan.contains(what));
        let did = |call: &str| calls.iter().position(|it| it.starts_with(call));
        let after = world.host.content();
        let has_refused = ran.text().contains("Nothing was changed");
        let is_done = !ran.text().contains("This was a dry run")
            && (ran.exit == Exit::Ok || ran.exit == Exit::Attention && !has_refused);

        // The start. The rest can need another one, for a coordinator that has to run.
        let is_start = |it: &String| it == "start hostmux" || it == "reload Coordinator";
        let starts = calls.iter().filter(|it| is_start(it)).count();
        let has_start = said("start again with hostmux") || said("starts the coordinator with");
        let leaves = said("does not start it") || said("changes nothing else.");
        let looks = said("It is not started again for that");
        let replaces = said(&format!("replaces {UNIT}"));
        // Each time that the service's file is another one, also if a step is undone, one follows.
        let units = calls.iter().filter(|it| *it == "reload Systemd").count();
        let of_the_rest = if replaces { units } else { 0 };
        // One that could not be written for good goes at once, and nothing ran with it.
        let puts_back = did(&format!("copy {BEFORE} to {PROGRAM}")).is_some()
            && !ran.text().contains("could not be put in place");
        if !puts_back && !has_start {
            assert!(starts <= of_the_rest, "a start that was not shown: {when}");
        }
        if is_done && has_start {
            assert!(starts > of_the_rest, "a start that was not made: {when}");
        }
        world.says_what_is_so(&when);
        if leaves && !has_start && !looks {
            assert!(!calls.iter().any(|it| it == "start hostmux"), "{when}");
            let is_active = |content: &Content| content.services["hostmux"].is_active;
            assert_eq!(is_active(&after), is_active(&self.before), "{when}");
        }

        // The service's file and the record.
        for (path, shown) in [(UNIT, &replaces), (FILE, &said("also does this:"))] {
            if did(&format!("write {path}")).is_some() {
                assert!(*shown, "{path} was not shown: {when}");
            }
            if is_done && *shown && path == UNIT {
                let unit = world.host.text(UNIT).expect("a unit");
                assert!(!unit.contains("An older"), "{when}");
            }
        }

        // The program: which one was put there, and which one back.
        let version = match after.items.get(PROGRAM) {
            Some(Item::Program { build, .. }) if build == NEW => "1.1.0",
            Some(Item::Program { build, .. }) if build == THIRD => "1.2.0",
            _ => "1.0.0",
        };
        if did("install ").is_some() {
            let last = plans.last().expect("a plan");
            assert!(last.contains("puts hostmux "), "{when}");
            let is_put = after.items.get(PROGRAM) != self.before.items.get(PROGRAM);
            let put = format!("puts hostmux {version} in the place of");
            assert!(!is_put || puts_back || last.contains(&put), "{when}");
        } else if is_done {
            assert!(!said("puts hostmux "), "{when}");
        }
        let is_untold = world.host.has_ended() || ran.text().contains("could not be put back");
        if puts_back && is_untold {
            assert!(said("is put back"), "{when}");
        } else if puts_back {
            assert!(
                said(&format!("hostmux {version} is put back")),
                "another one was put back than was said: {when}"
            );
        } else if ran.text().contains("was not put back")
            && !ran
                .text()
                .contains("can still use what is there cannot be told")
        {
            let last = plans.last().expect("a plan");
            // One that names the condition is right either way.
            let names_it = last.contains("If what is below is undone and that is as it was")
                || last.contains("unless what is below is in place by then")
                || last.contains("unless what is below was begun by then");
            assert!(names_it || !last.contains("is put back"), "{when}");
        }

        // What an upgrade kept goes only if that was said.
        let was_there = |path: &str| self.before.items.contains_key(path);
        for path in [BEFORE, NOTE] {
            if was_there(path) && did(&format!("remove {path}")).is_some() {
                let kept = ["upgrade kept", "kept, which was not ended", "upgrade kept:"];
                assert!(kept.iter().any(|it| ran.text().contains(it)), "{when}");
            }
        }
    }
}

/// How a machine comes to where an upgrade was not ended.
type Before = fn(&World);
/// The exit status of a run, and the version that is in place and that the coordinator runs.
type After = (Exit, &'static str, Option<&'static str>);

/// Every state that an unfinished upgrade can be found in, and what each way on makes of it:
/// `upgrade`, `upgrade --to` a third version, which is healthy, and `--to` the old one. No row changes a hold, and a
/// dry run changes nothing.
#[test]
fn every_state_of_an_unfinished_upgrade_has_a_way_on() {
    const OLD_RUNS: Option<&str> = Some("1.0.0");
    const NEW_RUNS: Option<&str> = Some("1.1.0");
    const THIRD_IS_THERE: After = (Exit::Ok, "1.2.0", Some("1.2.0"));
    const NEW_IS_THERE: After = (Exit::Ok, "1.1.0", NEW_RUNS);
    const OLD_IS_THERE: After = (Exit::Ok, "1.0.0", OLD_RUNS);
    // Its service's file is not as this build writes it, which `repair` says with this too.
    const WAS_THERE: After = (Exit::Attention, "1.0.0", OLD_RUNS);
    let rows: &[(&str, Before, &str, After, After, After)] = &[
        (
            "the new one is in place, and the coordinator runs the old one",
            |world| world.cut_at("install "),
            "has the coordinator start again with hostmux 1.1.0",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "the coordinator runs the new one, and the rest is missing",
            |world| world.cut_at("reload Coordinator"),
            "looks that the coordinator answers",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "it runs the new one, and does not answer",
            |world| {
                world.host.set_silent_for(NEW, usize::MAX);
                let ran = world.upgrade(UPGRADE);
                assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
                ran.says("has not answered yet");
                world.host.restart();
            },
            "looks that the coordinator answers",
            (Exit::Failed, "1.1.0", NEW_RUNS),
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "it is down with the new one, and the old one can come back",
            |world| {
                world.cut_at("reload Coordinator");
                world.crash(Some(NEW));
                world.host.reload(Reload::Coordinator).expect("it starts");
                world.host.restart();
            },
            "hostmux 1.0.0 is put back",
            (Exit::Failed, "1.0.0", OLD_RUNS),
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "it is down with the new one, which has changed the form of the holds",
            |world| {
                world.cut_at("reload Coordinator");
                had_another_form(&world.host);
                world.crash(Some(NEW));
                world.host.reload(Reload::Coordinator).expect("it starts");
                world.host.restart();
            },
            "hostmux 1.1.0 is in place",
            (Exit::Failed, "1.1.0", None),
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "it is down with the new one, after the service's file was made the new one's",
            |world| {
                world.cut_at("clear beside");
                world.crash(Some(NEW));
                world.host.reload(Reload::Coordinator).expect("it starts");
                world.host.restart();
            },
            "hostmux 1.1.0 is in place",
            (Exit::Failed, "1.1.0", None),
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "the coordinator was stopped by somebody",
            |world| {
                world.cut_at("install ");
                world.host.run("hostmux", false).expect("it stops");
                world.host.restart();
            },
            "it ran when the upgrade began that was not ended, so that one still owes it the start",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "it was stopped after the new one was started, and the old one cannot come back",
            |world| {
                world.cut_at("reload Coordinator");
                had_another_form(&world.host);
                world.host.run("hostmux", false).expect("it stops");
                world.host.restart();
            },
            "starts the coordinator with hostmux 1.1.0",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "nothing was replaced yet, and it was stopped",
            |world| {
                world.cut_at("copy ");
                world.host.run("hostmux", false).expect("it stops");
                world.host.restart();
            },
            "leaves the coordinator as it is",
            (Exit::Attention, "1.1.0", None),
            (Exit::Attention, "1.2.0", None),
            (Exit::Attention, "1.0.0", None),
        ),
        (
            "it was stopped before the upgrade began",
            |world| {
                world.host.run("hostmux", false).expect("it stops");
                world.host.restart();
                world.cut_at("install ");
            },
            "It does not run, and this does not start it",
            (Exit::Attention, "1.1.0", None),
            (Exit::Attention, "1.2.0", None),
            (Exit::Attention, "1.0.0", None),
        ),
        (
            "nothing was replaced yet",
            |world| world.cut_at("write /var/lib/hostmux-setup/upgrade.json"),
            "puts hostmux 1.1.0 in the place of hostmux 1.0.0",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            WAS_THERE,
        ),
        (
            "the old one is back in place, and the coordinator still runs the new one",
            World::cut_on_the_way_back,
            "start again with hostmux 1.0.0",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "only the note is left",
            |world| {
                world.cut_at(&format!("remove {BEFORE}"));
                assert!(world.host.text(NOTE).is_some());
            },
            "removes what the upgrade kept",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            OLD_IS_THERE,
        ),
        (
            "the old one would end again and again now, and it is the one that is kept",
            |world| {
                world.cut_at("install ");
                world.crash_old();
            },
            "has the coordinator start again with hostmux 1.1.0",
            NEW_IS_THERE,
            THIRD_IS_THERE,
            (Exit::Failed, "1.0.0", None),
        ),
    ];
    let page = World::set_up();
    for (what, before, shows, upgrade, to_third, to_old) in rows {
        let start = || {
            let world = page.beside();
            before(&world);
            world
        };
        let world = start();
        let (book, there) = (world.host.text(BOOK), everything(&world.host));
        let status = world.status();
        status.says("was stopped on its way");
        world.status_says_what_is_so(what);
        world.host.restart();

        let dry = world.again_with(DRY_RUN);
        dry.says(shows);
        let args = &["upgrade", "--dry-run", "--to", "1.2.0"];
        let dry_to_third = world.again_with(args);
        let dry_to_old = world.again_with(&["upgrade", "--dry-run", "--to", "1.0.0"]);
        support::assert_same(&everything(&world.host), &there, what);
        assert_eq!(world.host.calls(), [""; 0], "{what}");

        for (args, dry, (exit, place, runs)) in [
            (UPGRADE, &dry, upgrade),
            (
                &["upgrade", "--yes", "--to", "1.2.0"],
                &dry_to_third,
                to_third,
            ),
            (&["upgrade", "--yes", "--to", "1.0.0"], &dry_to_old, to_old),
        ] {
            let world = start();
            let shown = Shown::before(&world);
            let ran = world.again_with(args);
            let when = format!("{what}, {args:?}: {}", ran.text());
            // The first plan is the one of the dry run. What follows it can depend on its end.
            let plans = plans(&ran);
            // One that ends again and again is seen up at one look and down at the next.
            // What only has to be cleared away has no plan.
            let is_there = args.contains(&"1.0.0") && plans.is_empty();
            if is_there {
                assert!(self::plans(dry).is_empty(), "{when}");
                ran.says("That is the one that was asked for.");
            } else if world.crashing.get().is_none() {
                let mut shown_dry = self::plans(dry).swap_remove(0);
                if ran.text().contains("- Removing what that upgrade kept") {
                    // The dry run left it there, so its plan still has it.
                    let kept = shown_dry.find("- removes what an upgrade").expect("it");
                    let next = kept + shown_dry[kept + 1..].find(" - ").expect("more") + 2;
                    shown_dry.replace_range(kept..next, "");
                }
                assert_eq!(plans.first(), Some(&shown_dry), "{when}");
            }
            assert!(is_there || !plans.is_empty(), "{when}");
            shown.is_what_was_done(&world, &ran, &when);
            assert_eq!(ran.exit, *exit, "{when}");
            assert_eq!(world.version(), *place, "{when}");
            assert_eq!(world.in_use(), *runs, "{when}");
            assert_eq!(world.host.text(BOOK), book, "{when}");
            let is_kept = world.host.text(NOTE).is_some();
            // What is not at its end says so, and what it names works.
            assert_eq!(
                is_kept,
                ran.text().contains("the upgrade is not at its end")
                    || ran.text().contains("was not put back")
                    || ran
                        .text()
                        .contains("stays in place: no other program is kept."),
                "{when}"
            );
            if !is_kept {
                world.is_clean(&when);
            }
            assert_eq!(
                world.status().text().contains("was stopped on"),
                is_kept,
                "{when}"
            );
            if is_kept {
                ran.says("`sudo hostmux upgrade --to <version>` puts");
                world.host.restart();
                let shown = Shown::before(&world);
                let on = world.again_with(&["upgrade", "--yes", "--to", "1.2.0"]);
                shown.is_what_was_done(&world, &on, &when);
                assert_ne!(on.exit, Exit::Failed, "{when}: {}", on.text());
                assert_eq!(world.in_use(), Some("1.2.0"), "{when}");
                assert_eq!(world.host.text(BOOK), book, "{when}");
                world.is_clean(&when);
            }
        }
    }
}

/// A fixed release comes out: the way on is found without naming it, too.
#[test]
fn a_newer_release_ends_an_upgrade_that_cannot_be_ended() {
    let world = World::set_up();
    world.cut_at("reload Coordinator");
    had_another_form(&world.host);
    let book = world.host.text(BOOK);
    world.crash(Some(NEW));
    world.host.reload(Reload::Coordinator).expect("it starts");
    world.host.restart();
    world
        .page
        .publish("1.2.0", release(&world.keys, "ours", "1.2.0", THIRD_BYTES));
    let ran = world.again();
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    assert_eq!(world.in_use(), Some("1.2.0"));
    assert_eq!(world.host.text(BOOK), book);
    world.is_clean("the fixed one is there");
}

/// The way back was cut. Without a network it is finished all the same, and nothing that runs is
/// left without a name.
#[test]
fn a_way_back_that_was_cut_needs_no_network() {
    for args in [UPGRADE, &["upgrade", "--yes", "--to", "1.0.0"]] {
        let world = World::set_up();
        world.cut_on_the_way_back();
        let status = world.status();
        status.says("`hostmux upgrade --to 1.0.0` ends it");
        world.page.answer_all(&Answer::Status(500));
        let asked = world.page.asked().len();
        let ran = world.again_with(args);
        assert_eq!(world.in_use(), Some("1.0.0"), "{}", ran.text());
        world.is_clean("the way back is at its end");
        if args.contains(&"--to") {
            assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
            assert_eq!(world.page.asked().len(), asked);
        } else {
            assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
        }
    }
}

/// What happens to the machine while the question is open: whatever the yes rested on is another
/// one then, and the yes counts for nothing.
#[test]
fn a_yes_counts_only_for_the_machine_that_was_shown() {
    type Change = fn(&SimulatedHost);
    let changes: &[(&str, Change)] = &[
        ("another program", |host| {
            host.change(|content| {
                let program = content.items.get_mut(PROGRAM);
                if let Some(Item::Program { build, .. }) = program {
                    THIRD.clone_into(build);
                }
            });
        }),
        ("another record", |host| {
            let record = host.text(FILE).expect("a record");
            let changed = record.replacen("An older hostmux wrote this", "Another one did", 1);
            assert_ne!(record, changed);
            put_as_it_was(host, FILE, &changed);
        }),
        ("another service's file", |host| {
            let unit = host.text(UNIT).expect("a unit");
            put_as_it_was(host, UNIT, &format!("{unit}# More.\n"));
        }),
        ("the coordinator stopped", |host| {
            host.change(|content| {
                let service = content.services.get_mut("hostmux").expect("a service");
                service.is_active = false;
            });
        }),
        ("a note of another upgrade", |host| {
            let note = host
                .text(NOTE)
                .unwrap_or_else(|| NOTE_OF_ANOTHER.to_owned());
            host.put(NOTE, &note.replace("1.1.0", "1.1.1"));
            host.change(|content| {
                if let Some(Item::File(file)) = content.items.get_mut(NOTE) {
                    file.mode = 0o600;
                }
            });
        }),
    ];
    let page = World::set_up();
    for (what, change) in changes {
        for is_cut in [false, true] {
            let world = page.beside();
            if is_cut {
                world.cut_at("install ");
            }
            let shown = everything(&world.host);
            let after = RefCell::new(None);
            let person = || {
                let host = world.host.clone();
                let mut person = typing(&["yes"])();
                person.meanwhile = Some(Box::new(move || change(&host)));
                person
            };
            let installed = world.kit(world.version());
            let ran = world.upgrade_by(&installed, &world.kit("1.1.0"), &["upgrade"], person);
            after.replace(Some(everything(&world.host)));
            let when = format!("{what}, {is_cut}: {}", ran.text());
            assert_eq!(ran.exit, Exit::Attention, "{when}");
            ran.says("another run changed this machine meanwhile");
            assert_eq!(world.host.calls(), [""; 0], "{when}");
            assert!(after.take() != Some(shown), "{when}");
        }
    }

    // The program was replaced while the new one was fetched.
    let world = World::set_up();
    let over = "0".repeat(64);
    let args = ["upgrade", "--take-over", "1.0.0", "--over", &over, "--yes"];
    let ran = run(&world.host.as_build(NEW), &world.kit("1.1.0"), &args);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    ran.says("another run changed this machine meanwhile");
    assert_eq!(world.host.calls(), [""; 0]);
}

const NOTE_OF_ANOTHER: &str = r#"{"format":1,"from":"1.0.0","to":"1.1.0","holds":1,"record":1,"files":"","ran":true,"started":"old"}"#;

fn put_as_it_was(host: &SimulatedHost, path: &str, text: &str) {
    host.change(|content| {
        if let Some(Item::File(file)) = content.items.get_mut(path) {
            file.bytes = text.as_bytes().to_vec();
        }
    });
}

/// A third version that cannot be put in place leaves the way back of the upgrade before it.
#[test]
fn a_third_one_that_cannot_be_written_leaves_the_way_back() {
    for fault in [Fault::FailsBefore, Fault::EndsBefore] {
        let world = World::set_up();
        world.cut_at("install ");
        let before = everything(&world.host);
        let third = world.beside();
        third.cut_at("install ");
        third.again_with(&["upgrade", "--yes", "--to", "1.2.0"]);
        let calls = third.host.calls();
        let at = calls.iter().position(|it| it.starts_with("install "));
        world.host.set_fault(at.expect("it is put there"), fault);
        let ran = world.again_with(&["upgrade", "--yes", "--to", "1.2.0"]);
        assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
        world.host.restart();
        assert_eq!(world.version(), "1.1.0");
        assert_eq!(world.host.build_at(BEFORE).as_ref(), Some(&world.old));
        if fault == Fault::FailsBefore {
            ran.says("hostmux 1.1.0 is there as before");
            support::assert_same(&everything(&world.host), &before, "as before that run");
        }
        world.crash(Some(NEW));
        let on = world.again();
        assert_eq!(world.in_use(), Some("1.0.0"), "{}", on.text());
    }
}

/// While another run is at work, nobody calls its upgrade a stopped one.
#[test]
fn an_upgrade_that_is_at_work_is_not_called_stopped() {
    let world = World::set_up();
    world.cut_at("install ");
    world.host.set_locked(true);
    let before = everything(&world.host);
    for ran in [
        world.status(),
        world.again(),
        world.again_with(DRY_RUN),
        world.again_with(&["upgrade", "--yes", "--to", "1.2.0"]),
    ] {
        assert_ne!(ran.exit, Exit::Ok, "{}", ran.text());
        assert!(!ran.text().contains("was stopped on"), "{}", ran.text());
    }
    world.status().says("another run of hostmux is at work now");
    support::assert_same(&everything(&world.host), &before, "it waits");
}

/// systemd reports an error of the restart. Only what is seen of the coordinator counts.
#[test]
fn a_restart_that_reports_an_error_takes_nothing_back() {
    for (fault, exit) in [
        (Fault::FailsAfter, Exit::Ok),
        (Fault::FailsBefore, Exit::Failed),
    ] {
        let world = World::set_up();
        let probe = world.beside();
        probe.upgrade(UPGRADE);
        let calls = probe.host.calls();
        let at = calls.iter().position(|it| it == "reload Coordinator");
        world.host.set_fault(at.expect("a restart"), fault);
        let ran = world.upgrade(UPGRADE);
        assert_eq!(ran.exit, exit, "{}", ran.text());
        assert_eq!(world.version(), "1.1.0", "{}", ran.text());
        if exit == Exit::Failed {
            ran.says("answers as hostmux 1.0.0. It was not started again");
        }
        world.host.restart();
        assert_eq!(world.again().exit, Exit::Ok);
        assert_eq!(world.in_use(), Some("1.1.0"));
    }
}

/// Its first look can take a minute. Until it has ended nothing is decided, unless it is seen to
/// be down.
#[test]
fn a_first_look_that_takes_its_time_is_waited_for() {
    // A slow one is no bad one.
    let world = World::set_up();
    world.host.set_silent_for(NEW, 60);
    let ran = world.upgrade(UPGRADE);
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    assert_eq!(world.in_use(), Some("1.1.0"));
    world.is_clean("it was slow");

    // One that ends in its first look, again and again, is seen to be down.
    for looks in [4, 20] {
        let world = World::set_up();
        world.host.set_ends_after(NEW, looks);
        let ran = world.upgrade(UPGRADE);
        assert_eq!(ran.exit, Exit::Failed, "{looks}: {}", ran.text());
        ran.says("does not stay up with hostmux 1.1.0");
        assert_eq!(world.in_use(), Some("1.0.0"), "{looks}");
        world.is_clean("the old one is back");
    }

    // One that hangs is not started again by the run that goes on, and has its time.
    let world = World::set_up();
    world.host.set_silent_for(NEW, 200);
    let ran = world.upgrade(UPGRADE);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    assert_eq!(world.host.build_at(BEFORE).as_ref(), Some(&world.old));
    world.host.restart();
    // The rest needs another start, which takes as long.
    let on = world.again();
    assert_eq!(on.exit, Exit::Failed, "{}", on.text());
    world.host.restart();
    let on = world.again();
    assert_eq!(on.exit, Exit::Ok, "{}", on.text());
    assert_eq!(
        world
            .host
            .calls()
            .iter()
            .find(|it| it.starts_with("reload")),
        None
    );
    world.is_clean("it answered at last");
}

/// The rest of the new hostmux keeps the coordinator down, which answered before that: the step
/// is taken back, and so is the program, which is kept until then.
#[test]
fn a_new_service_file_that_keeps_it_down_is_taken_back_with_the_program() {
    for is_cut in [false, true] {
        let world = World::set_up();
        let before = support::apart_from_record(&world.host);
        let probe = world.beside();
        probe.upgrade(UPGRADE);
        let calls = probe.host.calls();
        let at = calls
            .iter()
            .position(|it| it.starts_with("write") && it.contains(UNIT));
        let at = at.expect("the new file");
        if is_cut {
            world.host.set_fault(at, Fault::EndsAfter);
            world.upgrade(UPGRADE);
            world.host.restart();
            world.crash(Some(NEW));
        } else {
            world.host.set_crashing_from(Some(NEW), at);
        }
        let ran = world.again();
        assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
        ran.says("hostmux 1.0.0 is back in place. The coordinator runs with it");
        assert_eq!(world.in_use(), Some("1.0.0"), "{}", ran.text());
        // The record says the same in its own way of writing.
        let after = support::apart_from_record(&world.host);
        support::assert_same(&after, &before, "all of it is taken back");
    }
}

/// An uninstall names and removes what a cut upgrade kept, also where nothing was set up, and
/// says if it stays.
#[test]
fn an_uninstall_without_a_setup_finds_what_was_kept() {
    let start = || {
        let world = World::new(host());
        let probe = World::new(host());
        probe.upgrade(UPGRADE);
        let calls = probe.host.calls();
        let at = calls.iter().position(|it| it.starts_with("install "));
        world
            .host
            .set_fault(at.expect("it is put there"), Fault::EndsAfter);
        world.upgrade(UPGRADE);
        world.host.restart();
        world
    };
    let world = start();
    let uninstall = |args: &[&str]| run(&world.host.as_build(NEW), &world.kit("1.1.0"), args);
    let before = everything(&world.host);
    let refused = uninstall(&["uninstall"]);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says(BEFORE);
    refused.says(NOTE);
    support::assert_same(&everything(&world.host), &before, "there was no yes");
    let done = uninstall(UNINSTALL);
    assert_eq!(done.exit, Exit::Ok, "{}", done.text());
    world.is_clean("after an uninstall");

    let world = start();
    world.host.set_fault(0, Fault::FailsBefore);
    let ran = run(&world.host.as_build(NEW), &world.kit("1.1.0"), UNINSTALL);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    ran.says("what an upgrade that was stopped had kept");
}

/// Two runs, each cut anywhere, in each of the ways, the second with the same version, a third
/// one or the first, and with programs that stay up and that do not. And every read of the second one that
/// gives no answer. That is every seventeenth case, or with `CASES=all` every one.
#[test]
fn two_runs_that_are_cut_leave_a_way_on() {
    let every = match std::env::var("CASES").as_deref() {
        Ok("all") => 1,
        _ => 17,
    };
    let parts = 0..4;
    let parts = parts.map(|part| std::thread::spawn(move || cut_two_runs(part, every)));
    let parts: Vec<_> = parts.collect();
    let done = parts.into_iter().map(|part| part.join().expect("it held"));
    let (states, seconds) = done.fold((0, 0), |all, it| (all.0 + it.0, all.1 + it.1));
    println!("{states} machines, {seconds} second runs");
    assert!(states > 8 && seconds * every > 3000, "{states}, {seconds}");
}

/// What the host does with the coordinator around the first run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Host {
    Waits,
    StopsBefore,
    StopsAfter,
}

/// Goes on from every fourth machine that a first run can leave.
fn cut_two_runs(part: usize, every: usize) -> (usize, usize) {
    let page = World::set_up();
    let (mut states, mut seconds, mut case) = (0, 0, 0);
    let cases = [None, Some(NEW)].into_iter().flat_map(|crashing| {
        [Host::Waits, Host::StopsAfter, Host::StopsBefore].map(|it| (crashing, it))
    });
    for (crashing, stops) in cases {
        let start = || {
            let world = page.beside();
            world.crash(crashing);
            if stops == Host::StopsBefore {
                world.host.run("hostmux", false).expect("it stops");
                world.host.restart();
            }
            world
        };
        let probe = start();
        let book = probe.host.text(BOOK);
        probe.take_over(NEW);
        let calls = probe.host.calls();
        // Many cuts leave the same machine.
        let mut firsts: Vec<(Content, Option<String>, usize, Fault)> = Vec::new();
        for call in 0..calls.len() {
            for fault in FAULTS {
                let world = start();
                world.host.set_fault(call, fault);
                world.take_over(NEW);
                let (there, runs) = (everything(&world.host), world.host.build_in_use());
                if !firsts.iter().any(|it| it.0 == there && it.1 == runs) {
                    firsts.push((there, runs, call, fault));
                }
            }
        }
        for (_, _, call, fault) in firsts.into_iter().skip(part).step_by(4) {
            states += 1;
            let first = || {
                let world = start();
                world.host.set_fault(call, fault);
                world.take_over(NEW);
                world.host.restart();
                if stops == Host::StopsAfter {
                    world.host.run("hostmux", false).expect("it stops");
                    world.host.restart();
                }
                world
            };
            for second in [NEW, THIRD, page.oldest()] {
                let probe = first();
                probe.take_over(second);
                let (calls, reads) = (probe.host.calls().len(), probe.host.reads());
                let cuts = (0..calls).flat_map(|at| FAULTS.map(|fault| (at, Some(fault))));
                for (at, fault_2) in cuts.chain((0..reads).map(|at| (at, None))) {
                    case += 1;
                    if case % every != 0 {
                        continue;
                    }
                    seconds += 1;
                    let world = first();
                    let shown = Shown::before(&world);
                    match fault_2 {
                        Some(fault) => world.host.set_fault(at, fault),
                        None => world.host.set_silent_read(at),
                    }
                    let ran = world.take_over(second);
                    let when = format!(
                        "{crashing:?}, {stops:?}, {fault:?} at {call}, {second}, {fault_2:?} at {at}: {}",
                        ran.text()
                    );
                    // A read that failed is no other form.
                    assert!(!ran.text().contains("is not in the form"), "{when}");
                    assert!(!ran.text().contains("are not in the form"), "{when}");
                    shown.is_what_was_done(&world, &ran, &when);
                    world.host.restart();
                    assert_eq!(world.host.text(BOOK), book, "{when}");
                    if ran.exit == Exit::Ok {
                        world.is_clean(&when);
                        let is_up = world.in_use() == Some(world.version());
                        let is_up = is_up || stops != Host::Waits && !world.is_active();
                        assert!(is_up, "{when}");
                    }
                    let runs = world.in_use();
                    if runs.is_some() && runs != Some(world.version()) {
                        world.status().says("was stopped on its way");
                    }
                    // As it is, a run without a fault brings the coordinator back up with one
                    // of the programs, and says all is well only of the new one.
                    let shown = Shown::before(&world);
                    let on = match world.version() {
                        "1.0.0" => world.again(),
                        _ => world.go_on(),
                    };
                    let when = format!("{when}\nthen: {}", on.text());
                    shown.is_what_was_done(&world, &on, &when);
                    if stops != Host::Waits {
                        // One that nobody owes a start stays stopped.
                        let runs = world.in_use();
                        assert!(runs.is_none() || runs == Some(world.version()), "{when}");
                        assert_eq!(world.host.text(BOOK), book, "{when}");
                        world.is_clean(&when);
                        continue;
                    }
                    assert_eq!(world.in_use(), Some(world.version()), "{when}");
                    assert_eq!(world.host.text(BOOK), book, "{when}");
                    world.is_clean(&when);
                    if second == page.oldest() {
                        // Back at the old one is where that was to end.
                        continue;
                    }
                    let is_good = world.version() != "1.0.0";
                    let is_at_its_end = on.text().contains("cannot be fetched");
                    assert_eq!(on.exit == Exit::Ok || is_at_its_end, is_good, "{when}");
                    assert!(is_good || crashing.is_some(), "{when}");
                }
            }
        }
    }
    (states, seconds)
}

/// How the first half calls the second is an interface that every later release keeps.
#[test]
fn the_first_half_says_all_that_the_second_needs() {
    let world = World::set_up();
    let over = Look::digest(&world.host, PROGRAM);
    let over = over.expect("an answer").expect("a program");
    let known = world.old_kit();
    let risks = "alpha-reliability";
    assert!(
        known
            .marketplaces
            .iter()
            .any(|it| it.risks.iter().any(|it| it.id == risks))
    );
    for (args, more) in [
        (&["upgrade", "--dry-run"][..], &["--dry-run"][..]),
        (
            &["upgrade", "--dry-run", "--to", "1.1.0"],
            &["--exactly", "--dry-run"],
        ),
        (
            &["upgrade", "--answers", "/answers", "--yes", "--to", "1.1.0"],
            &["--exactly", "--answers", "/answers", "--yes"],
        ),
    ] {
        world.ran.borrow_mut().clear();
        let ran = world.upgrade(args);
        assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
        let mut wanted = vec!["upgrade", "--take-over", "1.0.0", "--over", &over];
        wanted.extend(["--knows", risks]);
        wanted.extend(more);
        assert_eq!(*world.ran.borrow(), [wanted]);
    }
}

/// Which version comes back is said before the yes: the one that was seen to run last, and not
/// the one that is installed. Or none, if it cannot read what is there.
#[test]
fn the_plan_names_the_version_that_comes_back() {
    for is_readable in [true, false] {
        let world = World::set_up();
        world.host.set_silent_for(NEW, usize::MAX);
        world.upgrade(UPGRADE);
        world.host.restart();
        if !is_readable {
            had_another_form(&world.host);
        }
        world.crash(Some(THIRD));
        let shown = Shown::before(&world);
        let ran = world.again_with(&["upgrade", "--yes", "--to", "1.2.0"]);
        shown.is_what_was_done(&world, &ran, &ran.text());
        assert_eq!(ran.exit, Exit::Failed);
        let says = plans(&ran)[0].contains("hostmux 1.0.0 is put back");
        assert_eq!(says, is_readable, "{}", ran.text());
        assert!(!ran.text().contains("hostmux 1.1.0 is put back"));
        let there = if is_readable { "1.0.0" } else { "1.2.0" };
        assert_eq!(world.version(), there, "{}", ran.text());
    }
}

/// The old one is back in place and owed a start, and systemd reports an error of it. That is not
/// a coordinator that was started and ended, and the start stays owed until what is named makes it.
#[test]
fn a_start_of_the_old_one_that_failed_is_said_and_stays_owed() {
    let to_old = &["upgrade", "--yes", "--to", "1.0.0"][..];
    let start = || {
        let world = World::set_up();
        world.crash(Some(NEW));
        world.cut_at("copy /var/lib/hostmux-setup/hostmux.before");
        world.host.run("hostmux", false).expect("it stops");
        world.host.restart();
        assert_eq!(world.version(), "1.0.0");
        world
    };
    let probe = start();
    probe.again_with(to_old);
    let calls = probe.host.calls();
    let at = calls.iter().position(|it| it == "start hostmux");
    let at = at.unwrap_or_else(|| panic!("{calls:?}"));
    let world = start();
    let shown = Shown::before(&world);
    world.host.set_fault(at, Fault::FailsBefore);
    let ran = world.again_with(to_old);
    shown.is_what_was_done(&world, &ran, &ran.text());
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("systemd reported an error of its start");
    assert!(!ran.text().contains("does not stay up with it"));
    world.host.restart();
    let shown = Shown::before(&world);
    let ran = world.again_with(to_old);
    shown.is_what_was_done(&world, &ran, &ran.text());
    assert_eq!(world.in_use(), Some("1.0.0"), "{}", ran.text());
    world.is_clean("the start was made");
}

/// The coordinator runs with the new one and ends once a step has it start again, and that step
/// cannot be undone. The old one would not find its files, so it stays away, and the plan named
/// that condition.
#[test]
fn a_way_back_that_a_step_can_take_away_is_named_with_that() {
    let world = World::set_up();
    world.cut_at("reload Coordinator");
    world.crash(Some(NEW));
    let shown = Shown::before(&world);
    // The step's own calls, up to the one that writes the service's file back.
    world.host.set_fault(4, Fault::FailsBefore);
    let ran = world.go_on();
    let calls = world.host.calls();
    assert_eq!(calls[4], "write /etc/systemd/system/hostmux.service");
    assert_eq!(calls[1], calls[4], "{calls:?}");
    shown.is_what_was_done(&world, &ran, &ran.text());
    assert_eq!(ran.exit, Exit::Failed);
    ran.says("hostmux 1.0.0 is put back, unless what is below is in place by then");
    ran.says("hostmux 1.0.0 was not put back");
    assert_eq!(world.version(), "1.1.0");
}

/// The installer of the version that is there, after an upgrade that had replaced nothing. The
/// coordinator is not that upgrade's doing, and is said all the same, with the exit status that
/// `repair` has for it.
#[test]
fn what_is_removed_without_a_question_is_said() {
    type Change = fn(&World);
    let cases: &[(&str, Change, Exit, &str)] = &[
        (
            "it runs",
            |_| {},
            Exit::Ok,
            "The coordinator runs with it. - Removing",
        ),
        (
            "it was stopped",
            |world| world.host.run("hostmux", false).expect("it stops"),
            Exit::Attention,
            "the coordinator does not run, so no GPU is protected from a double booking",
        ),
        (
            "it ends again and again",
            |world| {
                world.crash_old();
                world.host.reload(Reload::Coordinator).expect("it starts");
            },
            Exit::Attention,
            "the coordinator does not stay up, so no GPU is protected from a double booking",
        ),
        (
            "it does not answer",
            |world| world.host.set_silent_for(&world.old, usize::MAX),
            Exit::Failed,
            "the coordinator runs, and did not answer",
        ),
        (
            "it runs another one",
            |world| world.host.set_version(&world.old, "0.9.0"),
            Exit::Attention,
            "the coordinator runs, and answers as hostmux 0.9.0. `systemctl restart hostmux`",
        ),
    ];
    let to_itself = &["upgrade", "--yes", "--to", "1.0.0"][..];
    let by_hand = &["upgrade", "--take-over", "1.0.0", "--yes"][..];
    for (what, change, exit, says) in cases {
        for args in [to_itself, by_hand] {
            let world = World::new(host());
            let made = run(&world.host, &world.old_kit(), SETUP);
            assert_eq!(made.exit, Exit::Ok, "{}", made.text());
            world.cut_at("write /var/lib/hostmux-setup/upgrade.json");
            change(&world);
            world.host.restart();
            let mut dry = args.to_vec();
            dry.retain(|it| *it != "--yes");
            dry.push("--dry-run");
            let ran = world.alone(&world.old, &world.old_kit(), &dry);
            let when = format!("{what}, {args:?}: {}", ran.text());
            assert_eq!(ran.exit, *exit, "{when}");
            ran.says("Without `--dry-run` this removes what that upgrade kept");
            ran.says(says.trim_end_matches(" - Removing"));
            assert!(world.host.text(NOTE).is_some(), "{when}");
            world.host.restart();
            let ran = world.alone(&world.old, &world.old_kit(), args);
            let when = format!("{what}, {args:?}: {}", ran.text());
            // The test calls that one otherwise than it calls itself.
            if *what != "it runs another one" {
                world.says_what_is_so(&when);
            }
            assert_eq!(ran.exit, *exit, "{when}");
            ran.says("An upgrade from hostmux 1.0.0 to 1.1.0 was stopped on its way");
            ran.says("Removing what that upgrade kept: /var/lib/hostmux-setup/upgrade.json");
            ran.says(says);
            let is_there = ran.text().contains("hostmux 1.0.0 is installed already.");
            assert_eq!(is_there, *exit == Exit::Ok && args == by_hand, "{when}");
            world.is_clean("the note goes");
            // One that is seen up at one look and down at the next is told by chance.
            if world.crashing.get().is_none() {
                let theirs = run(&world.host, &world.old_kit(), &["repair", "--dry-run"]);
                let theirs = match *what {
                    // A repair does not ask which version answers.
                    "it runs another one" => Exit::Attention,
                    _ => theirs.exit,
                };
                assert_eq!(ran.exit, theirs, "{when}");
            }
        }
    }
}

/// What can happen to a machine between two commands, and the commands.
#[derive(Clone, Debug)]
enum Event {
    Stops,
    Starts,
    /// The coordinator ends at once with this build from its next start on.
    Crashes(Option<usize>),
    /// It does not answer this many questions with this build.
    IsSilent(usize, usize),
    /// The new hostmux wrote the holds in a form of its own.
    AnotherForm,
    /// A command, one after which something goes wrong, or a read without an answer.
    Runs(usize, Option<(usize, Fault)>, Option<usize>),
}

/// The commands of a history. The last ones are a release's own program.
const COMMANDS: &[&[&str]] = &[
    UPGRADE,
    DRY_RUN,
    &["upgrade", "--yes", "--to", "1.0.0"],
    &["upgrade", "--yes", "--to", "1.1.0"],
    &["upgrade", "--yes", "--to", "1.2.0"],
    &["upgrade", "--dry-run", "--to", "1.0.0"],
    &["upgrade", "--dry-run", "--to", "1.2.0"],
    &["without a network"],
    &["1.0.0 takes over"],
    &["1.1.0 takes over"],
    &["1.2.0 takes over"],
];

/// Numbers that only look random, so that one history can be played again.
struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from((self.0 >> 11) % sides as u64).expect("a small number")
    }

    fn event(&mut self) -> Event {
        match self.throw(11) {
            0 | 1 => Event::Stops,
            2 => Event::Starts,
            3 | 4 => Event::Crashes(self.throw(4).checked_sub(1)),
            5 => Event::IsSilent(self.throw(3), [0, 3, 200, 400][self.throw(4)]),
            6 if self.throw(3) == 0 => Event::AnotherForm,
            _ => {
                let has_fault = self.throw(4) != 0;
                let fault = (self.throw(16), FAULTS[self.throw(5)]);
                let is_silent = !has_fault && self.throw(2) == 0;
                let read = self.throw(70);
                Event::Runs(
                    self.throw(COMMANDS.len()),
                    has_fault.then_some(fault),
                    is_silent.then_some(read),
                )
            }
        }
    }
}

/// Histories of what a host does and of what goes wrong, in any order. No text is untrue, no
/// hold is lost, one whole hostmux is there, and the way on is one. `UPGRADES=<number>` plays more
/// of them, and `SEED=<number>` one again.
#[test]
fn no_history_of_upgrades_says_what_is_not_so() {
    let number = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|it| it.parse::<u64>().ok())
    };
    let seeds = match number("SEED") {
        Some(seed) => seed..seed + 1,
        None => 1..number("UPGRADES").unwrap_or(400) + 1,
    };
    let parts = (0..4).map(|part| {
        let seeds = seeds.clone();
        std::thread::spawn(move || {
            let page = World::set_up();
            let seeds = seeds.filter(|seed| seed % 4 == part);
            seeds.map(|seed| play(seed, &page)).sum::<usize>()
        })
    });
    let parts: Vec<_> = parts.collect();
    let runs: usize = parts
        .into_iter()
        .map(|it| it.join().expect("it held"))
        .sum();
    println!(
        "{runs} runs of a command in {} histories",
        seeds.end - seeds.start
    );
}

fn play(seed: u64, page: &World) -> usize {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..8 {
        dice.throw(2);
    }
    let world = page.beside();
    let builds: [&'static str; 3] = [page.oldest(), NEW, THIRD];
    let book = world.host.text(BOOK);
    let mut events = Vec::new();
    let mut runs = 0;
    for _ in 0..3 + dice.throw(6) {
        let event = dice.event();
        events.push(event.clone());
        world.host.restart();
        match event {
            // One that is not known to run, or that cannot start, stays as it is.
            Event::Stops => drop(world.host.run("hostmux", false)),
            Event::Starts => drop(world.host.run("hostmux", true)),
            Event::Crashes(build) => world.crash(build.map(|it| builds[it])),
            Event::IsSilent(build, questions) => {
                world.host.set_silent_for(builds[build], questions);
            }
            Event::AnotherForm => {
                let note = world.host.text(NOTE);
                if note.is_some_and(|it| it.contains("\"holds\":1")) {
                    had_another_form(&world.host);
                }
            }
            Event::Runs(command, fault, read) => {
                runs += 1;
                let shown = Shown::before(&world);
                if let Some((call, fault)) = fault {
                    world.host.set_fault(call, fault);
                }
                if let Some(read) = read {
                    world.host.set_silent_read(read);
                }
                let ran = match COMMANDS[command] {
                    ["without a network"] => world.go_on(),
                    ["1.0.0 takes over"] => world.take_over(builds[0]),
                    ["1.1.0 takes over"] => world.take_over(NEW),
                    ["1.2.0 takes over"] => world.take_over(THIRD),
                    args => world.again_with(args),
                };
                let when = format!("SEED={seed} {events:?}\n{}", ran.text());
                shown.is_what_was_done(&world, &ran, &when);
                if COMMANDS[command].contains(&"--dry-run") {
                    assert_eq!(world.host.calls(), [""; 0], "{when}");
                }
                assert_eq!(world.host.text(BOOK), book, "{when}");
                let runs = world.moment();
                if let (Coordinator::Runs(it), None) = (&runs.coordinator, world.host.text(NOTE)) {
                    assert_eq!(
                        *it, runs.version,
                        "nothing says that another one runs: {when}"
                    );
                }
                world.status_says_what_is_so(&when);
            }
        }
    }
    // Once nothing goes wrong any more, there is a way on.
    world.crash(None);
    for build in builds {
        world.host.set_silent_for(build, 0);
    }
    world.host.restart();
    let on = world.again_with(&["upgrade", "--yes", "--to", "1.2.0"]);
    let when = format!("SEED={seed} {events:?}\nat the end: {}", on.text());
    assert_eq!(world.version(), "1.2.0", "{when}");
    assert_ne!(on.exit, Exit::Failed, "{when}");
    assert_eq!(world.host.text(BOOK), book, "{when}");
    world.is_clean(&when);
    runs
}

/// Three upgrades, none of which came to its end. The first one had found the coordinator at
/// work, and the start is owed until it is made, whatever the notes in between are about.
#[test]
fn a_start_is_owed_through_every_upgrade_that_was_not_ended() {
    let world = World::set_up();
    world.cut_at("install ");
    world.host.run("hostmux", false).expect("it stops");
    world.host.restart();
    let to_third = &["upgrade", "--yes", "--to", "1.2.0"][..];
    let to_old = &["upgrade", "--yes", "--to", "1.0.0"][..];
    for (args, version) in [(to_third, "1.2.0"), (to_old, "1.0.0")] {
        // It is cut right after the program is there.
        let calls = ["write ", "install "];
        world.host.set_fault(calls.len() - 1, Fault::EndsAfter);
        let ran = world.again_with(args);
        assert!(world.host.calls()[1].starts_with(calls[1]));
        ran.says("so that one still owes it the start");
        world.host.restart();
        assert_eq!(world.version(), version);
        assert!(!world.is_active());
    }
    let shown = Shown::before(&world);
    let ran = world.again_with(to_old);
    shown.is_what_was_done(&world, &ran, &ran.text());
    ran.says("An upgrade to hostmux 1.0.0 was stopped on its way");
    ran.says("so that one still owes it the start");
    assert_eq!(world.in_use(), Some("1.0.0"), "{}", ran.text());
    world.is_clean("the start was made");
}

/// Another run ends its upgrade, or begins another one, before any one of the reads of a run. What
/// is done then is what was shown, by one note.
#[test]
fn a_note_that_changes_between_two_reads_is_not_gone_by() {
    let start = || {
        let world = World::set_up();
        world.cut_at("install ");
        world
    };
    let probe = start();
    probe.go_on();
    let reads = probe.host.reads();
    let page = World::set_up();
    for read in 0..reads {
        for is_ended in [false, true] {
            let world = page.beside();
            world.cut_at("install ");
            let there = world.host.text(NOTE).expect("a note");
            world.host.before_read(read, move |content| {
                let Some(Item::File(note)) = content.items.get_mut(NOTE) else {
                    return;
                };
                note.bytes = there.replace("1.0.0", "0.9.0").into_bytes();
                if is_ended {
                    content.items.remove(NOTE);
                    content.items.remove(BEFORE);
                }
            });
            let ran = world.go_on();
            let when = format!("{read}, {is_ended}: {}", ran.text());
            let calls = world.host.calls();
            let Some(first) = calls.first() else {
                continue;
            };
            // It had the lock by then, which keeps every other run out, or shows the new one.
            let shows = plans(&ran).join(" ");
            let has_changed = shows.contains("hostmux 0.9.0 is put back");
            let note = first.starts_with(&format!("write {NOTE}"));
            assert!(note, "{when} {calls:?}");
            assert!(
                has_changed == ran.text().contains("from hostmux 0.9.0"),
                "{when}"
            );
        }
    }
}

/// Going back over a cut upgrade, after a boot that started the coordinator with the new one, which
/// needs its time to answer. The note of the first one knows nothing of that boot.
#[test]
fn a_boot_into_the_new_one_is_not_forgotten_on_the_way_back() {
    let world = World::set_up();
    world.cut_at("install ");
    world.host.set_silent_for(NEW, usize::MAX);
    for is_up in [false, true] {
        world.host.run("hostmux", is_up).expect("a boot");
    }
    let to_old = &["upgrade", "--yes", "--to", "1.0.0"][..];
    world.host.restart();
    world.host.set_fault(1, Fault::EndsAfter);
    world.again_with(to_old);
    world.host.restart();
    world.host.set_silent_for(NEW, 0);
    assert_eq!((world.version(), world.in_use()), ("1.0.0", Some("1.1.0")));
    let shown = Shown::before(&world);
    let ran = world.again_with(to_old);
    shown.is_what_was_done(&world, &ran, &ran.text());
    ran.says("has the coordinator start again with hostmux 1.0.0");
    assert!(!ran.text().contains("owes the coordinator nothing"));
    assert_eq!(world.in_use(), Some("1.0.0"), "{}", ran.text());
}

/// The service's file is the new one's already, and the step that wrote it is done again. It ends
/// the coordinator and is undone, so the old one can come back after all, which the plan said.
#[test]
fn a_way_back_that_an_undone_step_gives_again_is_named_with_that() {
    let world = World::set_up();
    world.cut_at("write /etc/systemd/system/hostmux.service");
    world.crash(Some(NEW));
    let shown = Shown::before(&world);
    let ran = world.go_on();
    shown.is_what_was_done(&world, &ran, &ran.text());
    ran.says("If what is below is undone and that is as it was, hostmux 1.0.0 is put back");
    ran.says("hostmux 1.0.0 is back in place");
    assert_eq!(world.version(), "1.0.0");
}

/// Has the record in the form of an earlier version, which this one reads and never writes.
fn has_an_older_record(host: &SimulatedHost) {
    let record = host.text(FILE).expect("a record");
    let older = record.replacen("\"format\": 4", "\"format\": 3", 1);
    assert_ne!(record, older);
    host.put(FILE, &older);
    host.change(|content| {
        if let Some(Item::File(file)) = content.items.get_mut(FILE) {
            file.mode = 0o600;
        }
    });
}

/// The first step writes the record in this version's form, and that stays if the step is undone.
#[test]
fn a_record_in_an_older_form_is_named_as_what_can_be_in_the_way() {
    let world = World::set_up();
    has_an_older_record(&world.host);
    world.cut_at("reload Coordinator");
    world.crash(Some(NEW));
    let shown = Shown::before(&world);
    let ran = world.go_on();
    shown.is_what_was_done(&world, &ran, &ran.text());
    ran.says("hostmux 1.0.0 is put back, unless what is below was begun by then");
    ran.says("hostmux 1.0.0 was not put back: setup's record is not in the form");
    assert_eq!(world.version(), "1.1.0");
}

/// The version of the cut upgrade had the older form as well, and wrote its service's file. The
/// next one begins with that step, which writes the new form for good. That the step is undone then
/// gives the old one no way back, so the plan does not promise it.
#[test]
fn an_undone_step_is_no_way_back_from_a_record_in_an_older_form() {
    let world = World::set_up();
    world.cut_at("write /etc/systemd/system/hostmux.service");
    has_an_older_record(&world.host);
    let note = world.host.text(NOTE).expect("a note");
    let older = note.replacen("\"record\":4", "\"record\":3", 1);
    assert_ne!(note, older);
    put_as_it_was(&world.host, NOTE, &older);
    world.crash(Some(NEW));
    let shown = Shown::before(&world);
    let ran = world.go_on();
    shown.is_what_was_done(&world, &ran, &ran.text());
    ran.says("If it does not stay up, hostmux 1.1.0 stays in place");
    assert!(!ran.text().contains("If what is below is undone"));
    ran.says("hostmux 1.0.0 was not put back: setup's record is not in the form");
    assert_eq!(world.version(), "1.1.0");
}

/// Nothing is to be done, and the coordinator does not run. That is said, and is no failure of
/// the upgrade.
#[test]
fn an_upgrade_with_nothing_to_do_says_how_the_coordinator_is() {
    let world = World::set_up();
    let to_old = &["upgrade", "--yes", "--to", "1.0.0"][..];
    let ran = world.again_with(to_old);
    ran.says("At this moment the coordinator runs hostmux 1.0.0.");
    world.host.run("hostmux", false).expect("it stops");
    let ran = world.again_with(to_old);
    assert_eq!(ran.exit, Exit::Ok);
    ran.says("At this moment the coordinator does not run.");
    // Without a setup there is no coordinator to speak of.
    let ran = World::new(host()).again_with(to_old);
    assert_eq!(ran.exit, Exit::Ok);
    ran.says("That is the one that was asked for.");
    assert!(!ran.text().contains("At this moment"), "{}", ran.text());
}

/// What an unended upgrade owes cannot be done, and the run goes on to look for a release. So it
/// does not say yet that nothing was changed.
#[test]
fn a_run_that_goes_on_says_only_what_was_not_changed_so_far() {
    let page = World::set_up();
    let mut runs = 0;
    for read in 0.. {
        let world = page.beside();
        world.cut_at("install ");
        let shown = Shown::before(&world);
        world.host.set_silent_read(read);
        let ran = world.again_with(UPGRADE);
        if world.host.reads() <= read {
            break;
        }
        if ran.text().contains("so it is left as it is") {
            shown.is_what_was_done(&world, &ran, &ran.text());
            assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
            ran.says("Nothing was changed so far.");
            ran.says("It is the newest release.");
            runs += 1;
        }
    }
    assert!(runs > 0, "one of the reads is what the start rests on");
}

/// The machine for a page: the program of a release is run apart, with the person at the page.
struct ForAPage<'a> {
    world: &'a SimulatedHost,
    new: &'a Kit,
}

struct Says<'a, 'b>(&'a RefCell<&'b mut (dyn FnMut(&str) + 'b)>);

impl io::Write for Says<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (self.0.borrow_mut())(&String::from_utf8_lossy(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The new program's own person, who has to be told that they are relayed.
struct Relayed<'a>(&'a mut dyn FnMut() -> Option<String>, bool);

impl Person for Relayed<'_> {
    fn is_there(&self) -> bool {
        self.1
    }

    fn is_relayed(&mut self) {
        self.1 = true;
    }

    fn ask(&mut self) -> io::Result<Option<String>> {
        Ok((self.0)())
    }

    fn ask_unseen(&mut self) -> io::Result<Option<String>> {
        Ok(None)
    }
}

impl Hosts for ForAPage<'_> {
    fn look(&self) -> Box<dyn Look> {
        Box::new(self.world.clone())
    }

    fn act(&self) -> Option<Box<dyn Act>> {
        Some(Box::new(self.world.clone()))
    }

    fn run(&self, _: &[u8], _: &[String]) -> io::Result<Option<i32>> {
        panic!("nobody is at the terminal")
    }

    fn run_apart(
        &self,
        program: &[u8],
        args: &[String],
        says: &mut dyn FnMut(&str),
        asks: &mut dyn FnMut() -> Option<String>,
    ) -> io::Result<Option<i32>> {
        assert_eq!(program, BYTES);
        let host = self.world.as_build(NEW);
        let says = RefCell::new(says);
        let hosts = ForAPage {
            world: &host,
            new: self.new,
        };
        let args: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
        let mut session = Session {
            out: &mut Says(&says),
            err: &mut Says(&says),
            person: &mut Relayed(asks, false),
            hosts: &hosts,
            clock: None,
        };
        let exit = hostmux::setup::upgrade(&args, self.new, &mut session)?;
        Ok(Some(i32::from(exit.code())))
    }
}

/// From the page, the new program asks through the old one: it shows its own plan, and it takes
/// the place only after a typed yes to that.
#[test]
fn an_upgrade_from_the_page_asks_with_the_new_programs_plan() {
    for is_yes in [false, true] {
        let world = World::new(host());
        let (old, new) = (world.old_kit(), world.kit("1.1.0"));
        let hosts = ForAPage {
            world: &world.host,
            new: &new,
        };
        let before = world.host.content();
        let talk = Talk::new(Action::Upgrade(None), "once");
        let clock = ManualClock::default();
        thread::scope(|scope| {
            let person = thread::Builder::new().spawn_scoped(scope, || {
                talk.settles(Duration::from_secs(30));
                let shown = talk.shown();
                let question = shown.question.expect("a question");
                assert_eq!(question.kind, Kind::Yes);
                let said: Vec<&str> = shown.said.iter().map(|it| it.text.as_str()).collect();
                assert!(said.join(" ").contains("1.1.0"), "{said:?}");
                match is_yes {
                    true => talk.answer(&question.digest, "yes").expect("it is taken"),
                    false => assert!(talk.leave()),
                }
            });
            talk.go(&old, &hosts, Some(&clock), &|| false);
            person.expect("a thread").join().expect("a person");
        });
        let shown = talk.shown();
        if is_yes {
            assert_eq!(shown.end, Some(Exit::Ok), "{:?}", shown.said);
            assert_eq!(world.host.build_at(PROGRAM).as_deref(), Some(NEW));
        } else {
            assert_ne!(shown.end, Some(Exit::Ok));
            support::assert_same(&before, &world.host.content(), "without a yes");
        }
    }
}
