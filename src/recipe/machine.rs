//! The machine's own recipe: what has to be there, what lets marketplaces share
//! it, and the coordinator.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::asking::ComesUp;
use super::base::DRIVER_IN_USE;
use super::goes_by::GoesBy;
use super::{At, Choices, Kept, REPAIR, Recipe, Setting, asking, start};
use crate::coordinator::book;
use crate::engine::change::{Change, DOCKER_DIRECTORY, configuration, fits};
pub use crate::engine::change::{
    DOCKER, NAME, NEWER, RUNTIME, RUNTIME_PROGRAM, SETTINGS_DIRECTORY, UNIT,
};
use crate::engine::entry::{self, Standing};
use crate::engine::host::{Found, HostError, Kind, Look, Reload, group, user};
use crate::engine::record::{Record, State, Stranger};
use crate::engine::{Phase, Probe, SERVICE_STEP, Step};
use crate::machine::PATH;
use crate::service::{self, CheckSetting};

pub use crate::engine::program::PROGRAM;

/// What that file holds.
pub(super) const UNIT_TEXT: &str = include_str!("../../packaging/hostmux.service");
/// The directories that the program is in. Whoever can change one of them can put
/// another program in its place.
const ABOVE_PROGRAM: &[&str] = &["/", "/usr", "/usr/local", "/usr/local/bin"];
/// The same for NVIDIA's runtime, which Docker starts as root.
const ABOVE_RUNTIME: &[&str] = &["/", "/usr", "/usr/bin"];
/// The versions of Ubuntu that hostmux is meant for.
const SYSTEMS: &[&str] = &["22.04", "24.04"];
const NEEDS_UBUNTU: &str = "hostmux needs Ubuntu 22.04 or 24.04";
/// The free space it wants for its records, in bytes. A full disk stops every
/// hold.
const FREE: u64 = 1 << 30;

/// The machine's recipe, for one run.
#[derive(Clone, Debug, Default)]
pub struct Machine {
    /// The chosen marketplaces whose agent starts containers with NVIDIA's own runtime.
    pub need_runtime: Vec<String>,
    /// The TCP ports that the chosen marketplaces need, each with the path that is
    /// there once the marketplace's software is installed.
    pub ports: BTreeMap<u16, Option<String>>,
    /// What the chosen marketplaces add to the settings.
    pub settings: Vec<Setting>,
    /// The steps that the coordinator looks at again.
    pub checks: Vec<CheckSetting>,
    /// Whether this build can look for a newer version of itself.
    pub can_look: bool,
    /// What keeps the coordinator from coming up with what is on the disk now, if anything does.
    pub kept_down_by: Option<String>,
}

/// What that file holds if it may.
pub const MAY_LOOK: &str = "yes\n";

/// The step that looks whether the driver answers.
pub(super) const DRIVER_STEP: &str = "machine-driver";
const RUNTIME_STEP: &str = "machine-runtime";
const USER_STEP: &str = "machine-user";
/// The step that writes the coordinator's settings.
pub const SETTINGS_STEP: &str = "machine-settings";

/// The machine's own steps of [`Phase::Coexist`].
#[must_use]
pub fn kept() -> Vec<Kept> {
    let kept = |step, says, probe| Kept {
        step,
        phase: Phase::Coexist,
        says,
        fix: REPAIR,
        probe,
    };
    vec![
        kept(
            RUNTIME_STEP,
            "Give NVIDIA's own runtime a second name in Docker, so that a marketplace's agent can \
             use it beside another marketplace's software",
            runtime,
        ),
        kept(
            USER_STEP,
            "Make the system user hostmux, which the coordinator runs as",
            |look, _| the_user(look),
        ),
        kept(
            "machine-service",
            "Install the coordinator's service. It runs as the user hostmux in the group docker, \
             through which it reads the containers. Whoever is in that group can do on this \
             machine what root can",
            service_files,
        ),
    ]
}

impl Machine {
    /// The step that keeps what the host said to a look for a newer version, if they were
    /// asked.
    fn newer(&self, choices: &Choices) -> Option<Step> {
        let may_look = choices.look_for_newer_version.filter(|_| self.can_look)?;
        let (says, text) = match may_look {
            true => (
                "Keep that `status` may ask GitHub whether there is a newer version",
                MAY_LOOK,
            ),
            false => ("Keep that `status` looks for no newer version", "no\n"),
        };
        Some(step(
            "machine-newer",
            Phase::Settings,
            says,
            move |look, record| {
                // It does not look without the file.
                if !may_look && look.find(NEWER) == Ok(Found::Nothing) {
                    return Probe::Satisfied;
                }
                // The coordinator never reads it.
                let file = file(NEWER, text, 0o644, "root", Reload::Coordinator);
                needed(own_file(look, record, &file, &Ok(())).map(|it| it.into_iter().collect()))
            },
        ))
    }

