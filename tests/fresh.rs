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

/// What a machine is given of one of the three.
struct There {
    /// Of its own packages: none, some, all, or some and one in part.
    own: &'static [&'static str],
    others: &'static [&'static str],
    has_program: bool,
    /// The driver in use, by its version, or whether Docker's service runs.
    in_use: Option<&'static str>,
    /// Commands and paths beside those.
    marks: &'static [&'static str],
}

#[derive(Clone, Copy, Debug)]
enum Then {
    /// The packages are installed.
    Installs,
    /// It counts as there, and nothing is installed.
    Takes,
    /// Nothing is changed, for this reason.
    Stops(&'static str),
}

/// A machine that has all three, and where this one is as told. Its step is begun, or the record
/// does not have it.
fn with(kit: &Kit, what: What, there: &There, is_begun: bool) -> SimulatedHost {
    let host = fresh();
    assert_eq!(run(&host, kit, SETUP).exit, Exit::Attention);
    host.reboot();
    let step = step_of(what);
    let mut kept = record(&host);
    for row in kept.changes.iter_mut().filter(|row| row.step == step) {
        row.state = State::Started;
    }
    kept.changes.retain(|row| is_begun || row.step != step);
    let text = serde_json::to_value(&kept).expect("JSON").to_string();
    host.put(FILE, &text);
    let version = "/proc/driver/nvidia/version";
    host.change(|content| {
        let package = content.packages["wget"].clone();
        content.packages.retain(|name, _| !what.is_own(name));
        for name in there.own.iter().chain(there.others) {
            let mut package = package.clone();
            package.version = "9.1-1ubuntu1".to_owned();
            package.is_whole = !name.ends_with('!');
            let name = name.trim_end_matches('!').to_owned();
            content.packages.insert(name, package);
        }
        for mark in there.marks {
            match mark.starts_with('/') {
                true => drop(
                    content
                        .items
                        .insert((*mark).to_owned(), Item::Directory(0o755, 0, 0)),
                ),
                false => drop(content.commands.insert((*mark).to_owned())),
            }
        }
        let runtime = "/usr/bin/nvidia-container-runtime";
        match (what, there.has_program) {
            (_, true) => {}
            (What::Driver, _) => assert!(content.commands.remove("nvidia-smi")),
            (What::Docker, _) => assert!(content.commands.remove("docker")),
            (What::Toolkit, _) => {
                content.items.remove(runtime);
                if !there.marks.contains(&"nvidia-container-runtime") {
                    content.commands.remove("nvidia-container-runtime");
                }
            }
        }
        match what {
            What::Driver => drop(content.items.remove(version)),
            What::Docker => {
                let docker = content.services.get_mut("docker").expect("Docker");
                docker.is_active = there.in_use.is_some();
            }
            What::Toolkit => {}
        }
    });
    if let (What::Driver, Some(it)) = (what, there.in_use) {
        host.put(
            version,
            &format!("NVRM version: NVIDIA Module  {it}  Release\n"),
        );
    }
    host.restart();
    host
}

const fn step_of(what: What) -> &'static str {
    match what {
        What::Driver => "install-driver",
        What::Docker => "install-docker",
        What::Toolkit => "install-toolkit",
    }
}

const NOT_OVER: &str = "so it installs nothing over it";
const TWICE: &str =
    "so it installs nothing. To finish these packages can put them over the other one";
const AGAIN: &str = "install --reinstall";
const RESTART: &str = "So first start the machine again, once no renter is on it, and run setup";
/// What finishes, repairs or takes away packages.
const COMMANDS: [&str; 5] = [
    "remove",
    "purge",
    "--configure",
    "--fix-broken",
    "--reinstall",
];

