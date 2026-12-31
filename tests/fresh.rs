//! Setup on a simulated machine that is fresh: without NVIDIA's driver, Docker or NVIDIA's
//! container toolkit, and with a made-up marketplace that has an installer of its own.

#[path = "support/fresh.rs"]
mod fresh;
#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;

use std::sync::Arc;

use fresh::*;
use hostmux::Exit;
use hostmux::clock::{Clock, ManualClock};
use hostmux::digest::sha256;
use hostmux::engine::change::Change;
use hostmux::engine::packages::{Packages, What};
use hostmux::engine::record::{FILE, State};
use hostmux::engine::simulated::{Apt, Content, Fault, Item, SimulatedHost, ended, finish};
use hostmux::recipe::Kit;
use page::{Page, consent};
use serde_json::Value;
use support::{
    ANSWERS, FAULTS, Run, SETUP, Typist, UNINSTALL, apart_from_record, assert_same, record, run,
    run_as, run_at,
};

const WORK: &str = "/var/lib/hostmux-setup/work";

/// No secret is on the machine but Alpha's own key's file, nor in what was printed.
#[track_caller]
fn keeps_secrets(host: &SimulatedHost, run: &Run) {
    for secret in [BETAS_KEY, support::KEY] {
        assert!(!run.text().contains(secret), "{}", run.text());
        for (path, item) in &host.content().items {
            let Item::File(file) = item else { continue };
            let is_own = path == support::KEY_FILE;
            let text = String::from_utf8_lossy(&file.bytes);
            assert!(is_own || !text.contains(secret), "{path}");
        }
    }
}

/// What `sudo dpkg --configure -a` does, which the host is told to run.
fn configure(host: &SimulatedHost) {
    host.change(|content| {
        for package in content.packages.values_mut() {
            package.is_whole = true;
        }
        for what in [What::Driver, What::Docker, What::Toolkit] {
            finish(content, what);
        }
    });
}

fn state_of(host: &SimulatedHost, step: &str) -> Option<State> {
    let record = record(host);
    let row = record.changes.iter().find(|row| row.step == step);
    row.map(|row| row.state)
}

#[test]
fn a_fresh_machine_is_set_up_in_parts_with_a_restart_between() {
    let (host, kit) = (fresh(), kit());
    host.put("/answers", &with_beta());
    let shown = run(&host, &kit, &["check", "--answers", "/answers"]);
    assert_eq!(shown.exit, Exit::Ok, "{}", shown.text());
    shown.says("This machine: 2 of NVIDIA's GPUs on its PCI bus");
    assert_eq!(host.calls(), [""; 0]);

    let first = run(&host, &kit, SETUP);
    assert_eq!(first.exit, Exit::Attention, "{}", first.text());
    first.says("START THIS MACHINE AGAIN now");
    first.says("`hostmux uninstall` does not remove it");
    keeps_secrets(&host, &first);
    let steps: Vec<String> = record(&host)
        .changes
        .iter()
        .map(|it| it.step.clone())
        .collect();
    assert_eq!(
        steps,
        ["install-driver", "install-docker", "install-toolkit"]
    );
    let calls = host.calls();
    let is_reboot = |call: &String| call.contains("reboot") || call.contains("shutdown");
    assert!(!calls.iter().any(is_reboot), "{calls:?}");
    // Each command of the plan was run, word for word but for the versions.
    let plan = shown.text();
    for row in &record(&host).changes {
        let Change::Packages(packages) = &row.change else {
            panic!("{row:?}");
        };
        for shown in &packages.runs {
            assert!(plan.contains(&format!("`{shown}`")), "{shown}");
            let bare = shown.replace("<version>", "9.1");
            assert!(calls.contains(&bare), "{bare}: {calls:?}");
        }
        let source = host.text(&packages.source_file).expect("the source");
        assert_eq!(source, format!("{}\n", packages.source));
        let Some(Item::File(key)) = host.content().items.get(&packages.key_file).cloned() else {
            panic!("no key");
        };
        assert_eq!(
            (key.bytes.as_slice(), key.mode),
            (packages.what.key().0, 0o644)
        );
    }
    assert!(!host.content().items.contains_key(WORK));

    // Without a restart it stops there, changes nothing and says why.
    host.restart();
    let early = run(&host, &kit, SETUP);
    assert_eq!(early.exit, Exit::Attention);
    early.says("the machine does not use it yet. Start the machine again");
    assert_eq!(host.calls(), [""; 0]);
    run(&host, &kit, &["status"]).says("`hostmux setup` goes on with it");

    host.reboot();
    let second = run(&host, &kit, SETUP);
    assert_eq!(second.exit, Exit::Attention, "{}", second.text());
    second.says("This part of setup is done. Run `hostmux setup` again");
    second.says("with 29 bytes and the SHA-256");
    assert!(!second.text().contains("Install Docker"), "it is there");
    keeps_secrets(&host, &second);
    assert_eq!(host.ran(), ["install", BETAS_KEY, "--ports", "40000-40200"]);
    assert!(!host.content().items.contains_key(WORK));

    host.reboot();
    let last = run(&host, &kit, SETUP);
    assert_eq!(last.exit, Exit::Ok, "{}", last.text());
    last.says("It does not remove what setup installed");
    keeps_secrets(&host, &last);
    let rows = record(&host).changes;
    assert!(rows.iter().all(|row| row.state == State::Done));
    host.restart();
    run(&host, &kit, SETUP).says("Nothing is missing");
    assert_eq!(host.calls(), [""; 0]);

    // What was installed stays, and the host is told how it goes.
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    undone.says("sudo apt-get purge nvidia-open");
    undone.says("sudo apt-get purge docker-ce");
    undone.says("only Beta takes it away");
    let left = host.content();
    assert!(left.packages.contains_key("docker-ce") && left.commands.contains("nvidia-smi"));
    assert!(record(&host).is_empty());
}

