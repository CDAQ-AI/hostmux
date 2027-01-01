//! A simulated machine that is fresh, and a made-up marketplace with an installer of its own.
//! Whoever includes it has `support/setup.rs` as `support` too.

use std::sync::Arc;

use hostmux::digest::sha256;
use hostmux::engine::change::Change;
use hostmux::engine::host::{Found, Look};
use hostmux::engine::installer::{Installer, Proof};
use hostmux::engine::simulated::{Content, Item, SimulatedHost, ended};
use hostmux::engine::{Phase, Probe, Step};
use hostmux::recipe::{At, Choices, Install, Kit, Recipe, Setting, list};

use crate::support::{self, ANSWERS, Alpha, LIST};

/// What Beta's console gives. Only its last word is the key.
pub const COMMAND: &str = "run-beta planted-beta-key-01";
pub const BETAS_KEY: &str = "planted-beta-key-01";
pub const BETA: &str = "/var/lib/beta";
pub const PROOF: &str = "/var/lib/beta/number";
pub const PROGRAM: &[u8] = b"#!/bin/sh\n# Beta's installer\n";

/// A marketplace with an installer of its own, which hostmux runs.
pub struct Beta {
    pub program: &'static [u8],
    pub brings_docker: bool,
}

impl Recipe for Beta {
    fn marketplace(&self) -> Option<&str> {
        Some("beta")
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        None
    }

    fn install(&self, choices: &Choices, at: At<'_>) -> Option<Install> {
        let ports = choices.chosen.get("beta").and_then(|choice| choice.ports);
        let step = Step {
            id: "install-beta".to_owned(),
            marketplace: Some("beta".to_owned()),
            phase: Phase::Install,
            says: "Run Beta's own installer".to_owned(),
            risks: Vec::new(),
            cannot_be_undone: Some("only Beta takes it away".to_owned()),
            listing: None,
            probe: Box::new(move |look, _| match (look.find(PROOF), ports) {
                (Ok(Found::File(_)), _) => Probe::Satisfied,
                (Ok(_), Some((first, last))) => Probe::Needed(vec![Change::Installer(Installer {
                    marketplace: "beta".to_owned(),
                    title: "Beta".to_owned(),
                    address: "https://beta.example/install".to_owned(),
                    sha256: sha256(PROGRAM),
                    size: PROGRAM.len(),
                    interpreter: "sh".to_owned(),
                    before_key: Vec::new(),
                    key: "command".to_owned(),
                    options: vec!["--ports".to_owned(), format!("{first}-{last}")],
                    proof: Proof {
                        file: PROOF.to_owned(),
                        program: None,
                        services: Vec::new(),
                        last_word: None,
                    },
                    log: None,
                    minutes: 5,
                })]),
                (Ok(_), None) => Probe::Blocked("no ports".to_owned()),
                (Err(error), _) => Probe::Unknown(error.0),
            }),
        };
        Some(Install {
            step,
            is_there: !matches!(at.look.about(BETA), Ok(None)),
            brings_docker: self.brings_docker,
        })
    }

    fn asks_for_ports(&self, look: &dyn Look) -> Option<String> {
        (!matches!(look.find(PROOF), Ok(Found::File(_))))
            .then(|| "Which ports for Beta?".to_owned())
    }

    fn installers_key(&self) -> Option<&'static str> {
        Some("command")
    }

    fn installer(&self) -> Result<Vec<u8>, String> {
        Ok(self.program.to_vec())
    }

    fn key_from(&self, _: &str, text: &str) -> Result<hostmux::secret::Secret, String> {
        let key = text.trim().strip_prefix("run-beta ");
        let key = key.ok_or("this is not Beta's command")?;
        hostmux::secret::Secret::new(key).map_err(str::to_owned)
    }
}

pub fn kit_of(beta: Beta) -> Kit {
    let list = LIST.replace(
        "    ends_at: Beta's console\n",
        "    ends_at: Beta's console\n    keys:\n      - { name: command, says: Beta's command }\n    \
         risks:\n      - { id: beta-disks, says: Beta moves your disks. }\n",
    );
    let list = list::read(&list).expect("the list");
    let recipes: Vec<Box<dyn Recipe>> = vec![Box::new(Alpha { is_final: false }), Box::new(beta)];
    let mut kit = Kit::new(list, |name| name != "epsilon", recipes);
    kit.can_displace = true;
    kit
}

pub fn kit() -> Kit {
    kit_of(Beta {
        program: PROGRAM,
        brings_docker: false,
    })
}

pub const YES_TO_ALL: &str =
    "accept_installs: [install-driver, install-docker, install-toolkit, install-beta]\n";

pub fn with_beta() -> String {
    let beta = "  beta:\n    listing: later\n    ports: 40000-40200\n    keys: { command: { variable: \
                BETA_COMMAND } }\nprices:";
    let answers = ANSWERS.replace("prices:", beta);
    let answers = answers.replace("[alpha-reliability]", "[alpha-reliability, beta-disks]");
    format!("{answers}{YES_TO_ALL}")
}

/// Beta's installer as it works.
pub fn plays_well(content: &mut Content, args: &[String]) -> hostmux::machine::long::Ended {
    let directory = Item::Directory(0o755, 0, 0);
    content.items.insert(BETA.to_owned(), directory);
    let file = hostmux::engine::host::FileAt {
        bytes: b"7\n".to_vec(),
        mode: 0o644,
        uid: 0,
        gid: 0,
    };
    content.items.insert(PROOF.to_owned(), Item::File(file));
    ended(0, &format!("registered with {}", args[1]))
}

/// A fresh machine, with answers that choose Alpha and say yes to everything.
pub fn fresh() -> SimulatedHost {
    let host = SimulatedHost::fresh();
    host.put("/answers", &format!("{ANSWERS}{YES_TO_ALL}"));
    host.set_variable("ALPHA_KEY", support::KEY);
    host.set_variable("BETA_COMMAND", COMMAND);
    host.set_installer(Arc::new(plays_well));
    host
}
