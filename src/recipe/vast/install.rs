//! Vast's own installer, as a step of setup.
//!
//! hostmux keeps no copy of it and says what it does in Vast's words. What it takes for granted
//! about it is in `docs/installers.md`.

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, PoisonError};

use super::{MACHINES, NAME, NUMBER_FILE, SOFTWARE, TITLE};
use crate::digest::sha256;
use crate::engine::change::Change;
use crate::engine::host::{Found, HostError, Look};
use crate::engine::installer::{Installer, Proof};
use crate::engine::{Phase, Probe, Step, work};
use crate::recipe::base::{is_begun, needs_x86_64, signed_source_of};
use crate::recipe::{Choice, Install};
use crate::secret::Secret;

/// The step.
pub(super) const STEP: &str = "install-vast";
/// The name of the command from Vast's console in the answers file.
pub(super) const COMMAND: &str = "install_command";
/// The service of Vast's software.
const SERVICE: &str = "vastai";
/// The program that Vast's installer brings, without which none of its containers can start.
const DOCKER: &str = "docker";
/// What it says last, and only if nothing went wrong. It registers the machine long before its
/// end, and ends with status 0 after most failures.
const LAST_WORD: &str = "finish";
/// The log that it writes where it runs. The reason of a failure is only there.
const LOG: &str = "vast_host_install.log";
/// The log of Vast's service, and what is in it once the service has reached Vast.
const SERVICES_LOG: &str = "/var/lib/vastai_kaalia/kaalia.log";
const SENDS: &[u8] = b"sending";
/// Where it puts what Docker had, until that is copied.
const MOVED_ASIDE: &str = "/var/lib/docker-temporarily-renamed";
/// How many ports Vast wants for each GPU at the least.
const PORTS_FOR_A_GPU: usize = 5;
/// How long it may take. Vast speaks of 15 minutes, and it fetches large images.
const MINUTES: u64 = 90;
/// What the installer calls without looking whether it is there.
const NEEDS: &[&str] = &["python3", "wget", "curl", "lsb_release"];

/// The two forms of the command that hostmux takes, as Vast's console copies them, with what
/// comes before the key and after it. What clears the shell's history may be left out.
const FORMS: [(&str, &str); 2] = [
    (
        "wget https://s3.amazonaws.com/public.vast.ai/host-installer-wizard-linux-x86_64 -O \
         install-wizard; sudo chmod +x ./install-wizard; wget https://console.vast.ai/install -O \
         install; sudo ./install-wizard --installer-path ./install --api-key ",
        "",
    ),
    (
        "wget https://console.vast.ai/install -O install; sudo python3 install ",
        " --interactive",
    ),
];
const CLEARS_HISTORY: &str = "; history -d $((HISTCMD-1))";

/// What Vast's installer was when it was fetched. The plan shows it, and it is what is run.
pub(super) type Fetched = Arc<Mutex<Option<Vec<u8>>>>;

/// Takes the key out of the command that Vast's console gives. Nothing else of it is used: what
/// hostmux runs is written here and not there. No message repeats any of it.
pub(super) fn key_of(text: &str) -> Result<Secret, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let text = words.join(" ");
    let text = text.trim_end_matches(';').trim_end();
    let text = text.strip_suffix(CLEARS_HISTORY).unwrap_or(text);
    let text = text.trim_end_matches(';').trim_end();
    if text.contains("--no-docker") {
        return Err(
            "this is Vast's command for a machine whose Docker is set up by hand, with \
             `--no-docker`. hostmux does not run that one. Run it yourself as Vast's console says, \
             and run setup again: it goes on after it"
                .to_owned(),
        );
    }
    let mut forms = FORMS.iter();
    let key = forms.find_map(|(before, after)| text.strip_prefix(before)?.strip_suffix(after));
    let Some(key) = key else {
        return Err(
            "this is not the command that Vast's console gives for a new machine. Copy all of it \
             with the button beside it (https://cloud.vast.ai/host/setup/), and change nothing. \
             If Vast has changed its command, run it yourself, and run setup again: it goes on \
             after it"
                .to_owned(),
        );
    };
    if key.ends_with("...") || key.contains('<') {
        return Err(
            "the key in this command is cut short, as the page shows it. Copy it with the button \
             beside it, which has all of it"
                .to_owned(),
        );
    }
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    if !(16..=256).contains(&key.len()) || !key.bytes().all(is_plain) || key.starts_with('-') {
        return Err(
            "what is in the place of the key in this command does not look like one".to_owned(),
        );
    }
    Secret::new(key).map_err(str::to_owned)
}