/// Whatever goes wrong with whichever call of a part, the next runs finish.
#[test]
fn a_part_that_goes_wrong_anywhere_can_be_continued() {
    let kit = kit();
    let prepared = |is_second: bool| {
        let host = fresh();
        host.put("/answers", &with_beta());
        if is_second {
            assert_eq!(run(&host, &kit, SETUP).exit, Exit::Attention);
            host.reboot();
        }
        host
    };
    let finishes = |host: &SimulatedHost, when: &str| {
        for _ in 0..5 {
            host.reboot();
            // What the host is told to run.
            configure(host);
            let run = run(host, &kit, SETUP);
            keeps_secrets(host, &run);
            match run.exit {
                Exit::Ok => return,
                exit => assert_eq!(exit, Exit::Attention, "{when}: {}", run.text()),
            }
        }
        panic!("{when}: it does not end");
    };
    for is_second in [false, true] {
        let clean = prepared(is_second);
        clean.restart();
        assert_eq!(run(&clean, &kit, SETUP).exit, Exit::Attention);
        let calls = clean.calls();
        assert!(calls.len() > 6, "{calls:?}");
        finishes(&clean, "clean");
        let after = apart_from_record(&clean);
        for (call, name) in calls.iter().enumerate() {
            for fault in FAULTS {
                let when = format!("{fault:?} at {call}, {name}, second: {is_second}");
                let host = prepared(is_second);
                let before = apart_from_record(&host);
                host.restart();
                host.set_fault(call, fault);
                let stopped = run(&host, &kit, SETUP);
                // What could not be cleared away is no failure: the next run does it.
                let is_harmless = name == "clear the work" && !host.has_ended();
                assert!(
                    stopped.exit == Exit::Failed || is_harmless,
                    "{when}: {}",
                    stopped.text()
                );
                keeps_secrets(&host, &stopped);
                if stopped
                    .text()
                    .contains("Nothing is left changed on this machine")
                {
                    let mut now = apart_from_record(&host);
                    now.items.remove(WORK);
                    assert_same(&now, &before, &when);
                }
                // Whatever was begun is on record.
                let content = host.content();
                for (step, package) in [
                    ("install-driver", "nvidia-open"),
                    ("install-docker", "docker-ce"),
                    ("install-toolkit", "nvidia-container-toolkit"),
                ] {
                    host.restart();
                    let is_there = content.packages.contains_key(package);
                    assert!(
                        !is_there || state_of(&host, step).is_some(),
                        "{when}: {step}"
                    );
                }
                finishes(&host, &when);
                assert_same(&apart_from_record(&host), &after, &when);
                let rows = record(&host).changes;
                assert!(
                    rows.iter().all(|row| row.state == State::Done),
                    "{when}: {rows:?}"
                );
            }
        }
    }
}