    /// Its own steps that these choices need.
    fn needed(&self) -> impl Iterator<Item = Kept> {
        let needs_runtime = !self.need_runtime.is_empty();
        let kept = kept().into_iter();
        kept.filter(move |kept| kept.step != RUNTIME_STEP || needs_runtime)
    }

    /// The same for the coordinator, each with the marketplaces that need it. None are
    /// named for one that every marketplace needs.
    pub(super) fn checks(&self) -> Vec<CheckSetting> {
        let checks = self.needed().map(|kept| CheckSetting {
            step: kept.step.to_owned(),
            marketplaces: match kept.step {
                RUNTIME_STEP => self.need_runtime.clone(),
                _ => Vec::new(),
            },
        });
        checks.collect()
    }
}

fn step(
    id: &str,
    phase: Phase,
    says: &str,
    probe: impl Fn(&dyn Look, &Record) -> Probe + 'static,
) -> Step {
    Step {
        id: id.to_owned(),
        marketplace: None,
        phase,
        says: says.to_owned(),
        risks: Vec::new(),
        cannot_be_undone: None,
        listing: None,
        probe: Box::new(probe),
    }
}

impl Recipe for Machine {
    fn marketplace(&self) -> Option<&str> {
        None
    }

    fn steps(&self, choices: &Choices, _: At<'_>) -> Vec<Step> {
        let condition = |id, says, probe: fn(&dyn Look) -> Probe| {
            step(id, Phase::PreFlight, says, move |look, _| probe(look))
        };
        let ports = self.ports.clone();
        let comes_up: ComesUp = self.kept_down_by.clone().map_or(Ok(()), Err);
        let settings = settings_text(choices, &self.settings, &self.checks);
        let mut steps = vec![
            condition(
                "machine-system",
                "The system is Ubuntu 22.04 or 24.04 with systemd",
                system,
            ),
            condition(DRIVER_STEP, "NVIDIA's driver answers", driver),
            condition(
                "machine-docker",
                "Docker runs as a service of the system",
                docker,
            ),
            condition(
                "machine-disk",
                "There is 1 GB free for hostmux's records",
                disk,
            ),
            step(
                "machine-ports",
                Phase::PreFlight,
                "The ports that the chosen marketplaces need are free",
                move |look, _| free_ports(look, &ports),
            ),
            condition(
                "machine-program",
                "This program is where the service starts it, and only root can change it",
                program,
            ),
        ];
        steps.extend(self.needed().map(|kept| kept.as_step(None)));
        steps.extend([
            // Before the settings, without which no coordinator starts. So if there are
            // settings, there was a file of holds.
            step(
                "machine-holds",
                Phase::Coexist,
                "Make the file in which the coordinator keeps who has each GPU",
                holds,
            ),
            // After the keys: a coordinator that starts again finds each file that
            // its settings name.
            step(
                SETTINGS_STEP,
                Phase::Settings,
                "Write the coordinator's settings",
                move |look, record| {
                    let file = file(
                        service::SETTINGS,
                        &settings,
                        0o640,
                        NAME,
                        Reload::Coordinator,
                    );
                    needed(
                        own_file(look, record, &file, &comes_up).map(|it| it.into_iter().collect()),
                    )
                },
            ),
            step(SERVICE_STEP, Phase::Start, "Start the coordinator", running),
        ]);
        steps.extend(self.newer(choices));
        steps
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        None
    }
}

/// The coordinator's settings for these choices.
pub(super) fn settings_text(
    choices: &Choices,
    settings: &[Setting],
    checks: &[CheckSetting],
) -> String {
    let (mut watched, mut cooperating) = (Vec::new(), Vec::new());
    for setting in settings {
        match setting {
            Setting::Watched(entry) => watched.push(entry.clone()),
            Setting::Cooperating(entry) => cooperating.push(entry.clone()),
        }
    }
    let settings: Value = json!({
        "format": 1,
        "priority": choices.priority,
        "cooperating": cooperating,
        "watched": watched,
        "checks": checks,
    });
    format!("{settings:#}\n")
}