/// Whether Vast's software is there, as far as its steps are not to install it. Its directory is
/// one of the first things that its installer makes, so an installer that failed, a host's own
/// run of it too, leaves that without Docker.
fn is_there(look: &dyn Look) -> bool {
    // What cannot be told is for the steps that look at it.
    !matches!(look.about(SOFTWARE), Ok(None)) && look.has_command(DOCKER)
}

/// Whether an installer that did not end well left a machine that works, or somebody finished
/// it. Its own last test is that the service said that it sends, and it starts that only after
/// Docker has passed all others. Without that it is run again.
fn works(look: &dyn Look) -> Result<bool, HostError> {
    let sends = match look.find(SERVICES_LOG) {
        Ok(Found::File(file)) => file.bytes.windows(SENDS.len()).any(|it| it == SENDS),
        _ => false,
    };
    Ok(sends
        && matches!(look.find(NUMBER_FILE)?, Found::File(_))
        && look.has_command(DOCKER)
        && look.service(DOCKER)?.is_active
        && look.service(SERVICE)?.is_active)
}

/// Whether the step has something to do.
pub(super) fn is_due(look: &dyn Look, is_begun: bool) -> bool {
    match is_begun {
        true => !works(look).unwrap_or(false),
        false => !is_there(look),
    }
}

/// Fetches the installer, or gives what was fetched already.
pub(super) fn program(fetched: &Fetched, address: &str) -> Result<Vec<u8>, String> {
    let mut fetched = fetched.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(program) = &*fetched {
        return Ok(program.clone());
    }
    let program = crate::adapter::vast::fetch_installer(address)?;
    *fetched = Some(program.clone());
    Ok(program)
}

