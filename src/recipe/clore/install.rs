//! Clore.ai's own installer, as a step of setup.
//!
//! hostmux keeps no copy of it. What it takes for granted about it is in `docs/installers.md`.

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, PoisonError};

use super::{NAME, SERVERS, SOFTWARE, TITLE};
use crate::adapter::clore::{INSTALLER, fetch_installer};
use crate::digest::sha256;
use crate::engine::change::Change;
use crate::engine::host::{HostError, Look};
use crate::engine::installer::{Installer, Proof};
use crate::engine::{Phase, Probe, Step, work};
use crate::recipe::Install;
use crate::recipe::base::{is_begun, needs_x86_64, no_docker_unseen, no_half, no_snap};
use crate::secret::Secret;

/// The step.
const STEP: &str = "install-clore";
/// The name of the server's token in the answers file.
pub(super) const TOKEN: &str = "init_token";
/// The option of the installer that takes it, as Clore.ai documents it. There is no other way in.
const OPTION: &str = "--init-token";
/// The file that is there once the machine is registered. What it holds is a secret.
const REGISTERED: &str = "/opt/clore-hosting/client/auth";
/// The service of Clore.ai's software.
const SERVICE: &str = "clore-hosting";
const DOCKER: &str = "docker";
/// How long it may take. Clore.ai does not say, and it fetches Docker and large images.
const MINUTES: u64 = 90;
/// What its documented command calls, which not every Ubuntu has.
const CURL: &str = "curl";

/// What the installer was when it was fetched. The plan shows it, and it is what is run.
pub(super) type Fetched = Arc<Mutex<Option<Vec<u8>>>>;

/// Takes the token out of what the host copied: the token alone, or a command of Clore.ai's that
/// has it. Nothing else of it is used. No message repeats any of it.
pub(super) fn token_of(text: &str) -> Result<Secret, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.iter().any(|it| it.starts_with("--onboarding-config")) {
        return Err(
            "this is Clore.ai's command for many machines at once, which hostmux does not run. \
             Take the one for a single server, from its page in My Servers"
                .to_owned(),
        );
    }
    let mut after = words.iter().skip_while(|it| **it != OPTION).skip(1);
    let token = match (words.as_slice(), after.next()) {
        ([token], None) => *token,
        // A second one would be another server's.
        (_, Some(token)) if !after.any(|it| *it == OPTION) => token,
        _ => {
            return Err(format!(
                "there is no token in this. Add a server in {SERVERS} and name it. Its page then \
                 shows a token, which comes after `{OPTION}` in the command there"
            ));
        }
    };
    let token = token.trim_matches(['"', '\'']);
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.');
    if !(16..=512).contains(&token.len()) || !token.bytes().all(is_plain) || token.starts_with('-')
    {
        return Err("what is in the place of the token does not look like one".to_owned());
    }
    Secret::new(token).map_err(str::to_owned)
}

/// What of Clore.ai's software is not there or does not run.
fn missing(look: &dyn Look) -> Result<Vec<String>, HostError> {
    let mut missing = Vec::new();
    if look.about(REGISTERED)?.is_none() {
        missing.push(format!("{REGISTERED} is not there"));
    }
    if !look.has_command(DOCKER) {
        missing.push(format!("there is no `{DOCKER}`"));
    }
    for service in [DOCKER, SERVICE] {
        if !look.service(service)?.is_active {
            missing.push(format!("the service `{service}` does not run"));
        }
    }
    Ok(missing)
}

/// Fetches the installer, or gives what was fetched already.
pub(super) fn program(fetched: &Fetched, publisher: &str) -> Result<Vec<u8>, String> {
    let mut fetched = fetched.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(program) = &*fetched {
        return Ok(program.clone());
    }
    let program = fetch_installer(publisher)?;
    *fetched = Some(program.clone());
    Ok(program)
}