/// Something is in the way of installing, which is said, and nothing is changed.
#[test]
fn what_is_in_the_way_of_an_installation_is_said() {
    type Prepares = fn(&SimulatedHost);
    type Case<'a> = (&'a str, &'a dyn Fn(&SimulatedHost), Exit, &'a str);
    let half = |host: &SimulatedHost| {
        host.change(|content| {
            let package = content.packages.get_mut("wget").expect("wget");
            package.is_whole = false;
        });
    };
    let add = |host: &SimulatedHost, name: &str| {
        host.change(|content| {
            let package = content.packages["wget"].clone();
            content.packages.insert(name.to_owned(), package);
        });
    };
    let directory = |host: &SimulatedHost, path: &str, mode| {
        host.change(|content| {
            let directory = Item::Directory(mode, 0, 0);
            content.items.insert(path.to_owned(), directory);
        });
    };
    let bridge: Prepares = |host| host.put_gpu("0000:03:00.0", "0x22a3", "0x068000");
    let cases: &[Case<'_>] = &[
        (
            "Debian",
            &|host| host.put("/usr/lib/os-release", "ID=debian\nVERSION_ID=\"12\"\n"),
            Exit::Attention,
            "hostmux needs Ubuntu 22.04 or 24.04",
        ),
        (
            "a newer Ubuntu",
            &|host| host.put("/usr/lib/os-release", "ID=ubuntu\nVERSION_ID=\"26.04\"\n"),
            Exit::Attention,
            "hostmux needs Ubuntu 22.04 or 24.04",
        ),
        (
            "no GPU",
            &|host| {
                host.put_gpu("0000:01:00.0", "0x1533", "0x020000");
                host.put_gpu("0000:02:00.0", "0x1533", "0x020000");
            },
            Exit::Attention,
            "no GPU of NVIDIA's on its PCI bus",
        ),
        (
            "an old GPU",
            &|host| host.put_gpu("0000:02:00.0", "0x1b06", "0x030000"),
            Exit::Attention,
            "older than NVIDIA's open kernel modules support",
        ),
        (
            "NVSwitch",
            &bridge,
            Exit::Attention,
            "NVIDIA's Fabric Manager",
        ),
        (
            "Secure Boot",
            &|host| {
                let path =
                    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
                host.put(path, "\u{6}\0\0\0\u{1}");
            },
            Exit::Attention,
            "Secure Boot is on",
        ),
        (
            "a part of a driver",
            &|host| add(host, "nvidia-dkms-550"),
            Exit::Attention,
            "the package nvidia-dkms-550, and there is no `nvidia-smi`",
        ),
        (
            "Ubuntu's Docker without its command",
            &|host| add(host, "docker.io"),
            Exit::Attention,
            "packages that Docker's own would replace are installed: docker.io",
        ),
        (
            "Docker as a snap",
            &|host| directory(host, "/snap/docker", 0o755),
            Exit::Attention,
            "Docker is installed as a snap",
        ),
        (
            "a package that is half there",
            &half,
            Exit::Attention,
            "`sudo dpkg --configure -a`",
        ),
        (
            "a source in another form",
            &|host| {
                let text = "Types: deb\nURIs: https://download.docker.com/linux/ubuntu\n";
                host.put("/etc/apt/sources.list.d/docker.sources", text);
            },
            Exit::Attention,
            "/etc/apt/sources.list.d/docker.sources names the package source of Docker already",
        ),
        (
            "another key in its place",
            &|host| host.put("/etc/apt/keyrings/docker.asc", "somebody's"),
            Exit::Attention,
            "/etc/apt/keyrings/docker.asc is there already",
        ),
        (
            "a directory of apt's that others can write",
            &|host| directory(host, "/etc/apt/sources.list.d", 0o777),
            Exit::Attention,
            "others than root can change /etc/apt/sources.list.d",
        ),
        (
            "a setting of apt's that others can write",
            &|host| {
                directory(host, "/etc/apt/apt.conf.d", 0o755);
                host.put("/etc/apt/apt.conf.d/99own", "// nothing yet");
                host.change(|content| {
                    let file = content.items.get_mut("/etc/apt/apt.conf.d/99own");
                    let Some(Item::File(file)) = file else {
                        panic!("no file");
                    };
                    file.mode = 0o664;
                });
            },
            Exit::Attention,
            "others than root can change /etc/apt/apt.conf.d/99own",
        ),
        (
            "a setting of apt's that is a link",
            &|host| {
                directory(host, "/etc/apt/apt.conf.d", 0o755);
                host.change(|content| {
                    let path = "/etc/apt/apt.conf.d/99own".to_owned();
                    content.items.insert(path, Item::Link);
                });
            },
            Exit::Attention,
            "/etc/apt/apt.conf.d/99own is a link or another special file",
        ),
        (
            "a list of sources that is a link",
            &|host| {
                host.change(|content| {
                    let path = "/etc/apt/sources.list".to_owned();
                    content.items.insert(path, Item::Link);
                });
            },
            Exit::Attention,
            "/etc/apt/sources.list is a link or another special file",
        ),
        (
            "another processor",
            &|host| host.set_processor("aarch64"),
            Exit::Attention,
            "hostmux installs NVIDIA's driver on x86-64 only, and this machine is aarch64",
        ),
        (
            "a small disk",
            &|host| host.set_free_space(3 << 30),
            Exit::Attention,
            "there are 3072 MB free in /usr",
        ),
        (
            "dpkg does not answer",
            &|host| host.break_down("dpkg-query"),
            Exit::Failed,
            "dpkg-query does not answer",
        ),
        (
            "no yes to one of them",
            &|host| {
                let answers = host.text("/answers").expect("the answers");
                host.put("/answers", &answers.replace("install-docker, ", ""));
            },
            Exit::Attention,
            "The answers file does not say yes to these steps: Step install-docker",
        ),
    ];
    let kit = kit();
    for (what, prepare, exit, says) in cases {
        let host = fresh();
        prepare(&host);
        host.restart();
        let before = host.content();
        for args in [SETUP, &["check", "--answers", "/answers"][..]] {
            let run = run(&host, &kit, args);
            assert_eq!(run.exit, *exit, "{what}: {}", run.text());
            run.says(says);
        }
        assert_same(&host.content(), &before, what);
        assert_eq!(host.calls(), [""; 0], "{what}");
    }
}