/// The version of Ubuntu that this is, if hostmux is meant for it.
pub(super) fn release_of(look: &dyn Look) -> Result<String, Probe> {
    // On a stock machine the first one is a link to the second one, and hostmux
    // follows no link.
    let found = match look.find("/etc/os-release") {
        Ok(Found::Other | Found::Nothing) => look.find("/usr/lib/os-release"),
        found => found,
    };
    let text = match found {
        Ok(Found::File(file)) => String::from_utf8_lossy(&file.bytes).into_owned(),
        Ok(_) => return Err(Probe::Blocked(NEEDS_UBUNTU.to_owned())),
        Err(error) => return Err(Probe::Unknown(format!("the system's os-release: {error}"))),
    };
    let value = |name: &str| {
        let mut fields = text.lines().filter_map(|line| line.split_once('='));
        let field = fields.find(|(field, _)| *field == name);
        field.map(|(_, value)| value.trim_matches('"').to_owned())
    };
    let release = value("VERSION_ID").filter(|version| SYSTEMS.contains(&version.as_str()));
    match release {
        Some(release) if value("ID").as_deref() == Some("ubuntu") => Ok(release),
        _ => Err(Probe::Blocked(NEEDS_UBUNTU.to_owned())),
    }
}

fn system(look: &dyn Look) -> Probe {
    if let Err(why) = release_of(look) {
        return why;
    }
    if !look.has_command("systemctl") {
        return Probe::Blocked(format!(
            "there is no `systemctl` in {PATH}. hostmux needs systemd to run its service"
        ));
    }
    Probe::Satisfied
}

fn driver(look: &dyn Look) -> Probe {
    if !look.has_command("nvidia-smi") {
        return Probe::Blocked(format!(
            "there is no `nvidia-smi` in {PATH}. `hostmux setup` offers to install NVIDIA's driver"
        ));
    }
    match look.gpus() {
        Ok(_) => Probe::Satisfied,
        Err(_) if look.find(DRIVER_IN_USE) == Ok(Found::Nothing) => Probe::Blocked(
            "NVIDIA's driver is installed, and the machine does not use it yet. Start the machine \
             again, for example with `sudo reboot`, and run setup again. hostmux never does that \
             itself. If it stays so after that, `sudo dmesg | grep -i nvidia` can say why"
                .to_owned(),
        ),
        Err(error) => Probe::Unknown(format!("the GPUs cannot be read: {error}")),
    }
}

fn docker(look: &dyn Look) -> Probe {
    if !look.has_command("docker") {
        return Probe::Blocked(format!(
            "there is no `docker` in {PATH}. `hostmux setup` offers to install Docker, and says what \
             is in the way if it is there as a snap"
        ));
    }
    match look.service("docker") {
        Err(error) => return Probe::Unknown(format!("Docker's service: {error}")),
        Ok(docker) if !docker.is_active => {
            let why = "Docker does not run as the service `docker`. Start it with `systemctl start \
                       docker`. hostmux does not work with Docker from a snap or without root";
            return Probe::Blocked(why.to_owned());
        }
        Ok(_) => {}
    }
    match group(look, "docker") {
        Err(error) => return Probe::Unknown(error.0),
        Ok(None) => {
            let why = "there is no group `docker`, through which the coordinator reads containers";
            return Probe::Blocked(why.to_owned());
        }
        Ok(Some(_)) => {}
    }
    match look.docker_runtimes() {
        Ok(_) => Probe::Satisfied,
        Err(error) => Probe::Unknown(format!("Docker: {error}")),
    }
}

fn disk(look: &dyn Look) -> Probe {
    match look.free_space(service::STATE_DIRECTORY) {
        Ok(free) if free >= FREE => Probe::Satisfied,
        Ok(free) => Probe::Blocked(format!(
            "there are {} MB free for {}. Make room for 1 GB",
            free >> 20,
            service::STATE_DIRECTORY
        )),
        Err(error) => Probe::Unknown(error.0),
    }
}

