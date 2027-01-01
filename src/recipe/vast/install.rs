//! Vast's own installer, as a step of setup.
//!
//! hostmux keeps no copy of it and says what it does in Vast's words. What it takes for granted
//! about it is in `docs/installers.md`.

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use super::{MACHINES, NAME, NUMBER_FILE, SOFTWARE, TITLE};
use crate::digest::sha256;
use crate::engine::change::Change;
use crate::engine::host::{Found, HostError, Look};
use crate::engine::installer::{Installer, Proof};
use crate::engine::{Phase, Probe, Step, work};
use crate::recipe::base::{
    is_begun, needs_x86_64, no_docker_unseen, no_half, no_snap, signed_source_of,
};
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
/// What Vast's installer starts at its end and leaves behind, and its log.
const SELF_TEST: &str = "/var/lib/vastai_kaalia/start_self_test.sh";
const SELF_TESTS_LOG: &str = "/var/lib/vastai_kaalia/self_test.log";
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

/// How far Vast's software is there, by what can be seen of it.
enum Stands {
    /// All of it runs, and its service has reached Vast.
    Works,
    /// All of it runs, and nothing says that its service has reached Vast.
    Runs,
    /// Its service runs, or has reached Vast before, and these are missing now.
    Lacks(Vec<String>),
    /// It never got that far.
    Not,
}

/// Looks at the machine's number, Docker, both services and the log of Vast's. What works or has
/// worked is the host's, whatever became of an installer: none is run over it.
fn stands(look: &dyn Look) -> Result<Stands, HostError> {
    let runs = |name| Ok::<_, HostError>(look.service(name)?.is_active);
    let is_running = runs(SERVICE)?;
    let mut missing = Vec::new();
    if !matches!(look.find(NUMBER_FILE)?, Found::File(_)) {
        missing.push(format!("{NUMBER_FILE} is not there"));
    }
    if !look.has_command(DOCKER) {
        missing.push(format!("there is no `{DOCKER}`"));
    }
    if !runs(DOCKER)? {
        missing.push(format!("the service `{DOCKER}` does not run"));
    }
    if !is_running {
        missing.push(format!("the service `{SERVICE}` does not run"));
    }
    let has_sent = has_sent(look);
    Ok(match (missing.is_empty(), has_sent) {
        (true, Ok(true)) => Stands::Works,
        // One that cannot be read says nothing.
        (true, _) => Stands::Runs,
        (false, _) if is_running => Stands::Lacks(missing),
        (false, has_sent) => match has_sent? {
            true => Stands::Lacks(missing),
            false => Stands::Not,
        },
    })
}

/// Whether Vast's service said in its log that it sends, which is the installer's own last test.
/// The log grows, and it says so soon and again and again.
fn has_sent(look: &dyn Look) -> Result<bool, HostError> {
    let has = |end: &Vec<u8>| end.windows(SENDS.len()).any(|it| it == SENDS);
    Ok(look.both_ends(SERVICES_LOG)?.iter().any(has))
}

/// Whether the installer is to be run.
pub(super) fn is_due(look: &dyn Look, is_begun: bool) -> bool {
    (is_begun || !is_there(look)) && matches!(stands(look), Ok(Stands::Not))
}

/// The process that Vast's self-test runs as, which its installer starts and leaves behind.
///
/// Whoever can start a program can give it any name and any words. So it counts only if it is a
/// shell, runs as root in every respect, and is in no container, where a renter can be root.
pub(super) fn self_test(look: &dyn Look) -> Result<Option<String>, HostError> {
    let is_number = |name: &String| name.bytes().all(|byte| byte.is_ascii_digit());
    let mut all = look.entries("/proc")?.into_iter().filter(is_number);
    // One that ended meanwhile, or that cannot be read, is not it, and the next one can be.
    Ok(all.find(|number| is_self_test(look, number)))
}

fn is_self_test(look: &dyn Look, number: &str) -> bool {
    let read = |name: &str| match look.find(&format!("/proc/{number}/{name}")) {
        Ok(Found::File(file)) => Some(file.bytes),
        _ => None,
    };
    // Its arguments have a key among them.
    let Some(line) = read("cmdline") else {
        return false;
    };
    if line.split(|byte| *byte == 0).nth(1) != Some(SELF_TEST.as_bytes()) {
        return false;
    }
    let status = read("status").unwrap_or_default();
    let status = String::from_utf8_lossy(&status);
    let numbers = |name: &str| -> Vec<&str> {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap_or_default().split_ascii_whitespace().collect()
    };
    // The real one, the effective one and two more. In a container it has a second number.
    let is_roots = numbers("Uid:") == ["0"; 4] && numbers("NSpid:").len() == 1;
    // `sudo` that waits for the password of an ordinary user is root's too, and is no shell. What
    // a program calls itself says nothing, and its file does.
    let program = look.leads_to(&format!("/proc/{number}/exe"));
    let program = program.ok().flatten().unwrap_or_default();
    let program = program.strip_suffix(" (deleted)").unwrap_or(&program);
    is_roots && matches!(program, "/usr/bin/bash" | "/bin/bash")
}