/// apt does not do what it was asked for. What it did is known, and is taken back if it is none
/// of the packages.
#[test]
fn an_apt_that_fails_leaves_what_the_record_says() {
    let bad = |apt: Apt, says: &str, installs: bool| {
        let (host, kit) = (fresh(), kit());
        host.set_apt(apt);
        let before = host.content();
        let failed = run(&host, &kit, SETUP);
        assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
        failed.says(says);
        if installs {
            failed.says("NVIDIA's driver and its package source, perhaps half done");
            assert_eq!(state_of(&host, "install-driver"), Some(State::Started));
        } else {
            failed.says("What it had done of that step was undone");
            failed.says("Nothing is left changed on this machine");
            assert_same(&host.content(), &before, says);
        }
        (host, kit)
    };
    let of = Apt::default;
    bad(
        Apt {
            bad_lists: true,
            ..of()
        },
        "or it is not signed with the key EB693B3035CD5710E231E123A4B469963BF863CC",
        false,
    );
    bad(
        Apt {
            bad_ubuntu: true,
            ..of()
        },
        "Failed to fetch",
        false,
    );
    bad(
        Apt {
            is_empty: true,
            ..of()
        },
        "has no package nvidia-open",
        false,
    );
    bad(
        Apt {
            refuses: true,
            ..of()
        },
        "enough free space",
        false,
    );
    let would = "Inst libc6 [2.39-1] (2.39-2 Ubuntu:24.04 [amd64])".to_owned();
    bad(
        Apt { would, ..of() },
        "apt would remove, replace or upgrade what is there: libc6",
        false,
    );
    let would = "Remv containerd [1.7]".to_owned();
    bad(Apt { would, ..of() }, "what is there: containerd", false);
    bad(
        Apt {
            is_endless: true,
            ..of()
        },
        "apt said more than hostmux reads when it was asked which versions there are",
        false,
    );
    bad(
        Apt {
            is_plan_endless: true,
            ..of()
        },
        "apt said more than hostmux reads when it was asked what it would do",
        false,
    );
    bad(
        Apt { lies: true, ..of() },
        "apt said that all went well, and dpkg does not show the packages",
        false,
    );
    let (host, kit) = bad(
        Apt {
            stops_early: true,
            ..of()
        },
        "Sub-process /usr/bin/dpkg returned an error code",
        true,
    );
    // The driver is in use, and the package that was named is not there: it goes on.
    host.set_apt(of());
    host.reboot();
    let rest = run(&host, &kit, SETUP);
    assert_eq!(rest.exit, Exit::Attention, "{}", rest.text());
    rest.says("START THIS MACHINE AGAIN");
    assert_eq!(state_of(&host, "install-driver"), Some(State::Done));
    // The headers are there, and the driver only in part.
    let (host, kit) = bad(
        Apt {
            fails_after: Some(1),
            ..of()
        },
        "Sub-process /usr/bin/dpkg returned an error code",
        true,
    );
    host.set_apt(of());
    host.reboot();
    let blocked = run(&host, &kit, SETUP);
    assert_eq!(blocked.exit, Exit::Attention);
    blocked.says("the package nvidia-open is installed only in part");
    configure(&host);
    let rest = run(&host, &kit, SETUP);
    assert_eq!(rest.exit, Exit::Attention, "{}", rest.text());
    assert_eq!(state_of(&host, "install-driver"), Some(State::Done));
    assert_eq!(state_of(&host, "install-docker"), Some(State::Done));
}

/// Another package manager has the lock: it is waited for, and not for ever.
#[test]
fn a_locked_apt_is_waited_for() {
    let kit = kit();
    for (calls, exit, minutes) in [(3, Exit::Attention, 0), (1000, Exit::Failed, 4)] {
        let (host, clock) = (fresh(), ManualClock::default());
        host.set_apt(Apt {
            locked_for: calls,
            ..Apt::default()
        });
        let run = run_at(&clock, &host, &kit, SETUP, Typist::default(), true);
        assert_eq!(run.exit, exit, "{}", run.text());
        assert!(clock.elapsed().as_secs() >= 30.max(minutes * 60));
        assert!(clock.elapsed().as_secs() < 600);
        if exit == Exit::Failed {
            run.says("another package manager has been at work for 5 minutes");
            run.says("process 77 (unattended-upgr)");
            run.says("Nothing is left changed on this machine");
        }
    }
}