/// The TCP ports that something listens on.
fn listening(look: &dyn Look) -> Result<BTreeSet<u16>, String> {
    let mut ports = BTreeSet::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = match look.find(table) {
            Ok(Found::File(file)) => String::from_utf8_lossy(&file.bytes).into_owned(),
            // A machine without IPv6 has no second table.
            Ok(_) if table.ends_with('6') => continue,
            Ok(_) => return Err(format!("{table} is not there")),
            Err(error) => return Err(format!("{table}: {error}")),
        };
        for line in text.lines().skip(1).filter(|line| !line.trim().is_empty()) {
            let mut cells = line.split_whitespace();
            let local = cells.nth(1).and_then(|address| address.rsplit_once(':'));
            let port = local.and_then(|(_, port)| u16::from_str_radix(port, 16).ok());
            match (port, cells.nth(1)) {
                // The state of one that listens.
                (Some(port), Some("0A")) => drop(ports.insert(port)),
                (Some(_), Some(_)) => {}
                _ => return Err(format!("a line of {table} cannot be understood")),
            }
        }
    }
    Ok(ports)
}

fn free_ports(look: &dyn Look, needed: &BTreeMap<u16, Option<String>>) -> Probe {
    if needed.is_empty() {
        return Probe::Satisfied;
    }
    let taken = match listening(look) {
        Ok(taken) => taken,
        Err(why) => return Probe::Unknown(format!("which ports are free: {why}")),
    };
    let mut others = Vec::new();
    for (port, software) in needed.iter().filter(|(port, _)| taken.contains(port)) {
        // Once the marketplace's own software is there, it is what listens.
        match software.as_ref().map(|path| look.about(path)).transpose() {
            Ok(Some(Some(_))) => {}
            Ok(_) => others.push(port.to_string()),
            Err(error) => return Probe::Unknown(format!("whose the port {port} is: {error}")),
        }
    }
    let taken = others;
    match taken.is_empty() {
        true => Probe::Satisfied,
        false => Probe::Blocked(format!(
            "another program has the TCP port {}. `ss -ltnp` names it",
            taken.join(", ")
        )),
    }
}

pub(crate) fn program(look: &dyn Look) -> Probe {
    match place(look) {
        Probe::Satisfied => {}
        other => return other,
    }
    match look.is_this_program(PROGRAM) {
        Ok(true) => Probe::Satisfied,
        Ok(false) => Probe::Blocked(format!("{PROGRAM} is another build of hostmux. {}", fix())),
        Err(error) => Probe::Unknown(error.0),
    }
}

fn fix() -> String {
    format!(
        "Put it there with `install -o root -g root -m 755 <this program> {PROGRAM}` and run it \
         from there"
    )
}

/// Why a program that is reached through a link is not replaced, and what the host can do.
pub(crate) fn is_link(look: &dyn Look) -> Option<String> {
    let there = look.about(PROGRAM);
    // It was run a moment ago, so it is neither a pipe nor a device.
    let is_link = matches!(there, Ok(Some(it)) if it.kind == Kind::Other);
    is_link.then(|| {
        format!(
            "{PROGRAM} is a link, and hostmux replaces only a program that is there itself. Put \
             it there with `install -o root -g root -m 755 \"$(readlink -f {PROGRAM})\" \
             {PROGRAM}`, and run this again"
        )
    })
}

/// Whether a hostmux, this one or another, is where the service starts it, and only root can
/// change it.
pub(crate) fn place(look: &dyn Look) -> Probe {
    let fix = fix();
    for path in ABOVE_PROGRAM {
        match look.about(path) {
            Err(error) => return Probe::Unknown(format!("{path}: {error}")),
            Ok(Some(it)) if it.kind == Kind::Directory && it.is_roots_alone() => {}
            Ok(None) => return Probe::Blocked(format!("this program is not at {PROGRAM}. {fix}")),
            Ok(Some(_)) => {
                return Probe::Blocked(format!(
                    "others than root can change what is in {path}, and so replace {PROGRAM}. Make \
                     it a directory that belongs to root and that nobody else can write"
                ));
            }
        }
    }
    match look.about(PROGRAM) {
        Err(error) => Probe::Unknown(format!("{PROGRAM}: {error}")),
        Ok(Some(it)) if it.kind == Kind::File && !it.is_roots_alone() => {
            Probe::Blocked(format!("others than root can change {PROGRAM}. {fix}"))
        }
        Ok(Some(it)) if it.kind == Kind::File && it.mode & 0o111 == 0o111 => Probe::Satisfied,
        Ok(_) => Probe::Blocked(format!("this program is not at {PROGRAM}. {fix}")),
    }
}

/// Whether Docker has a runtime by itself.
fn is_dockers_own(runtime: &str) -> bool {
    runtime == "runc" || runtime.starts_with("io.containerd.")
}