/// What the host is told while it runs.
pub(super) fn says_it_tests(number: &str) -> String {
    format!(
        "Vast's self-test still runs, as process {number}. Vast's installer started it. It LISTS \
         THIS MACHINE FOR RENT on Vast for up to three hours and then ends the listing, also one \
         that you make meanwhile. Do not list this machine before it has ended, which `ps -p \
         {number}` shows. Then run this again. What it did is in {SELF_TESTS_LOG}"
    )
}

/// What an installer that failed left of Docker's, for a host who goes on without Vast.
pub(super) fn left_aside(look: &dyn Look) -> Option<String> {
    let is_there = look.about(MOVED_ASIDE).is_ok_and(|it| it.is_some());
    is_there.then(|| {
        format!(
            "Vast's installer moved what Docker had before to {MOVED_ASIDE} and did not bring it \
             back. Images, containers and volumes in it are not in Docker now. hostmux leaves it \
             there: look at what is in it before you delete it, and at what Vast's installer wrote \
             into /etc/fstab"
        )
    })
}

/// Whether Vast names a renter's container so.
fn is_renters(name: &str) -> bool {
    let number = name.strip_prefix("C.").unwrap_or_default();
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// Why no installer is run beside containers. Whoever reads it must not remove a renter's.
fn says_whose(containers: &BTreeSet<String>, is_begun: bool) -> Option<String> {
    let renters = containers.iter().find(|name| is_renters(name));
    let name = renters.or(containers.first())?;
    let whose = match renters {
        Some(_) => {
            "It has the name of a renter's on Vast. NEVER REMOVE A RENTER'S CONTAINER: their \
                    work is in it"
        }
        None => {
            "One can be a renter's: Vast names those `C.` and a number. NEVER REMOVE A \
                 RENTER'S CONTAINER: their work is in it"
        }
    };
    let begun = match is_begun {
        true => format!(
            ". If {MACHINES} shows this machine as one that works, `sudo hostmux uninstall` forgets \
             that the installer began, and setup then takes Vast's software as it is"
        ),
        false => String::new(),
    };
    Some(format!(
        "There are containers here, one of them {name}. {whose}. Vast's installer stops Docker and \
         moves its files, so it is not run beside any. Look in {MACHINES} whether somebody rents \
         this machine, and wait until they have gone. What is surely your own you can move to \
         another machine or remove{begun}"
    ))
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
               Vast's own command (https://cloud.vast.ai/host/setup/). Ten minutes after its end that \
               self-test LISTS THIS MACHINE FOR RENT under your account, for up to three hours, \
               and then ends the listing, also one that you made meanwhile. Do not list this \
               machine before it has ended. Setup waits for it"
                .to_owned(),
        risks: Vec::new(),
        cannot_be_undone: Some(
            "hostmux cannot undo what Vast's installer did. Vast has a script that removes its \
             software (https://docs.vast.ai/host/hosting-overview). NEVER RUN THAT WHILE A RENTER \
             IS ON THIS MACHINE: wait until nobody rents it, which Vast's console shows. What \
             became of the disks is yours to put back"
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
    if is_software_there && !is_begun && is_there(look) {
        return Ok(Probe::Satisfied);
    }
    let stands = stands(look).map_err(unknown)?;
    if matches!(stands, Stands::Works) {
        return Ok(Probe::Satisfied);
    }
    if let Some(number) = self_test(look).map_err(unknown)? {
        return blocked(says_it_tests(&number));
    }
    match stands {
        Stands::Works | Stands::Not => {}
        Stands::Runs if !is_begun => return Ok(Probe::Satisfied),
        Stands::Runs => {
            return blocked(format!(
                "Vast's software runs here: this machine has its number, and Docker and Vast's service \
                 run. hostmux did not see its installer finish, and {SERVICES_LOG} does not say yet \
                 that the service has reached Vast. So hostmux cannot tell whether all of it is done. It \
                 does not run the installer again, and the containers here stay as they are. If the \
                 installer ended only now, wait some minutes and run setup again. If {MACHINES} shows \
                 this machine as one that works, run `sudo hostmux uninstall`, which forgets that the \
                 installer began and leaves Vast's software and every container, and then setup, which \
                 makes hostmux's own changes again. If Vast does not show it so, and nobody rents it, \
                 run Vast's command yourself, as its console says, and then setup"
            ));
        }
        Stands::Lacks(missing) => {
            return blocked(format!(
                "Vast's software is here and runs, or its log says that it has reached Vast, so \
                 hostmux does not run Vast's installer over it. But {}. `systemctl status {SERVICE} \
                 {DOCKER}` says why a service does not run, and `sudo systemctl start {DOCKER} \
                 {SERVICE}` starts both. Then run setup again. If that does not help, look in \
                 {MACHINES}. Once nobody rents this machine you can run Vast's command yourself, as \
                 its console says, and then setup",
                missing.join(", and ")
            ));
        }
    }
    // Also beside a `docker` that is there: that one says nothing of the snap's containers.
    no_snap(look)?;
    // Vast's installer calls apt, which finishes whatever is there in part.
    let packages = look.packages().map_err(unknown)?;
    no_half(look, &packages)?;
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
        if let Some(why) = says_whose(&containers, is_begun) {
            return blocked(why);
        }
    } else {
        no_docker_unseen(look)?;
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
        before_key: Vec::new(),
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