/// Has the next plan fetch it again.
pub(super) fn forget(fetched: &Fetched) {
    *fetched.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The step, and whether Vast's software is there without it.
pub(super) fn install(
    fetched: &Fetched,
    address: &str,
    choice: Option<&Choice>,
    look: &dyn Look,
) -> Install {
    let ports = choice.and_then(|choice| choice.ports);
    let (fetched, address) = (fetched.clone(), address.to_owned());
    let step = Step {
        id: STEP.to_owned(),
        marketplace: Some(NAME.to_owned()),
        phase: Phase::Install,
        says:
            "Run Vast's own installer, which puts Vast's software on this machine and registers it \
               with your account. Vast: \"The installer will install Docker, nvidia-ctk, and other \
               related packages automatically.\" It CHANGES DOCKER'S STORAGE AND YOUR DISKS: it \
               moves /var/lib/docker to an XFS area of its own, for which it makes a partition in \
               free space of a disk, and Vast: \"If there is no empty partition or not enough free \
               space, the installer will create a loopback (emulated) XFS partition as a \
               fallback.\" It writes /etc/fstab and the settings of Docker, containerd and apt, \
               makes the user vastai_kaalia, who may do everything that root can, and starts \
               Docker again. If it fails, it sends logs of this machine to Vast. While it runs, \
               and while the self-test that it starts goes on after its end, your key for it is in \
               the machine's list of processes, where whoever is logged in can see it, as with \
               Vast's own command (https://cloud.vast.ai/host/setup/)"
                .to_owned(),
        risks: Vec::new(),
        cannot_be_undone: Some(
            "hostmux cannot undo what Vast's installer did. Vast has a script that removes its \
             software (https://docs.vast.ai/host/hosting-overview), and what became of the disks \
             is yours to put back"
                .to_owned(),
        ),
        listing: None,
        probe: Box::new(move |look, record| {
            probe(look, is_begun(record, STEP), ports, &|| {
                program(&fetched, &address)
            })
            .unwrap_or_else(|why| why)
        }),
    };
    Install {
        step,
        is_there: is_there(look),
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
    ports: Option<(u16, u16)>,
    program: &dyn Fn() -> Result<Vec<u8>, String>,
) -> Result<Probe, Probe> {
    if let Some(number) = work::still_runs(look).map_err(unknown)? {
        return blocked(work::says_it_runs(&number));
    }
    let is_software_there = look.about(SOFTWARE).map_err(unknown)?.is_some();
    if (is_software_there && !is_begun && is_there(look)) || works(look).map_err(unknown)? {
        return Ok(Probe::Satisfied);
    }
    if look.about(MOVED_ASIDE).map_err(unknown)?.is_some() {
        return blocked(format!(
            "an earlier run of Vast's installer moved Docker's files to {MOVED_ASIDE} and did not \
             bring them back. Look at what is in it. Delete it if you need nothing of it, or move \
             it to another place, and run setup again. Vast's installer would leave it there"
        ));
    }
    needs_x86_64(look, "Vast's software")?;
    let mut missing = NEEDS.iter().filter(|name| !look.has_command(name));
    if let Some(name) = missing.next() {
        return blocked(format!(
            "Vast's installer needs `{name}`, which is not there. Install what it needs with `sudo \
             apt-get install python3 python3-requests wget curl lsb-release`, and run setup again"
        ));
    }
    let packages = look.packages().map_err(unknown)?;
    if !packages.contains_key("python3-requests") {
        return blocked(
            "Vast's installer needs Python's `requests`. Install it with `sudo apt-get install \
             python3-requests`, and run setup again",
        );
    }
    let docker = "https://download.docker.com/linux/ubuntu";
    if let Some(path) = signed_source_of(look, docker)? {
        return blocked(format!(
            "{path} names Docker's package source with a key of its own. Vast's installer adds the \
             same source without one, and apt works with neither then. Remove the file, for example \
             with `sudo rm {path}`, and run setup again. Docker stays installed"
        ));
    }
    if look.has_command(DOCKER) {
        let containers = look.containers().map_err(unknown)?;
        if let Some(name) = containers.first() {
            return blocked(format!(
                "There are containers here, one of them {name}. Vast's installer stops Docker and \
                 moves its files. Remove the containers first, or move them to another machine"
            ));
        }
    }
    let gpus = look.gpus().map_err(unknown)?.len();
    let Some((first, last)) = ports else {
        return blocked(
            "Vast's installer needs a range of open ports. Give it as `marketplaces.vast.ports` in \
             the answers, for example 40000-40200",
        );
    };
    let count = usize::from(last - first) + 1;
    if count < PORTS_FOR_A_GPU * gpus {
        return blocked(format!(
            "{first}-{last} are {count} ports, and Vast wants at least {PORTS_FOR_A_GPU} for each \
             of the {gpus} GPUs"
        ));
    }
    let program = program().map_err(Probe::Unknown)?;
    Ok(Probe::Needed(vec![Change::Installer(Installer {
        marketplace: NAME.to_owned(),
        title: TITLE.to_owned(),
        address: "https://console.vast.ai/install".to_owned(),
        sha256: sha256(&program),
        size: program.len(),
        interpreter: "python3".to_owned(),
        key: COMMAND.to_owned(),
        options: ["--ports".to_owned(), first.to_string(), last.to_string()].into(),
        proof: Proof {
            file: NUMBER_FILE.to_owned(),
            program: Some(DOCKER.to_owned()),
            services: [DOCKER, SERVICE].map(str::to_owned).into(),
            last_word: Some(LAST_WORD.to_owned()),
        },
        log: Some(LOG.to_owned()),
        minutes: MINUTES,
    })]))
}

/// What a host is asked for the ports.
pub(super) fn asks_for_ports(gpus: usize) -> String {
    let least = PORTS_FOR_A_GPU * gpus.max(1);
    format!(
        "Vast's installer needs a range of ports that are open to the internet for TCP and UDP, \
         also in your router, and that nothing else uses: at least {least} here, and Vast \
         recommends 100 for each GPU. Vast: \"You can still list a machine without open ports, but \
         it is unlikely to get rentals.\" Which range, for example 40000-40200? {MACHINES} shows \
         later whether they are open."
    )
}