/// Where two can be there, hostmux names no command for either, and thinks of renters.
fn leaves_it_to_the_host(ran: &Run, when: &str) {
    let text = ran.text();
    assert_eq!(ran.exit, Exit::Attention, "{when}: {text}");
    assert!(text.contains(TWICE), "{when}: {text}");
    assert!(
        text.contains("once no renter is on this machine"),
        "{when}: {text}"
    );
    let warns = "to take them away can take the only one";
    assert!(text.contains(warns), "{when}: {text}");
    for not in COMMANDS {
        assert!(!text.contains(not), "{when}, {not}: {text}");
    }
}
const CORE: &[&str] = &["docker-ce", "docker-ce-cli", "containerd.io"];
const OF_TOOLKIT: &[&str] = &[
    "nvidia-container-toolkit",
    "nvidia-container-toolkit-base",
    "libnvidia-container-tools",
    "libnvidia-container1",
];

type Row = (
    What,
    &'static [&'static str],
    &'static [&'static str],
    bool,
    Option<&'static str>,
    &'static [&'static str],
    Then,
    Then,
);

/// Every state of the three: its own packages, others' packages, its program, whether it is in
/// use, what else is there, and what follows if its step was begun and if it was not.
const STATES: &[Row] = {
    use Then::{Installs, Stops, Takes};
    use What::{Docker, Driver, Toolkit};
    const SOME: &[&str] = &["libnvidia-compute", "nvidia-kernel-common"];
    const PART: Then = Stops("a part of a driver of NVIDIA's is installed");
    const GONE: Then = Stops(AGAIN);
    const HALF: Then = Stops("`sudo dpkg --configure -a`");
    const REPLACED: Then = Stops("packages that Docker's own would replace");
    const RUNS: Then = Stops("a Docker runs here, or did");
    const ELSEWHERE: Then = Stops("NVIDIA's container toolkit is here already");
    &[
        (Driver, &[], &[], false, None, &[], Installs, Installs),
        (Driver, SOME, &[], false, None, &[], Installs, PART),
        (Driver, SOME, &[], false, Some("9.1"), &[], Installs, PART),
        (Driver, SOME, &[], true, None, &[], Installs, Takes),
        (Driver, SOME, &[], true, Some("9.1"), &[], Installs, Takes),
        (
            Driver,
            &["nvidia-open"],
            &[],
            true,
            Some("9.1"),
            &[],
            Takes,
            Takes,
        ),
        (Driver, &["nvidia-open"], &[], true, None, &[], Takes, Takes),
        (Driver, &["nvidia-open"], &[], false, None, &[], GONE, GONE),
        (Driver, &["nvidia-open!"], &[], true, None, &[], HALF, Takes),
        // From NVIDIA's `.run` file, before the machine starts again and after it.
        (
            Driver,
            &[],
            &[],
            true,
            None,
            &["nvidia-uninstall"],
            Takes,
            Takes,
        ),
        (
            Driver,
            &[],
            &[],
            true,
            Some("8.0"),
            &["nvidia-uninstall"],
            Takes,
            Takes,
        ),
        (
            Driver,
            SOME,
            &[],
            true,
            None,
            &["nvidia-uninstall"],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Driver,
            SOME,
            &[],
            true,
            Some("8.0"),
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Driver,
            &["nvidia-open!"],
            &[],
            true,
            None,
            &["nvidia-uninstall"],
            Stops(TWICE),
            Takes,
        ),
        (
            Driver,
            &["nvidia-open"],
            &[],
            true,
            Some("8.0"),
            &["nvidia-uninstall"],
            Takes,
            Takes,
        ),
        (
            Driver,
            &[],
            &[],
            false,
            None,
            &["nvidia-uninstall"],
            Stops("`.run` installer"),
            Stops("`.run` installer"),
        ),
        (
            Driver,
            &[],
            &[],
            false,
            Some("8.0"),
            &[],
            Stops("is in use"),
            Stops("is in use"),
        ),
        // Another version in use, and not that alone: a restart settles nothing.
        (
            Driver,
            SOME,
            &[],
            true,
            Some("8.0"),
            &["nvidia-uninstall"],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Driver,
            &["nvidia-open!"],
            &[],
            true,
            Some("8.0"),
            &["nvidia-uninstall"],
            Stops(TWICE),
            Takes,
        ),
        // A version that only ends like the packages' own.
        (
            Driver,
            SOME,
            &[],
            true,
            Some("19.1"),
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        // Its program is gone. What would put it back would go over the other driver.
        (
            Driver,
            &["nvidia-open"],
            &[],
            false,
            None,
            &["nvidia-uninstall"],
            Stops(TWICE),
            Stops(TWICE),
        ),
        // From Ubuntu's packages, or from others of NVIDIA's.
        (
            Driver,
            &[],
            &["nvidia-driver-570-open"],
            true,
            Some("8.0"),
            &[],
            Takes,
            Takes,
        ),
        (
            Driver,
            &[],
            &["nvidia-dkms-570"],
            false,
            None,
            &[],
            PART,
            PART,
        ),
        (
            Driver,
            SOME,
            &["cuda-drivers"],
            true,
            Some("9.1"),
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Driver,
            SOME,
            &["libnvidia-gl-570"],
            false,
            None,
            &[],
            Stops(TWICE),
            Stops(TWICE),
        ),
        // Neither is from this step, and the program is gone.
        (
            Driver,
            &[],
            &["nvidia-dkms-570"],
            false,
            None,
            &["nvidia-uninstall"],
            Stops(TWICE),
            Stops(TWICE),
        ),
        // What helps to choose a driver is none.
        (
            Driver,
            SOME,
            &["nvidia-driver-assistant", "nvidia-driver-pinning-620"],
            true,
            None,
            &[],
            Installs,
            Takes,
        ),
        (Docker, &[], &[], false, None, &[], Installs, Installs),
        (
            Docker,
            &["containerd.io"],
            &[],
            false,
            None,
            &[],
            Installs,
            Installs,
        ),
        (
            Docker,
            &["docker-ce-cli", "containerd.io"],
            &[],
            true,
            None,
            &[],
            Installs,
            Takes,
        ),
        // Its plugins are no part that it needs, and containers can run by now.
        (Docker, CORE, &[], true, Some(""), &[], Takes, Takes),
        (Docker, CORE, &[], true, None, &[], Takes, Takes),
        (Docker, CORE, &[], false, None, &[], GONE, GONE),
        // From an archive with its programs, from Ubuntu, and as a snap.
        (
            Docker,
            &["containerd.io"],
            &[],
            true,
            None,
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        (Docker, &[], &[], true, Some(""), &[], Takes, Takes),
        (
            Docker,
            &["containerd.io"],
            &[],
            true,
            Some(""),
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Docker,
            &["docker-ce-cli"],
            &[],
            true,
            Some(""),
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Docker,
            &["docker-ce-cli"],
            &[],
            true,
            None,
            &["/usr/local/bin/dockerd"],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Docker,
            &["docker-ce-cli"],
            &[],
            true,
            None,
            &["/usr/local/bin/docker"],
            Stops(NOT_OVER),
            Takes,
        ),
        (Docker, &[], &[], false, Some(""), &[], RUNS, RUNS),
        (
            Docker,
            &[],
            &[],
            false,
            None,
            &["/run/docker.sock"],
            RUNS,
            RUNS,
        ),
        (
            Docker,
            &[],
            &["docker.io"],
            true,
            Some(""),
            &[],
            Takes,
            Takes,
        ),
        (
            Docker,
            &["docker-ce-cli"],
            &["docker.io"],
            true,
            None,
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Docker,
            &[],
            &["docker.io"],
            false,
            None,
            &[],
            REPLACED,
            REPLACED,
        ),
        (
            Docker,
            &[],
            &[],
            false,
            None,
            &["/snap/docker"],
            Stops("as a snap"),
            Stops("as a snap"),
        ),
        // Alone that is no Docker: Kubernetes uses it too. So the snap is the only one.
        (
            Docker,
            &["containerd.io"],
            &[],
            false,
            None,
            &["/snap/docker"],
            Stops("as a snap"),
            Stops("as a snap"),
        ),
        (
            Docker,
            &["docker-ce-cli"],
            &[],
            true,
            None,
            &["/snap/docker"],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Docker,
            &[],
            &["docker.io"],
            false,
            None,
            &["/usr/local/bin/dockerd"],
            Stops(TWICE),
            Stops(TWICE),
        ),
        (Toolkit, &[], &[], false, None, &[], Installs, Installs),
        (
            Toolkit,
            &["libnvidia-container1"],
            &[],
            false,
            None,
            &[],
            Installs,
            Installs,
        ),
        (
            Toolkit,
            &["nvidia-container-toolkit-base"],
            &[],
            true,
            None,
            &[],
            Installs,
            Takes,
        ),
        (Toolkit, OF_TOOLKIT, &[], true, None, &[], Takes, Takes),
        (Toolkit, OF_TOOLKIT, &[], false, None, &[], GONE, GONE),
        // Built by the host, or an older one.
        (Toolkit, &[], &[], true, None, &[], Takes, Takes),
        (
            Toolkit,
            &["libnvidia-container1"],
            &[],
            true,
            None,
            &[],
            Stops(NOT_OVER),
            Takes,
        ),
        (
            Toolkit,
            &["nvidia-container-toolkit-base"],
            &["nvidia-container-runtime"],
            true,
            None,
            &[],
            Installs,
            Takes,
        ),
        (
            Toolkit,
            &["nvidia-container-toolkit-base"],
            &["nvidia-docker2"],
            true,
            None,
            &[],
            Installs,
            Takes,
        ),
        (
            Toolkit,
            &[],
            &[],
            false,
            None,
            &["nvidia-container-runtime"],
            ELSEWHERE,
            ELSEWHERE,
        ),
        (
            Toolkit,
            &["libnvidia-container1"],
            &[],
            false,
            None,
            &["nvidia-container-runtime"],
            Stops(TWICE),
            Stops(TWICE),
        ),
    ]
};

/// What works on the machine now is the host's, whoever put it there. That a step was begun lets
/// hostmux go on with its own installation alone.
#[test]
fn a_begun_step_is_no_licence_to_install_over_what_is_there() {
    let kit = kit();
    for (what, own, others, has_program, in_use, marks, begun, not_begun) in STATES {
        for (is_begun, then) in [(true, begun), (false, not_begun)] {
            let there = There {
                own,
                others,
                has_program: *has_program,
                in_use: *in_use,
                marks,
            };
            let when = format!(
                "{what:?} {own:?} {others:?} {has_program} {in_use:?} {marks:?}, begun: {is_begun}"
            );
            let host = with(&kit, *what, &there, is_begun);
            let before = apart_from_record(&host);
            let ran = run(&host, &kit, SETUP);
            let name = what.names()[0];
            let calls = host.calls();
            let installs = |call: &&String| {
                call.starts_with("apt-get install --yes") && call.contains(&format!(" {name}="))
            };
            let has_installed = calls.iter().any(|call| installs(&call));
            let is_installed = matches!(then, Then::Installs);
            assert_eq!(has_installed, is_installed, "{when}: {}", ran.text());
            match then {
                Then::Installs => {
                    assert_eq!(ran.exit, Exit::Attention, "{when}: {}", ran.text());
                    assert_eq!(state_of(&host, step_of(*what)), Some(State::Done), "{when}");
                }
                Then::Takes => {
                    assert!(!ran.text().contains(NOT_OVER), "{when}: {}", ran.text());
                    if is_begun {
                        let state = state_of(&host, step_of(*what));
                        assert_eq!(state, Some(State::Done), "{when}: {}", ran.text());
                        assert_same(&apart_from_record(&host), &before, &when);
                    }
                }
                Then::Stops(why) => {
                    assert_eq!(ran.exit, Exit::Attention, "{when}: {}", ran.text());
                    assert!(ran.text().contains(why), "{when}: {}", ran.text());
                    assert_same(&apart_from_record(&host), &before, &when);
                    if *why == AGAIN {
                        // `nvidia-open` itself has no program.
                        let has_it = match what {
                            What::Driver => "libnvidia-compute",
                            What::Docker => "docker-ce-cli",
                            What::Toolkit => "nvidia-container-toolkit-base",
                        };
                        ran.says(&format!("--reinstall {has_it}` puts it back"));
                    }
                    if *why == NOT_OVER || *why == TWICE {
                        for name in own.iter().chain(*others) {
                            ran.says(name.trim_end_matches('!'));
                        }
                        // The driver in use can be all that speaks for a second one.
                        let is_alone = *what == What::Driver
                            && in_use.is_some_and(|it| it != "9.1")
                            && others.is_empty()
                            && marks.is_empty();
                        assert_eq!(ran.text().contains(RESTART), is_alone, "{when}");
                        let commands = COMMANDS.iter();
                        let mut named = commands.filter(|it| ran.text().contains(**it));
                        assert_eq!(named.next(), None, "{when}: {}", ran.text());
                    }
                    if *why == TWICE {
                        leaves_it_to_the_host(&ran, &when);
                    }
                    if *why == NOT_OVER {
                        // One of the ways on, to its end.
                        let forgets =
                            "run `sudo hostmux uninstall`, which forgets that this step began";
                        ran.says(forgets);
                        let stays = "A driver stays in use until the machine starts again";
                        let is_driver = *what == What::Driver;
                        assert_eq!(ran.text().contains(stays), is_driver, "{when}");
                        assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok, "{when}");
                        run(&host, &kit, SETUP);
                        assert!(!host.calls().iter().any(|call| installs(&call)), "{when}");
                    }
                }
            }
        }
    }
}

/// The host whose step failed is the one who does it by hand then, and starts setup again.
#[test]
fn a_driver_that_the_host_installed_after_a_failure_stays() {
    let (host, kit) = (fresh(), kit());
    host.set_apt(Apt {
        fails_after: Some(1),
        ..Apt::default()
    });
    assert_eq!(run(&host, &kit, SETUP).exit, Exit::Failed);
    host.set_apt(Apt::default());
    // They purge the packages and run NVIDIA's own `.run` file.
    host.change(|content| {
        content
            .packages
            .retain(|name, _| !What::Driver.is_own(name));
        content.commands.insert("nvidia-smi".to_owned());
        content.commands.insert("nvidia-uninstall".to_owned());
    });
    host.reboot();
    let calls = host.calls().len();
    let again = run(&host, &kit, SETUP);
    assert_eq!(again.exit, Exit::Attention, "{}", again.text());
    let calls = host.calls().split_off(calls);
    assert!(
        !calls.iter().any(|call| call.contains("nvidia-open")),
        "{calls:?}"
    );
    assert_eq!(state_of(&host, "install-driver"), Some(State::Done));
}

/// Takes one of the three away, as if it had never been there.
fn lose(host: &SimulatedHost, what: What) {
    host.change(|content| {
        content.packages.retain(|name, _| !what.is_own(name));
        match what {
            What::Driver => {
                content.commands.remove("nvidia-smi");
                content.items.remove("/proc/driver/nvidia/version");
            }
            What::Docker => {
                content.commands.remove("docker");
                content.services.remove("docker");
            }
            What::Toolkit => drop(content.items.remove("/usr/bin/nvidia-container-runtime")),
        }
    });
    host.restart();
}

fn installs(host: &SimulatedHost, what: What) -> bool {
    let name = format!(" {}=", what.names()[0]);
    let calls = host.calls();
    let mut calls = calls
        .iter()
        .filter(|it| it.starts_with("apt-get install --yes"));
    calls.any(|call| call.contains(&name))
}

/// The commonest failure of the driver's step is a module that cannot be built, on a machine
/// without Docker. A host who then runs NVIDIA's own `.run` file keeps that driver, whichever way
/// on they take. No message has them finish the packages over it.
#[test]
fn nobody_is_told_to_finish_a_cut_driver_over_their_own() {
    let kit = kit();
    let cut = || {
        let host = fresh();
        host.set_apt(Apt {
            stops_early: true,
            ..Apt::default()
        });
        assert_eq!(run(&host, &kit, SETUP).exit, Exit::Failed);
        host.set_apt(Apt::default());
        host.change(|content| {
            let mut package = content.packages["wget"].clone();
            package.is_whole = false;
            content
                .packages
                .insert("nvidia-dkms-open".to_owned(), package);
            content.commands.insert("nvidia-smi".to_owned());
            content.commands.insert("nvidia-uninstall".to_owned());
        });
        host.reboot();
        host.put(
            "/proc/driver/nvidia/version",
            "NVRM version: NVIDIA  8.0  Release\n",
        );
        host.restart();
        host
    };
    let is_safe = |host: &SimulatedHost| {
        let before = apart_from_record(host);
        let ran = run(host, &kit, SETUP);
        leaves_it_to_the_host(&ran, "a cut driver");
        ran.says(
            "Only in part there: nvidia-dkms-open. dpkg has libnvidia-compute, nvidia-dkms-open",
        );
        assert_same(&apart_from_record(host), &before, "nothing is changed");
        ran
    };
    let take_away = |host: &SimulatedHost| {
        host.change(|content| {
            content
                .packages
                .retain(|name, _| !What::Driver.is_own(name))
        });
        host.restart();
    };
    let keeps = |host: &SimulatedHost| {
        let ran = run(host, &kit, SETUP);
        ran.says("This part of setup is done");
        assert!(installs(host, What::Docker), "{}", ran.text());
        assert!(!installs(host, What::Driver), "{}", ran.text());
        assert!(
            host.text("/proc/driver/nvidia/version")
                .is_some_and(|it| it.contains("8.0"))
        );
    };

    // The host takes the packages away, before or after an uninstall, which nobody asked for.
    for is_uninstalled in [false, true] {
        let host = cut();
        is_safe(&host).says("`nvidia-uninstall`, which NVIDIA's own `.run` installer leaves");
        if is_uninstalled {
            assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
            is_safe(&host);
        }
        take_away(&host);
        keeps(&host);
    }

    // They took `nvidia-smi` with them, so the `.run` installer has to run again.
    let host = cut();
    take_away(&host);
    host.uninstall_command("nvidia-smi");
    let ran = run(&host, &kit, SETUP);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    ran.says("Install NVIDIA's driver yourself");
    ran.says("If you took it away, start the machine again");
    host.change(|content| {
        content.commands.insert("nvidia-smi".to_owned());
    });
    host.restart();
    keeps(&host);

    // The other way: the host's own goes, and the step goes on. Before the machine starts again
    // the driver is still in use.
    let host = cut();
    host.uninstall_command("nvidia-uninstall");
    is_safe(&host).says(RESTART);
    host.change(|content| {
        content.commands.remove("nvidia-smi");
        content.items.remove("/proc/driver/nvidia/version");
    });
    host.restart();
    run(&host, &kit, SETUP).says("`sudo dpkg --configure -a`");
    configure(&host);
    host.restart();
    let ran = run(&host, &kit, SETUP);
    assert!(installs(&host, What::Driver), "{}", ran.text());
    assert!(installs(&host, What::Docker), "{}", ran.text());
}

/// The same for each of the three and for packages of others, if it is another step that finds
/// the one that is there only in part.
#[test]
fn a_package_in_part_beside_another_is_never_to_be_finished() {
    let kit = kit();
    let run_file = &["nvidia-uninstall"][..];
    let archive = &["/usr/local/bin/dockerd"][..];
    for (what, own, others, marks, missing) in [
        (
            What::Driver,
            &["nvidia-open!"][..],
            &[][..],
            run_file,
            What::Docker,
        ),
        (
            What::Driver,
            &[],
            &["nvidia-dkms-570!"],
            run_file,
            What::Docker,
        ),
        (
            What::Docker,
            &["docker-ce-cli!"],
            &[],
            archive,
            What::Driver,
        ),
        (What::Docker, &[], &["docker.io!"], archive, What::Driver),
        (
            What::Toolkit,
            &["libnvidia-container1!"],
            &[],
            &[],
            What::Driver,
        ),
        // It needs NVIDIA's packages, which would come over what the host built.
        (What::Toolkit, &[], &["nvidia-docker2!"], &[], What::Driver),
    ] {
        for is_begun in [true, false] {
            let there = There {
                own,
                others,
                has_program: true,
                in_use: None,
                marks,
            };
            let host = with(&kit, what, &there, is_begun);
            lose(&host, missing);
            let name = own.iter().chain(others).next().expect("one");
            let name = name.trim_end_matches('!');
            let ran = run(&host, &kit, SETUP);
            let when = format!("{name}, begun: {is_begun}");
            leaves_it_to_the_host(&ran, &when);
            ran.says(&format!("Only in part there: {name}."));
            assert!(!installs(&host, missing), "{when}");
            // They are taken away, and the other one stays.
            host.change(|content| drop(content.packages.remove(name)));
            host.restart();
            run(&host, &kit, SETUP);
            assert!(installs(&host, missing), "{when}");
            assert!(!installs(&host, what), "{when}");
        }
    }
}

/// What runs in a containerd that is not Docker's is seen by nobody here.
#[test]
fn docker_is_not_installed_over_somebody_elses_containerd() {
    let says = "the service `containerd` runs here, and it is not from Docker's package";
    let kit = kit();
    for (own, runs, is_in_the_way) in [
        (&[][..], true, true),
        (&["docker-ce-rootless-extras"], true, true),
        (&["containerd.io"], true, false),
        (&[], false, false),
    ] {
        for is_begun in [true, false] {
            let there = There {
                own,
                others: &[],
                has_program: false,
                in_use: None,
                marks: &[],
            };
            let host = with(&kit, What::Docker, &there, is_begun);
            host.change(|content| {
                let mut service = content.services["docker"];
                service.is_active = runs;
                content.services.insert("containerd".to_owned(), service);
            });
            host.restart();
            let ran = run(&host, &kit, SETUP);
            let when = format!("{own:?}, runs: {runs}, begun: {is_begun}: {}", ran.text());
            assert_eq!(ran.text().contains(says), is_in_the_way, "{when}");
            assert_eq!(installs(&host, What::Docker), !is_in_the_way, "{when}");
        }
    }
}

fn add_package(host: &SimulatedHost, name: &str, version: &str) {
    host.change(|content| {
        let mut package = content.packages["wget"].clone();
        package.version = version.to_owned();
        package.is_whole = !name.ends_with('!');
        let name = name.trim_end_matches('!').to_owned();
        content.packages.insert(name, package);
    });
}

/// A driver whose upgrade was cut is one driver. The old one is in use until the machine starts
/// again, and then the packages are to be finished.
#[test]
fn one_driver_whose_upgrade_was_cut_is_not_called_two() {
    let kit = kit();
    for names in [
        [
            "libnvidia-compute-570",
            "nvidia-dkms-570!",
            "nvidia-driver-570!",
        ],
        ["libnvidia-compute", "nvidia-dkms-open!", "nvidia-open!"],
    ] {
        let there = There {
            own: &[],
            others: &[],
            has_program: true,
            in_use: Some("570.86"),
            marks: &[],
        };
        let host = with(&kit, What::Driver, &there, false);
        lose(&host, What::Docker);
        for name in names {
            add_package(&host, name, "570.133-0ubuntu1");
        }
        let ran = run(&host, &kit, SETUP);
        leaves_it_to_the_host(&ran, names[0]);
        ran.says("most often an installation or an upgrade that waits for a restart");
        ran.says(RESTART);
        host.put(
            "/proc/driver/nvidia/version",
            "NVRM version: NVIDIA  570.133  Release\n",
        );
        host.restart();
        let ran = run(&host, &kit, SETUP);
        ran.says("`sudo dpkg --configure -a` goes on with it");
        assert!(!ran.text().contains(RESTART), "{}", ran.text());
    }
}

/// What usually stands beside another's Docker or toolkit says nothing of a second one. Nor do
/// the program and the service of the very packages.
#[test]
fn packages_that_stand_together_are_one() {
    let kit = kit();
    for (what, own, others, missing) in [
        (
            What::Docker,
            &[][..],
            &["docker.io!", "containerd", "runc"][..],
            What::Toolkit,
        ),
        (
            What::Docker,
            &["docker-compose-plugin"],
            &["docker.io!", "containerd", "runc"],
            What::Toolkit,
        ),
        (
            What::Docker,
            &["docker-buildx-plugin!"],
            &["docker.io", "containerd", "runc"],
            What::Toolkit,
        ),
        (
            What::Docker,
            &["docker-ce!", "docker-ce-cli", "containerd.io"],
            &["docker-compose"],
            What::Toolkit,
        ),
        (
            What::Toolkit,
            &["nvidia-container-toolkit!", "nvidia-container-toolkit-base"],
            &["nvidia-docker2"],
            What::Docker,
        ),
        (
            What::Toolkit,
            OF_TOOLKIT,
            &["nvidia-container-runtime!"],
            What::Docker,
        ),
        (
            What::Toolkit,
            OF_TOOLKIT,
            &["nvidia-docker2!"],
            What::Docker,
        ),
    ] {
        let there = There {
            own,
            others,
            has_program: true,
            in_use: (what == What::Docker).then_some(""),
            marks: &[],
        };
        let host = with(&kit, what, &there, false);
        lose(&host, missing);
        let ran = run(&host, &kit, SETUP);
        let when = format!("{own:?} {others:?}: {}", ran.text());
        assert!(
            ran.text().contains("`sudo dpkg --configure -a` goes on"),
            "{when}"
        );
        assert!(!ran.text().contains(TWICE), "{when}");
    }
}

/// NVIDIA's toolkit had its runtime in its main package from 1.6 to 1.10. So that one is from a
/// package, and with any other version nobody can say so.
#[test]
fn a_runtime_from_an_older_toolkit_is_from_a_package() {
    let kit = kit();
    let machine = |version: &str, others, is_begun| {
        let there = There {
            own: &["nvidia-container-toolkit"],
            others,
            has_program: true,
            in_use: None,
            marks: &[],
        };
        let host = with(&kit, What::Toolkit, &there, is_begun);
        add_package(&host, "nvidia-container-toolkit", version);
        host
    };
    for (version, has_runtime) in [
        ("1.5.1-1", false),
        ("1.6.0-1", true),
        ("1.10.0-1", true),
        ("1.11.0-1", false),
        ("1.17.8-1", false),
        ("2.8.0-1", false),
    ] {
        let host = machine(version, &["nvidia-docker2!"], false);
        lose(&host, What::Driver);
        let ran = run(&host, &kit, SETUP);
        match has_runtime {
            true => {
                assert!(!ran.text().contains(TWICE), "{version}: {}", ran.text());
                ran.says("the package nvidia-docker2 is installed only in part");
                ran.says("`sudo dpkg --configure -a` goes on with it");
            }
            false => leaves_it_to_the_host(&ran, version),
        }
    }
    // A step that was begun goes on over none of them: it installs newer ones.
    for version in ["1.10.0-1", "1.17.8-1"] {
        let ran = run(&machine(version, &[], true), &kit, SETUP);
        assert_eq!(ran.exit, Exit::Attention, "{version}");
        ran.says(NOT_OVER);
    }
}

/// A package in part that is of none of the three gets the ordinary words, whatever else is there.
#[test]
fn a_package_in_part_of_something_else_is_to_be_finished() {
    let kit = kit();
    let there = There {
        own: &["nvidia-open"],
        others: &[],
        has_program: true,
        in_use: Some("9.1"),
        marks: &["nvidia-uninstall"],
    };
    let host = with(&kit, What::Driver, &there, false);
    lose(&host, What::Docker);
    add_package(&host, "wget!", "1");
    let ran = run(&host, &kit, SETUP);
    ran.says("the package wget is installed only in part");
    ran.says("`sudo dpkg --configure -a` goes on with it");
    assert!(!ran.text().contains(TWICE), "{}", ran.text());
}

/// Who takes a driver of the `.run` installer away has it in use until the machine starts again.
#[test]
fn a_restart_is_named_with_the_uninstaller_of_a_driver() {
    let host = fresh();
    host.change(|content| {
        content.commands.insert("nvidia-uninstall".to_owned());
    });
    let ran = run(&host, &kit(), SETUP);
    ran.says("Take it away with `sudo nvidia-uninstall` and start the machine again");
}