/// Only what is missing is installed, and nothing that is there is touched.
#[test]
fn a_machine_that_has_some_of_it_gets_the_rest() {
    let kit = kit();
    let ready = SimulatedHost::ready();
    ready.put("/answers", &format!("{ANSWERS}{YES_TO_ALL}"));
    ready.set_variable("ALPHA_KEY", support::KEY);
    ready.change(|content| {
        content.items.remove("/usr/bin/nvidia-container-runtime");
    });
    let part = run(&ready, &kit, SETUP);
    assert_eq!(part.exit, Exit::Attention, "{}", part.text());
    assert!(!part.text().contains("START THIS MACHINE AGAIN"));
    let steps: Vec<String> = record(&ready)
        .changes
        .iter()
        .map(|it| it.step.clone())
        .collect();
    assert_eq!(steps, ["install-toolkit"]);
    let done = run(&ready, &kit, SETUP);
    assert_eq!(done.exit, Exit::Ok, "{}", done.text());

    // A marketplace whose installer brings Docker gets no other one beside it.
    let host = fresh();
    host.put("/answers", &with_beta());
    let brings = kit_of(Beta {
        program: PROGRAM,
        brings_docker: true,
    });
    let first = run(&host, &brings, SETUP);
    assert_eq!(first.exit, Exit::Attention, "{}", first.text());
    let steps: Vec<String> = record(&host)
        .changes
        .iter()
        .map(|it| it.step.clone())
        .collect();
    assert_eq!(steps, ["install-driver"]);

    // Who chooses nobody gets no toolkit without Docker.
    let host = SimulatedHost::ready();
    host.put("/answers", "format: 1\nmarketplaces: {}\n");
    host.change(|content| {
        content.items.remove("/usr/bin/nvidia-container-runtime");
    });
    let run = run(&host, &kit, &["check", "--answers", "/answers"]);
    assert!(!run.text().contains("Install NVIDIA's container toolkit"));
}

/// An installer that does not do its work. What it left is on record, its output is shown
/// without what may be a secret, and nothing is said to be undone.
#[test]
fn an_installer_that_fails_is_told_and_offered_again() {
    type Ends = hostmux::machine::long::Ended;
    type Case<'a> = (fn(&str) -> Ends, &'a str);
    let plays = |ends: fn(&str) -> Ends| {
        move |content: &mut Content, args: &[String]| {
            let directory = Item::Directory(0o755, 0, 0);
            content.items.insert(BETA.to_owned(), directory);
            ends(&args[1])
        }
    };
    let cases: [Case<'_>; 5] = [
        (
            |key| {
                ended(
                    3,
                    &format!("asking with {key}\ntoken 0123456789abcdef0123456789ab"),
                )
            },
            "Beta's installer ended with status 3. The last that it said: asking with (hidden) / \
             token (hidden)",
        ),
        (
            |_| ended(0, "done"),
            "did: /var/lib/beta/number is not there. So it does not count as done",
        ),
        (
            |_| Ends {
                is_stopped: true,
                status: None,
                ..ended(0, "")
            },
            "was stopped, because it took longer than 5 minutes",
        ),
        (
            |_| Ends {
                status: None,
                ..ended(0, "")
            },
            "was ended by a signal",
        ),
        (
            |_| Ends {
                has_left: true,
                ..ended(1, "")
            },
            "Something that it started still runs",
        ),
    ];
    let kit = kit();
    for (ends, says) in cases {
        let host = fresh();
        host.put("/answers", &with_beta());
        run(&host, &kit, SETUP);
        host.reboot();
        host.set_installer(Arc::new(plays(ends)));
        let failed = run(&host, &kit, SETUP);
        assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
        failed.says(says);
        failed.says("the software of Beta, perhaps half done: only Beta takes it away");
        keeps_secrets(&host, &failed);
        assert!(!host.content().items.contains_key(WORK));
        assert_eq!(state_of(&host, "install-beta"), Some(State::Started));
        // Its directory is there, and does not count as its work.
        host.set_installer(Arc::new(plays_well));
        let again = run(&host, &kit, SETUP);
        assert_eq!(again.exit, Exit::Attention, "{}", again.text());
        assert_eq!(state_of(&host, "install-beta"), Some(State::Done));
    }
}

/// An installer is not run if it is another one than in the plan, if its command is not one, or
/// while somebody has a GPU.
#[test]
fn an_installer_that_may_not_run_does_not() {
    let prepared = || {
        let host = fresh();
        host.put("/answers", &with_beta());
        run(&host, &kit(), SETUP);
        host.reboot();
        host
    };
    let other = kit_of(Beta {
        program: b"#!/bin/sh\nanother",
        brings_docker: false,
    });
    let refuse = |host: &SimulatedHost, kit: &Kit, exit, says: &str| {
        let refused = run(host, kit, SETUP);
        assert_eq!(refused.exit, exit, "{}", refused.text());
        refused.says(says);
        assert_eq!(host.ran(), [""; 0]);
        assert_eq!(state_of(host, "install-beta"), None);
        keeps_secrets(host, &refused);
    };
    let says = "is another one now than in the plan, so it was not run";
    refuse(&prepared(), &other, Exit::Failed, says);

    let host = prepared();
    host.set_variable("BETA_COMMAND", &format!("{BETAS_KEY}; id"));
    refuse(&host, &kit(), Exit::Attention, "this is not Beta's command");

    let host = prepared();
    support::hold(&host);
    refuse(
        &host,
        &kit(),
        Exit::Failed,
        "this could end a renter's containers",
    );
}