fn runtime(look: &dyn Look, record: &Record) -> Probe {
    let blocked = |why: String| Probe::Blocked(format!("{DOCKER}: {why}. It was not touched"));
    for path in ABOVE_RUNTIME.iter().chain([&RUNTIME_PROGRAM]) {
        match look.about(path) {
            Err(error) => return Probe::Unknown(format!("{path}: {error}")),
            Ok(Some(it)) if !it.is_roots_alone() && it.kind != Kind::Other => {
                return Probe::Blocked(format!(
                    "others than root can change {path}, and Docker starts {RUNTIME_PROGRAM} as \
                     root. Make it belong to root and let nobody else write it"
                ));
            }
            Ok(_) => {}
        }
    }
    match look.about(RUNTIME_PROGRAM) {
        Ok(Some(it)) if it.kind == Kind::File && it.mode & 0o111 != 0 => {}
        Ok(_) => {
            return Probe::Blocked(format!(
                "NVIDIA's container toolkit is not installed: there is no program \
                 {RUNTIME_PROGRAM}"
            ));
        }
        Err(error) => return Probe::Unknown(format!("{RUNTIME_PROGRAM}: {error}")),
    }
    let has_directory = match look.find(DOCKER_DIRECTORY) {
        Ok(Found::Directory { .. }) => true,
        Ok(Found::Nothing) => false,
        Ok(_) => return Probe::Blocked("/etc/docker is no directory".to_owned()),
        Err(error) => return Probe::Unknown(format!("/etc/docker: {error}")),
    };
    if let Err(error) = look.find(DOCKER) {
        return Probe::Unknown(format!("{DOCKER}: {error}"));
    }
    let now = match configuration(look, DOCKER) {
        Ok(now) => now,
        Err(error) => return blocked(error.0),
    };
    let text = now.as_ref().map(|now| now.0.as_str());
    let has = match look.docker_runtimes() {
        Ok(has) => has,
        Err(error) => return Probe::Unknown(format!("Docker: {error}")),
    };
    let named = match entry::runtimes(text) {
        Ok(named) => named,
        Err(why) => return blocked(why),
    };
    match entry::standing(text, RUNTIME, RUNTIME_PROGRAM) {
        Err(why) => blocked(why),
        Ok(Standing::Different) => blocked(format!(
            "it has a runtime {RUNTIME} already, which is not NVIDIA's own"
        )),
        Ok(Standing::There) if has.contains(RUNTIME) => Probe::Satisfied,
        Ok(Standing::There) => match record.runtime(DOCKER, RUNTIME) {
            // A run was stopped before Docker read it.
            Some(change) => Probe::Needed(vec![change.clone()]),
            None => Probe::Blocked(format!(
                "someone added {RUNTIME} to {DOCKER}, and Docker has not read it. Have it read \
                 with `systemctl reload docker`"
            )),
        },
        Ok(Standing::Absent) => {
            // Docker drops the runtimes of its arguments when it reads a file again
            // that names some. Ours can be left in its memory from an earlier setup.
            let is_elsewhere =
                |name: &&String| !is_dockers_own(name) && *name != RUNTIME && !named.contains(name);
            if has.iter().any(|name| is_elsewhere(&name)) {
                return Probe::Blocked(format!(
                    "Docker has runtimes that are not in {DOCKER}, so they may come from its \
                     arguments. Docker would drop them when it reads the file again. Move them \
                     into the file first"
                ));
            }
            match entry::put_in(text, RUNTIME, RUNTIME_PROGRAM) {
                Err(why) => blocked(why),
                Ok((_, entry)) => {
                    let mut changes = Vec::new();
                    if !has_directory {
                        changes.push(Change::Directory {
                            path: DOCKER_DIRECTORY.to_owned(),
                            mode: 0o755,
                            owner: "root".to_owned(),
                        });
                    }
                    changes.push(Change::Runtime {
                        path: DOCKER.to_owned(),
                        entry,
                    });
                    Probe::Needed(changes)
                }
            }
        }
    }
}