/// Has the next plan fetch it again.
pub(super) fn forget(fetched: &Fetched) {
    *fetched.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The step, and whether Clore.ai's software is there without it.
pub(super) fn install(fetched: &Fetched, publisher: &str, look: &dyn Look) -> Install {
    let (fetched, publisher) = (fetched.clone(), publisher.to_owned());
    let step = Step {
        id: STEP.to_owned(),
        marketplace: Some(NAME.to_owned()),
        phase: Phase::Install,
        says: format!(
            "Run Clore.ai's own installer, which puts Clore.ai's software on this machine and \
             registers it with your account. By Clore.ai's page it installs Docker and NVIDIA's \
             container toolkit, needs a driver that works, and fetches more from Docker, NVIDIA, \
             GitHub, GitLab, Docker Hub and Clore.ai. What it changes in the settings of a Docker \
             that is there, Clore.ai does not say. It MAY START DOCKER AGAIN, which can end what \
             runs in it: take this machine off every other marketplace first, and wait until \
             nobody rents it. It takes the server's token as an argument and in no other way, so \
             while it runs, WHOEVER IS LOGGED IN HERE CAN SEE THE TOKEN in the list of processes, \
             as with Clore.ai's own command. Whether the server is ON OFFER RIGHT AFTER THAT, \
             Clore.ai does not say. For one way to add a server it names \"default settings (max \
             rental length 300 hours, USD autopricing at $5 per server per day for on-demand and \
             spot)\". Look in {SERVERS}. Clore.ai's page ends with a restart of the machine, which \
             hostmux never does: that is yours \
             (https://docs.clore.ai/for-hosts/installing-clore-hosting/installing-clore-hosting-ubuntu.md)"
        ),
        risks: Vec::new(),
        cannot_be_undone: Some(
            "hostmux cannot undo what Clore.ai's installer did, and Clore.ai documents no way to \
             remove its software, only how to disable its services. NEVER DO THAT WHILE A RENTER IS \
             ON THIS MACHINE: wait until nobody rents it, which Clore.ai's page shows"
                .to_owned(),
        ),
        listing: None,
        probe: Box::new(move |look, record| {
            probe(look, is_begun(record, STEP), &|| {
                program(&fetched, &publisher)
            })
            .unwrap_or_else(|why| why)
        }),
    };
    Install {
        step,
        // What cannot be told is for the steps that look at it.
        is_there: !matches!(look.about(REGISTERED), Ok(None)),
        brings_docker: true,
    }
}

fn blocked<T>(why: impl Into<String>) -> Result<T, Probe> {
    Err(Probe::Blocked(why.into()))
}

fn unknown(error: HostError) -> Probe {
    Probe::Unknown(error.0)
}

fn probe(
    look: &dyn Look,
    is_begun: bool,
    program: &dyn Fn() -> Result<Vec<u8>, String>,
) -> Result<Probe, Probe> {
    if let Some(number) = work::still_runs(look).map_err(unknown)? {
        return blocked(work::says_it_runs(&number));
    }
    if look.about(SOFTWARE).map_err(unknown)?.is_some() {
        // No installer is run over what is there, whoever put it there.
        let missing = missing(look).map_err(unknown)?;
        let is_registered = look.about(REGISTERED).map_err(unknown)?.is_some();
        return match (missing.is_empty(), is_begun, is_registered) {
            (true, ..) | (false, false, true) => Ok(Probe::Satisfied),
            (false, false, false) => blocked(format!(
                "Clore.ai's software is in {SOFTWARE}, and this machine is not registered: \
                 {REGISTERED} is not there. hostmux does not run the installer over it. Finish it \
                 yourself, as the server's page in {SERVERS} says, and run setup again"
            )),
            (false, true, _) => blocked(format!(
                "Clore.ai's installer was begun here and not seen to have done its work: {}. \
                 hostmux does not run it over what it left. Clore.ai's page ends with a restart of \
                 the machine, so start it again once nobody rents it here or elsewhere, and run \
                 setup again. If that does not help, `systemctl status {SERVICE} {DOCKER}` says why \
                 a service does not run, and {SERVERS} shows how the server stands. You can finish \
                 it yourself as that page says, and setup then takes it as it is",
                missing.join(", and ")
            )),
        };
    }
    // Also beside a `docker` that is there: that one says nothing of the snap's containers.
    no_snap(look)?;
    // It calls apt, which finishes whatever is there in part.
    let packages = look.packages().map_err(unknown)?;
    no_half(look, &packages)?;
    needs_x86_64(look, "Clore.ai's software")?;
    if !look.has_command(CURL) {
        return blocked(format!(
            "Clore.ai's installer needs `{CURL}`, which is not there. `sudo apt-get install {CURL}` \
             installs it. Then run setup again"
        ));
    }
    if look.has_command(DOCKER) {
        let containers = look.containers().map_err(unknown)?;
        if let Some(name) = containers.first() {
            return blocked(format!(
                "there are containers here, one of them {name}. It can be a renter's, and NEVER \
                 REMOVE A RENTER'S CONTAINER: their work is in it. Clore.ai's installer may start \
                 Docker again, so it is not run beside any. Look at every marketplace that this \
                 machine is on whether somebody rents it, and wait until they have gone. What is \
                 surely your own you can move to another machine or remove"
            ));
        }
    } else {
        no_docker_unseen(look)?;
    }
    let program = program().map_err(Probe::Unknown)?;
    Ok(Probe::Needed(vec![Change::Installer(Installer {
        marketplace: NAME.to_owned(),
        title: TITLE.to_owned(),
        address: format!("{}{INSTALLER}", crate::adapter::clore::PUBLISHER),
        sha256: sha256(&program),
        size: program.len(),
        interpreter: "bash".to_owned(),
        before_key: vec![OPTION.to_owned()],
        key: TOKEN.to_owned(),
        options: Vec::new(),
        proof: Proof {
            file: REGISTERED.to_owned(),
            program: Some(DOCKER.to_owned()),
            services: [DOCKER, SERVICE].map(str::to_owned).into(),
            last_word: None,
        },
        log: None,
        minutes: MINUTES,
    })]))
}