/// What an earlier run started and that goes on is waited for by the host, and is never run
/// beside another one.
#[test]
fn an_installer_that_still_runs_is_not_run_again() {
    let kit = kit();
    let host = fresh();
    host.change(|content| {
        for path in ["/var/lib/hostmux-setup", WORK] {
            let directory = Item::Directory(0o700, 0, 0);
            content.items.insert(path.to_owned(), directory);
        }
    });
    host.put(&format!("{WORK}/running"), "4242 777\n");
    let mut stat = "4242 (a) b) S".to_owned();
    (4..=21).for_each(|field| stat.push_str(&format!(" {field}")));
    host.put("/proc/4242/stat", &format!("{stat} 777 0 0\n"));
    let blocked = run(&host, &kit, SETUP);
    assert_eq!(blocked.exit, Exit::Attention, "{}", blocked.text());
    blocked.says("still runs, as process 4242");
    assert_eq!(host.calls(), [""; 0]);

    // Another process has its number since.
    host.put("/proc/4242/stat", &format!("{stat} 778 0 0\n"));
    let first = run(&host, &kit, SETUP);
    assert_eq!(first.exit, Exit::Attention, "{}", first.text());
    first.says("START THIS MACHINE AGAIN");
}

/// Once some of what is there was installed and some is hostmux's own, a failure says which of it
/// an uninstall undoes.
#[test]
fn a_failure_after_an_installation_says_what_an_uninstall_undoes() {
    let (host, kit) = (fresh(), kit());
    run(&host, &kit, SETUP);
    host.reboot();
    host.set_crashes(true);
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    failed.says(
        "Run `hostmux setup` again to go on. `hostmux uninstall` undoes hostmux's own changes. \
         What was installed stays, and it says how you remove that.",
    );
    assert!(!failed.text().contains("undo it all"));
}

/// While an installer goes on that an earlier setup started, nothing is taken away under it.
#[test]
fn an_uninstall_waits_for_an_installer_that_still_runs() {
    let (host, kit) = (fresh(), kit());
    host.set_fault(9, Fault::EndsBefore);
    run(&host, &kit, SETUP);
    host.restart();
    let before = record(&host);
    assert!(!before.is_empty());
    host.put(&format!("{WORK}/running"), "4242 777\n");
    let mut stat = "4242 (apt-get) S".to_owned();
    (4..=21).for_each(|field| stat.push_str(&format!(" {field}")));
    host.put("/proc/4242/stat", &format!("{stat} 777 0 0\n"));
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("still runs, as process 4242");
    assert!(record(&host) == before);
    assert!(host.content().items.contains_key(WORK));
}

/// Most GPUs of a server are 3D controllers and no VGA ones.
#[test]
fn a_gpu_without_a_screen_is_a_gpu() {
    let host = fresh();
    host.put_gpu("0000:01:00.0", "0x2684", "0x030200");
    host.put_gpu("0000:02:00.0", "0x2684", "0x030200");
    let shown = run(&host, &kit(), &["check", "--answers", "/answers"]);
    assert_eq!(shown.exit, Exit::Ok, "{}", shown.text());
    shown.says("This machine: 2 of NVIDIA's GPUs on its PCI bus");
    shown.says("Install NVIDIA's driver");
}

/// A key that another source names is that source's, also if it is a link of root's.
#[test]
fn a_link_among_the_keys_of_other_sources_is_in_nobodys_way() {
    let host = fresh();
    host.change(|content| {
        let path = "/usr/share/keyrings/other.gpg".to_owned();
        content.items.insert(path, Item::Link);
    });
    let done = run(&host, &kit(), SETUP);
    done.says("START THIS MACHINE AGAIN");
    // One that is not root's is somebody else's to change.
    let host = fresh();
    host.change(|content| {
        let path = "/usr/share/keyrings/other.gpg".to_owned();
        content.items.insert(path, Item::LinkOf(1000));
    });
    let stopped = run(&host, &kit(), SETUP);
    assert_eq!(stopped.exit, Exit::Attention);
    stopped.says("others than root can change /usr/share/keyrings/other.gpg");
}