fn the_user(look: &dyn Look) -> Probe {
    let (user, group) = match (user(look, NAME), group(look, NAME)) {
        (Ok(user), Ok(group)) => (user, group),
        (Err(error), _) | (_, Err(error)) => return Probe::Unknown(error.0),
    };
    if user.is_none() {
        return Probe::Needed(vec![Change::User {
            name: NAME.to_owned(),
            home: service::STATE_DIRECTORY.to_owned(),
            joins_group: group.is_some(),
        }]);
    }
    match fits(user.as_ref(), group.as_ref()) {
        true => Probe::Satisfied,
        // Without that user no coordinator runs, and only one that runs can end a hold.
        false if asking::may_keep_an_uninstall(look) => Probe::Blocked(format!(
            "there is a user {NAME} already, and it is not a system user that cannot log in, in a \
             group of its own name. An earlier setup or repair may have been stopped while it made \
             it. Rename it, or remove it with `userdel {NAME}`, and run this again, which makes it \
             anew. That ends no hold"
        )),
        false => Probe::Blocked(format!(
            "there is a user {NAME} already, and it is not a system user that cannot log in, in a \
             group of its own name. Rename or remove it, or run `hostmux uninstall` if an earlier \
             setup was stopped while it made it"
        )),
    }
}

/// A file of hostmux's own: `None` if it is as it should be.
fn own_file(
    look: &dyn Look,
    record: &Record,
    file: &Change,
    comes_up: &ComesUp,
) -> Result<Option<Change>, Probe> {
    let Change::File {
        path,
        text,
        mode,
        group: of,
        reload,
        ..
    } = file
    else {
        return Ok(None);
    };
    let there = match look.find(path) {
        Ok(Found::Nothing) => return Ok(Some(file.clone())),
        Ok(Found::File(there)) => there,
        Ok(_) => return Err(Probe::Blocked(format!("{path} is no plain file"))),
        Err(error) => return Err(Probe::Unknown(format!("{path}: {error}"))),
    };
    let gid = match of.as_str() {
        "root" => Some(0),
        name => match group(look, name) {
            Ok(group) => group.map(|group| group.gid),
            Err(error) => return Err(Probe::Unknown(error.0)),
        },
    };
    if there.bytes == text.as_bytes() {
        let is_as_made = there.mode == *mode && there.uid == 0 && Some(there.gid) == gid;
        // To write the same once more has it read.
        let again = || Change::File {
            path: path.clone(),
            text: text.clone(),
            mode: *mode,
            group: of.clone(),
            before: Some(text.clone()),
            reload: *reload,
        };
        match record.file(path, text) {
            // A run was stopped before what reads it read it, or someone changed
            // who can read it.
            Some((change, state)) if state == State::Started || !is_as_made => {
                return Ok(Some(change.clone()));
            }
            // The same if setup last wrote another text here, or was stopped before it had: what
            // reads it may still have that one, and somebody put this one back.
            _ if is_as_made
                && record
                    .last_text(path)
                    .is_some_and(|(last, state)| last != text || state == State::Started) =>
            {
                other_machine(path, text, record)?;
                return Ok(Some(again()));
            }
            // It started while somebody had others there, and says so.
            _ if is_as_made
                && path == service::SETTINGS
                && GoesBy::ask(look, &there.bytes) == GoesBy::Others =>
            {
                return Ok(Some(again()));
            }
            _ if is_as_made => return Ok(None),
            _ => {}
        }
    } else if record.wrote(path, &there.bytes) {
        return Ok(Some(Change::File {
            path: path.clone(),
            text: text.clone(),
            mode: *mode,
            group: of.clone(),
            before: Some(String::from_utf8_lossy(&there.bytes).into_owned()),
            reload: *reload,
        }));
    }
    if path == service::SETTINGS && would_lose_one_that_asks(&there.bytes, text) {
        return Err(Probe::Blocked(format!(
            "{path} is not as setup writes it, and lets the agent of a marketplace ask that setup \
             would leave out. {}",
            asking::keep(comes_up)
        )));
    }
    if path == service::SETTINGS && record.last_text(path).is_some() {
        let there = String::from_utf8_lossy(&there.bytes);
        if let Some(stranger) = record.not_from_setup(&there, text) {
            return Err(Probe::Blocked(edited(path, &stranger)));
        }
        // An old one that the host put back can be setup's own, which nothing says any more.
        return Err(Probe::Blocked(format!(
            "{path} is not as setup left it: it was changed since, or an old one was put back. Move \
             it away if nothing needs it, and `hostmux setup` writes it anew"
        )));
    }
    Err(Probe::Blocked(format!(
        "{path} is there, and setup did not write it or it was changed since. Move it away if \
         nothing needs it"
    )))
}