/// At a terminal each step that installs has a question of its own, and a no ends it.
#[test]
fn each_installation_is_asked_for_by_itself() {
    let kit = kit();
    let typed = |host: &SimulatedHost, lines: &[&str]| {
        let person = Typist {
            is_there: true,
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            unseen: [COMMAND.to_owned()].into(),
            meanwhile: None,
        };
        let run = run_as(host, &kit, &["setup"], person, true);
        keeps_secrets(host, &run);
        run
    };
    let host = fresh();
    let before = host.content();
    for (lines, step) in [
        (&["alpha", "no"][..], "install-driver"),
        (&["alpha", "yes", "y"], "install-docker"),
        (&["alpha", "yes", "yes", ""], "install-toolkit"),
        (&["alpha", "yes", "yes", "yes", "no"], "the plan"),
    ] {
        let refused = typed(&host, lines);
        assert_eq!(refused.exit, Exit::Attention);
        refused.says(&format!("there was no yes to {step}"));
        assert_same(&host.content(), &before, step);
    }
    // No question about a price, a listing or a priority before there is a driver.
    let first = typed(&host, &["alpha beta", "yes", "yes", "yes", "yes"]);
    first.says("START THIS MACHINE AGAIN");
    host.reboot();
    // Beta's ports, its risk, its step and the plan.
    let second = typed(
        &host,
        &["alpha beta", "1-2", "40000-40200", "yes", "yes", "yes"],
    );
    assert_eq!(second.exit, Exit::Attention, "{}", second.text());
    second.says("Which ports for Beta?");
    second.says("Risk beta-disks (Beta)");
    assert!(!second.text().contains("alpha-reliability (Alpha)"));
    second.says("This part of setup is done");
    assert_eq!(host.ran()[1], BETAS_KEY);
}

/// The document for a program names each step that installs, and whether the answers accept it.
#[test]
fn the_document_names_what_is_installed() {
    let kit = kit();
    let host = fresh();
    let answers = host.text("/answers").expect("the answers");
    host.put("/answers", &answers.replace("install-docker, ", ""));
    let read = |args: &[&str]| -> (Exit, Value) {
        let run = run(&host, &kit, args);
        (run.exit, serde_json::from_str(&run.out).expect("JSON"))
    };
    let args = ["setup", "--answers", "/answers", "--dry-run", "--json"];
    let (exit, open) = read(&args);
    assert_eq!(
        (exit, &open["status"]),
        (Exit::Attention, &"needs_attention".into())
    );
    let installs = serde_json::json!([
        { "id": "install-driver", "accepted": true },
        { "id": "install-docker", "accepted": false },
        { "id": "install-toolkit", "accepted": true },
    ]);
    assert_eq!(open["installs"], installs);
    let steps = open["steps"].as_array().expect("steps");
    let driver = steps.iter().find(|step| step["id"] == "install-driver");
    let driver = driver.expect("the step");
    assert!(
        driver
            .to_string()
            .contains("EB693B3035CD5710E231E123A4B469963BF863CC")
    );
    host.put("/answers", &answers);
    let (exit, all) = read(&args);
    assert_eq!(exit, Exit::Ok);
    assert_eq!(
        all["digest"], open["digest"],
        "what is accepted is in no digest"
    );
    // It is what `--plan` takes.
    let digest = all["digest"].as_str().expect("a digest");
    let done = run(
        &host,
        &kit,
        &["setup", "--answers", "/answers", "--yes", "--plan", digest],
    );
    done.says("START THIS MACHINE AGAIN");
}

/// An uninstall between two parts takes away what is hostmux's own, and says what stays.
#[test]
fn an_uninstall_between_two_parts_says_what_stays() {
    let (host, kit) = (fresh(), kit());
    host.set_fault(9, Fault::EndsBefore);
    run(&host, &kit, SETUP);
    host.restart();
    assert!(host.content().items.contains_key(WORK));
    run(&host, &kit, SETUP);
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    undone.says("NVIDIA's driver and its package source, which cannot be undone");
    assert!(!host.content().items.contains_key(FILE));
    assert!(!host.content().items.contains_key(WORK));
}