/// Whether some settings let a marketplace's agent ask that these would not.
fn would_lose_one_that_asks(there: &[u8], text: &str) -> bool {
    let wanted = service::entries(text.as_bytes()).unwrap_or_default();
    let there = service::entries(there).unwrap_or_default().into_iter();
    let mut there = there.filter(|it| !it.is_watched);
    there.any(|it| wanted.iter().all(|wanted| wanted.name != it.name))
}

/// Refuses the coordinator's settings if somebody put back ones with another number for this
/// machine than the one on which blocks may be left. If setup took them over, the only word on
/// those would go.
fn other_machine(path: &str, there: &str, record: &Record) -> Result<(), Probe> {
    if path != service::SETTINGS {
        return Ok(());
    }
    match record.other_machine_with_a_key(there) {
        None => Ok(()),
        Some(marketplace) => Err(Probe::Blocked(edited(
            path,
            &Stranger::Machine(marketplace),
        ))),
    }
}

/// Said of settings that somebody edited, and that setup would not have written anew without
/// forgetting where blocks may be.
fn edited(path: &str, stranger: &Stranger) -> String {
    match stranger {
        Stranger::Machine(marketplace) => format!(
            "{path} names this machine on `{marketplace}` with another number than setup did, and \
             hostmux may have left blocks on that one. Run `hostmux uninstall` first, which looks \
             at both, and then setup"
        ),
        Stranger::Marketplace(marketplace) => format!(
            "{path} has the coordinator watch `{marketplace}`, which setup did not write there. \
             Setup would forget it, and hostmux may have blocks there. Run `hostmux uninstall` \
             first, which looks there too, and then setup"
        ),
    }
}

fn file(path: &str, text: &str, mode: u32, group: &str, reload: Reload) -> Change {
    Change::File {
        path: path.to_owned(),
        text: text.to_owned(),
        mode,
        group: group.to_owned(),
        before: None,
        reload,
    }
}

fn needed(changes: Result<Vec<Change>, Probe>) -> Probe {
    match changes {
        Ok(changes) if changes.is_empty() => Probe::Satisfied,
        Ok(changes) => Probe::Needed(changes),
        Err(probe) => probe,
    }
}

/// systemd's file, and the directory for the settings and the keys.
fn service_files(look: &dyn Look, record: &Record) -> Probe {
    let mut changes = Vec::new();
    match look.find(SETTINGS_DIRECTORY) {
        Err(error) => return Probe::Unknown(format!("{SETTINGS_DIRECTORY}: {error}")),
        Ok(Found::Nothing) => changes.push(Change::Directory {
            path: SETTINGS_DIRECTORY.to_owned(),
            mode: 0o755,
            owner: "root".to_owned(),
        }),
        Ok(Found::Directory { mode, uid: 0, .. }) if mode & 0o022 == 0 && mode & 0o001 != 0 => {}
        Ok(Found::Directory { mode, uid: 0, .. }) if mode & 0o022 == 0 => {
            return Probe::Blocked(format!(
                "{SETTINGS_DIRECTORY} is there, and the coordinator's user cannot enter it. If it \
                 may, run `chmod 755 {SETTINGS_DIRECTORY}`"
            ));
        }
        Ok(_) => {
            return Probe::Blocked(format!(
                "{SETTINGS_DIRECTORY} is there, and is no directory that root alone can change"
            ));
        }
    }
    let unit = file(UNIT, UNIT_TEXT, 0o644, "root", Reload::Systemd);
    needed(own_file(look, record, &unit, &Ok(())).map(|unit| {
        changes.extend(unit);
        changes
    }))
}

/// Whether a coordinator can have run here before, by what survives the loss of its
/// directory: the settings, which are written after the first file of holds, and setup's
/// record that it started the service. An uninstall removes both, once nobody has a GPU.
///
/// # Errors
///
/// Fails if it cannot be told.
pub(crate) fn has_run(look: &dyn Look, record: &Record) -> Result<bool, HostError> {
    Ok(record.service(NAME).is_some() || look.about(service::SETTINGS)?.is_some())
}

/// The coordinator's file of holds. The first one is written here and nowhere else. One that
/// was there and is gone or damaged is never made up for by setup: it said who has a GPU.
fn holds(look: &dyn Look, record: &Record) -> Probe {
    let at = Change::Holds.place();
    let unknown = |error: HostError| Probe::Unknown(format!("{at}: {error}"));
    // One that runs has every hold in memory. Whether another would come up is asked before
    // each new start.
    match look.service(NAME) {
        Ok(service) if service.is_active => return Probe::Satisfied,
        Ok(_) => {}
        Err(error) => return Probe::Unknown(format!("the service {NAME}: {error}")),
    }
    match look.find(&at) {
        Err(error) => Probe::Unknown(start::unread(&at, &error)),
        Ok(Found::Nothing) => match has_run(look, record) {
            Err(error) => unknown(error),
            Ok(false) => Probe::Needed(vec![Change::Holds]),
            Ok(true) => Probe::Blocked(start::gone(&at)),
        },
        Ok(Found::File(file)) => match book::read_book(&file.bytes) {
            Ok(_) => Probe::Satisfied,
            Err(why) => Probe::Blocked(start::unusable(&at, &file.bytes, &why)),
        },
        Ok(_) => Probe::Blocked(start::no_file(&at)),
    }
}

fn running(look: &dyn Look, record: &Record) -> Probe {
    match look.service(NAME) {
        Err(error) => Probe::Unknown(format!("the service {NAME}: {error}")),
        Ok(is) if is.is_active && is.is_enabled => Probe::Satisfied,
        // How it was before setup first touched it is what an uninstall gives back.
        Ok(is) => Probe::Needed(vec![record.service(NAME).cloned().unwrap_or_else(|| {
            Change::Service {
                name: NAME.to_owned(),
                was_enabled: is.is_enabled,
                was_active: is.is_active,
            }
        })]),
    }
}

/// What Docker still knows of hostmux although no file names it, for the host. It
/// is not on the disk, and nothing has to be done about it.
#[must_use]
pub fn remembered(look: &dyn Look) -> Option<String> {
    let has = |runtimes: BTreeSet<String>| runtimes.contains(RUNTIME);
    let is_named = |text: &str| {
        entry::runtimes(Some(text)).is_ok_and(|names| names.iter().any(|name| name == RUNTIME))
    };
    let now = configuration(look, DOCKER).ok()?;
    if !look.docker_runtimes().is_ok_and(has) || now.is_some_and(|(text, _)| is_named(&text)) {
        return None;
    }
    Some(format!(
        "Docker still knows the runtime {RUNTIME}, which no file names any more. Nothing uses it, \
         unless Docker had it as its `default-runtime`: then new containers still start with it. \
         Docker forgets it when it starts the next time"
    ))
}

/// What of hostmux is on the machine, whoever put it there, and how to remove
/// each by hand. Nothing is changed.
#[must_use]
pub fn traces(look: &dyn Look) -> Vec<String> {
    let mut found = Vec::new();
    let mut unread = |what: &str, why: &dyn std::fmt::Display| {
        found.push(format!("{what} could not be looked at: {why}"));
    };
    let is_there = |path: &str| look.about(path).map(|found| found.is_some());
    let mut paths = Vec::new();
    for (path, how) in [
        (
            UNIT,
            "`systemctl disable --now hostmux`, then remove the file",
        ),
        (service::SETTINGS, "remove the file"),
        (
            SETTINGS_DIRECTORY,
            "look what is in it, which may be a key, and remove it",
        ),
        (
            service::STATE_DIRECTORY,
            "the coordinator's own records, which say who has a GPU. Leave it as it is while the \
             coordinator runs. Once it is stopped and no marketplace has a renter on this machine, \
             remove it if you do not want to use hostmux again",
        ),
    ] {
        match is_there(path) {
            Ok(true) => paths.push(format!("{path}: {how}")),
            Ok(false) => {}
            Err(error) => unread(path, &error),
        }
    }
    let name = match configuration(look, DOCKER) {
        Ok(now) => entry::runtimes(now.as_ref().map(|now| now.0.as_str())),
        Err(error) => Err(error.0),
    };
    match name {
        Ok(names) if names.iter().any(|name| name == RUNTIME) => paths.push(format!(
            "the runtime {RUNTIME} in {DOCKER}: take the entry out, then `systemctl reload docker`"
        )),
        Ok(_) => {}
        Err(why) => unread(DOCKER, &why),
    }
    match user(look, NAME) {
        Ok(Some(_)) => paths.push(format!("the user {NAME}: `userdel {NAME}`")),
        Ok(None) => match group(look, NAME) {
            Ok(Some(_)) => paths.push(format!("the group {NAME}: `groupdel {NAME}`")),
            Ok(None) => {}
            Err(error) => unread("the group", &error),
        },
        Err(error) => unread("the user", &error),
    }
    found.extend(paths);
    found
}