/// The keys are the publishers' own, as they were read on the day that this was written, and
/// each source is trusted with one of them alone.
#[test]
fn each_source_has_its_publishers_key_alone() {
    for (what, digest, armoured) in [
        (
            What::Driver,
            "25100d6f2eccaee7d6719a70e3c0c6145064aa9edc2c32148f693ac4c524a376",
            false,
        ),
        (
            What::Docker,
            "1500c1f56fa9e26b9b8f42452a553675796ade0807cdce11975eb98170b3a570",
            true,
        ),
        (
            What::Toolkit,
            "c880576d6cf75a48e5027a871bac70fd0421ab07d2b55f30877b21f1c87959c9",
            true,
        ),
    ] {
        assert_eq!(sha256(what.key().0), digest, "{what:?}");
        for release in ["22.04", "24.04"] {
            let packages = Packages::new(what, release, "6.8.0-1-generic");
            // apt tells the two forms apart by the end of the name.
            assert_eq!(packages.key_file.ends_with(".asc"), armoured);
            assert!(!armoured == packages.key_file.ends_with(".gpg"));
            let signed = format!("signed-by={}] https://", packages.key_file);
            assert!(packages.source.contains(&signed), "{}", packages.source);
            assert!(!packages.source.contains("trusted="));
            let code = match (what, release) {
                (What::Driver, "22.04") => "/ubuntu2204/x86_64/ /",
                (What::Driver, _) => "/ubuntu2404/x86_64/ /",
                (What::Docker, "22.04") => "/linux/ubuntu jammy stable",
                (What::Docker, _) => "/linux/ubuntu noble stable",
                (What::Toolkit, _) => "/stable/deb/amd64 /",
            };
            assert!(packages.source.ends_with(code), "{}", packages.source);
            // Without the last one apt says that all went well if a list is not signed.
            let own = &packages.runs[0];
            for option in [
                format!("Dir::Etc::sourcelist={}", packages.source_file),
                "Dir::Etc::sourceparts=-".to_owned(),
                "APT::Update::Error-Mode=any".to_owned(),
            ] {
                assert!(own.contains(&format!("-o {option} ")), "{option}: {own}");
            }
            let installs = packages.runs.last().expect("a command");
            for option in ["--no-remove", "--force-confold"] {
                assert!(installs.contains(option), "{option}: {installs}");
            }
            for run in &packages.runs {
                for bad in [
                    "allow-unauthenticated",
                    "AllowInsecure",
                    "allow-downgrades",
                    "force-yes",
                    "upgrade",
                    "autoremove",
                    "|",
                ] {
                    assert!(!run.contains(bad), "{bad}: {run}");
                }
            }
        }
    }
}

/// The page asks what the command asks, shows the same plan, and does it with the same calls.
#[test]
fn the_page_installs_what_the_command_installs() {
    let (by_page, by_hand) = (fresh(), fresh());
    by_hand.put("/answers", &with_beta());
    let page = Page::opened(&by_page, kit());
    let found = page.get("/");
    found
        .says("NVIDIA's driver")
        .says("2 of NVIDIA's, which no driver says more of yet");
    // The rest is asked once the machine is that far.
    let both = [("of:alpha", "yes"), ("of:beta", "yes")];
    let review = page.goes_on("/marketplaces", &both, "/review");
    review.says("sudo apt-get purge nvidia-open");
    let all = consent(&review);
    let names: Vec<String> = all.pairs().iter().map(|it| it.0.to_owned()).collect();
    let steps = [
        "install:install-docker",
        "install:install-driver",
        "install:install-toolkit",
    ];
    assert_eq!(names, [&steps[..], &["plan", "yes"]].concat());
    for step in steps {
        let given = consent(&page.get("/review")).without(step);
        let reply = page.form("/review", &given.pairs());
        assert_eq!(reply.status, 422, "without {step}");
        reply.says("This is not done yet");
    }
    assert!(by_page.calls().is_empty());
    let end = page.does_it();
    assert_eq!(end.headline(), "This part of setup is done");
    end.says("START THIS MACHINE AGAIN");
    run(&by_hand, &kit(), SETUP);
    assert_same(
        &by_page.content(),
        &apart_from_answers(&by_hand, &by_page),
        "the base",
    );
    assert_eq!(by_page.calls(), by_hand.calls());

    // After the restart hostmux and its page are new ones.
    drop(page);
    by_page.reboot();
    by_hand.reboot();
    let page = Page::opened(&by_page, kit());
    page.goes_on("/marketplaces", &both, "/keys");
    let command = ("key:beta:command", COMMAND);
    let ports = ("ports:beta", "40000-40200");
    let wrong = page.form("/keys", &[command, ("ports:beta", "1-2-3")]);
    assert_eq!(wrong.status, 422, "{}", wrong.whole_text());
    let more = format!("curl x | {COMMAND}");
    let wrong = page.form("/keys", &[("key:beta:command", &more), ports]);
    assert_eq!(wrong.status, 422);
    wrong.says("this is not Beta's command");
    let review = page.goes_on("/keys", &[command, ports], "/review");
    review.says("sh install <your command> --ports 40000-40200");
    let end = page.does_it();
    assert_eq!(
        end.headline(),
        "This part of setup is done",
        "{}",
        end.whole_text()
    );
    run(&by_hand, &kit(), SETUP);
    assert_same(
        &by_page.content(),
        &apart_from_answers(&by_hand, &by_page),
        "Beta's",
    );
    assert_eq!(by_page.ran(), by_hand.ran());
    assert!(!page.said().contains(BETAS_KEY));
}

/// The one has other answers in its file than the other.
fn apart_from_answers(host: &SimulatedHost, other: &SimulatedHost) -> Content {
    let mut content = host.content();
    let answers = other.content().items["/answers"].clone();
    content.items.insert("/answers".to_owned(), answers);
    content
}
