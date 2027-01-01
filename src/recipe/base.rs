//! What the machine needs before marketplaces can share it, as steps that install it: NVIDIA's
//! driver, Docker and NVIDIA's container toolkit. A step is there only if its software is not.
//! Nothing that is there already is replaced or upgraded.

use std::collections::BTreeMap;

use super::machine::release_of;
use crate::engine::change::{Change, RUNTIME_PROGRAM};
use crate::engine::host::{About, Found, HostError, Kind, Look, Package};
use crate::engine::packages::{Packages, What};
use crate::engine::record::{Record, State};
use crate::engine::{Phase, Probe, Step, work};

/// The step that installs the driver, after which the machine has to start again.
pub(super) const DRIVER_STEP: &str = "install-driver";
const DOCKER_STEP: &str = "install-docker";
const TOOLKIT_STEP: &str = "install-toolkit";
/// The steps' names, which an answers file accepts by.
pub(super) const STEPS: [&str; 3] = [DRIVER_STEP, DOCKER_STEP, TOOLKIT_STEP];

/// Where the driver that is in use says which one it is.
pub(super) const DRIVER_IN_USE: &str = "/proc/driver/nvidia/version";
/// Where the devices of the PCI bus are.
const PCI: &str = "/sys/bus/pci/devices";
/// NVIDIA's number on that bus.
const NVIDIA: u32 = 0x10de;
/// The first of the GPUs that the open kernel modules are for, the ones with a GSP.
const FIRST_WITH_OPEN: u32 = 0x1e00;
/// Whether Secure Boot is on, in the last byte.
const SECURE_BOOT: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

/// The packages of others that are Docker, or a part of it, by another name.
const OTHER_DOCKERS: &[&str] = &[
    "docker.io",
    "docker-compose",
    "docker-compose-v2",
    "docker-doc",
    "docker-buildx",
    "podman-docker",
    "containerd",
    "runc",
];
/// How the packages of NVIDIA's driver begin, by whoever made them.
const DRIVERS: &[&str] = &[
    "nvidia-driver",
    "nvidia-dkms",
    "nvidia-headless",
    "nvidia-kernel-",
    "nvidia-open",
    "nvidia-utils-",
    "nvidia-compute-utils-",
    "nvidia-firmware",
    "libnvidia-cfg1",
    "libnvidia-common",
    "libnvidia-compute",
    "libnvidia-decode",
    "libnvidia-encode",
    "libnvidia-extra",
    "libnvidia-fbc1",
    "libnvidia-gl",
    "libnvidia-gpucomp",
    "linux-modules-nvidia-",
    "linux-objects-nvidia-",
    "cuda-drivers",
];
/// Those of them that are no driver, but help to choose one.
const NO_DRIVERS: &[&str] = &["nvidia-driver-assistant", "nvidia-driver-pinning-"];
/// What NVIDIA's own `.run` installer leaves for its end, and no package has.
const RUN_FILES: &str = "nvidia-uninstall";
/// The packages of others that are NVIDIA's container toolkit under an older name.
const OTHER_TOOLKITS: &[&str] = &["nvidia-container-runtime", "nvidia-docker2"];
/// Where a Docker is that no package of Docker's brought.
const OTHER_PLACES: &[&str] = &[
    "/snap/docker",
    "/snap/bin/docker",
    "/usr/local/bin/docker",
    "/usr/local/bin/dockerd",
    "/usr/local/sbin/docker",
    "/usr/local/sbin/dockerd",
];
/// Where Docker answers.
const DOCKERS_SOCKET: &str = "/run/docker.sock";

/// The directories that apt takes its settings and keys from. Whoever can change one of them, or
/// a file in it, says what root installs.
const APTS_OWN: &[&str] = &[
    "/etc/apt",
    "/etc/apt/apt.conf.d",
    "/etc/apt/keyrings",
    "/etc/apt/preferences.d",
    "/etc/apt/sources.list.d",
    "/etc/apt/trusted.gpg.d",
    "/usr/share/keyrings",
];
/// Those of them that hold keys which only a source that names one uses. A link of root's in one
/// says nothing of hostmux's source, whose key is a file of its own.
const KEYS: &[&str] = &["/etc/apt/keyrings", "/usr/share/keyrings"];

/// Why a link is in the way: what it leads to is not looked at.
fn is_a_link<T>(path: &str) -> Result<T, Probe> {
    blocked(format!(
        "{path} is a link or another special file. hostmux follows none, so it cannot tell what \
         apt reads there and who can change it. Put a plain file in its place, or take it away if \
         nothing needs it, and run setup again"
    ))
}

/// Whether an earlier run was stopped in a step.
pub(super) fn is_begun(record: &Record, step: &str) -> bool {
    let mut rows = record.changes.iter();
    rows.any(|row| row.step == step && row.state == State::Started)
}

/// Whether one of the three is there, by its own program.
fn is_there(look: &dyn Look, what: What) -> Result<bool, HostError> {
    match what {
        What::Driver => Ok(look.has_command("nvidia-smi")),
        What::Docker => Ok(look.has_command("docker")),
        What::Toolkit => Ok(look.about(RUNTIME_PROGRAM)?.is_some()),
    }
}

/// The steps for what is missing. `is_brought` says that a marketplace's own installer brings
/// Docker and the toolkit, and `needs_runtime` that a marketplace needs the toolkit's runtime.
pub(super) fn steps(
    look: &dyn Look,
    record: &Record,
    is_brought: bool,
    needs_runtime: bool,
) -> Vec<Step> {
    // What cannot be told is for the steps that look at it.
    let is_missing = |what| matches!(is_there(look, what), Ok(false));
    let docker = is_missing(What::Docker) && !is_brought;
    let toolkit = is_missing(What::Toolkit) && !is_brought && (needs_runtime || docker);
    let of = |what, id: &str, is_due: bool, says: &str, stays: &str| {
        (is_due || is_begun(record, id)).then(|| step(what, id, says, stays))
    };
    let steps = [
        of(
            What::Driver,
            DRIVER_STEP,
            is_missing(What::Driver),
            "Install NVIDIA's driver from NVIDIA's own package source: the newest one there, with \
             the open kernel modules, which are built on this machine. The machine has to start \
             again after it, which hostmux never does: you do",
            "hostmux does not remove a driver. You do, once nothing uses it, with `sudo apt-get \
             purge nvidia-open` and `sudo apt-get autoremove --purge`, and the source and the key \
             with `sudo rm /etc/apt/sources.list.d/nvidia-cuda.list \
             /usr/share/keyrings/cuda-archive-keyring.gpg`",
        ),
        of(
            What::Docker,
            DOCKER_STEP,
            docker,
            "Install Docker Engine from Docker's own package source. Docker: \"when you expose \
             container ports using Docker, these ports bypass your firewall rules\" \
             (https://docs.docker.com/engine/install/ubuntu/)",
            "hostmux does not remove Docker, because containers may need it by then. You do, with \
             `sudo apt-get purge docker-ce docker-ce-cli containerd.io docker-buildx-plugin \
             docker-compose-plugin docker-ce-rootless-extras`, and the source and the key with \
             `sudo rm /etc/apt/sources.list.d/docker.list /etc/apt/keyrings/docker.asc`. Images and \
             containers stay in /var/lib/docker and /var/lib/containerd until you delete those",
        ),
        of(
            What::Toolkit,
            TOOLKIT_STEP,
            toolkit,
            "Install NVIDIA's container toolkit from NVIDIA's own package source. It gives \
             containers the GPUs",
            "hostmux does not remove it, because containers may need it by then. You do, with \
             `sudo apt-get purge nvidia-container-toolkit nvidia-container-toolkit-base \
             libnvidia-container-tools libnvidia-container1`, and the source and the key with `sudo \
             rm /etc/apt/sources.list.d/nvidia-container-toolkit.list \
             /usr/share/keyrings/nvidia-container-toolkit-keyring.asc`",
        ),
    ];
    steps.into_iter().flatten().collect()
}

fn step(what: What, id: &str, says: &str, stays: &str) -> Step {
    let name = id.to_owned();
    Step {
        id: id.to_owned(),
        marketplace: None,
        phase: Phase::Install,
        says: says.to_owned(),
        risks: Vec::new(),
        cannot_be_undone: Some(stays.to_owned()),
        listing: None,
        probe: Box::new(move |look, record| {
            probe(look, what, is_begun(record, &name)).unwrap_or_else(|why| why)
        }),
    }
}

fn blocked<T>(why: impl Into<String>) -> Result<T, Probe> {
    Err(Probe::Blocked(why.into()))
}

fn unknown(what: &str) -> impl Fn(HostError) -> Probe + '_ {
    move |error| Probe::Unknown(format!("{what}: {error}"))
}

/// Whether one of the three is there, or what is in the way of installing it.
fn probe(look: &dyn Look, what: What, is_begun: bool) -> Result<Probe, Probe> {
    let title = what.title();
    if let Some(number) = work::still_runs(look).map_err(unknown("an earlier installer"))? {
        return blocked(work::says_it_runs(&number));
    }
    let there = look.packages().map_err(unknown("the packages"))?;
    let is_program_there = is_there(look, what).map_err(unknown(title))?;
    let is_own = |name: &&String| what.is_own(name);
    let own: Vec<&str> = there.keys().filter(is_own).map(String::as_str).collect();
    // A step that was begun is no licence. What is on the machine now is the host's, unless dpkg
    // has a part of what this step installs, and nothing says that somebody else was here since.
    let needed = match what {
        // Docker works without the rest, which are its plugins.
        What::Docker => &["docker-ce", "docker-ce-cli", "containerd.io"][..],
        _ => what.names(),
    };
    let is_whole = |name: &&str| there.get(*name).is_some_and(|it| it.is_whole);
    let is_done = is_program_there && needed.iter().all(is_whole);
    let is_cut = is_begun && !own.is_empty();
    if is_cut && !is_done {
        let others = of_others(look, what, &there, By::This)?;
        if !others.is_empty() {
            let is_half = own.iter().any(|name| !is_whole(name));
            return blocked(cannot_tell(what, &own, &others, is_half));
        }
    }
    no_half(look, &there)?;
    let has_all = needed.iter().all(|name| there.contains_key(*name));
    if is_program_there && (has_all || !is_cut) {
        return Ok(Probe::Satisfied);
    }
    if has_all {
        let others = of_others(look, what, &there, By::This)?;
        if !others.is_empty() {
            return blocked(there_twice(what, &own, &others, None));
        }
        return blocked(format!(
            "dpkg says that {title} is installed, and its program is not there. `sudo apt-get \
             install --reinstall {}` puts it back",
            package_of(what)
        ));
    }
    let release = release_of(look)?;
    needs_x86_64(look, title)?;
    let found: Vec<&str> = there.keys().map(String::as_str).collect();
    match what {
        What::Driver => driver_fits(look, &found, is_cut)?,
        What::Docker => docker_fits(look, &found, is_cut)?,
        What::Toolkit => toolkit_fits(look, is_cut)?,
    }
    let kernel = match what {
        What::Driver => kernel(look)?,
        _ => String::new(),
    };
    let packages = Packages::new(what, &release, &kernel);
    sources_fit(look, &packages)?;
    let wanted: u64 = if what == What::Driver { 5 } else { 2 };
    for place in ["/usr", "/var"] {
        let free = look.free_space(place).map_err(unknown(place))?;
        if free < wanted << 30 {
            return blocked(format!(
                "there are {} MB free in {place}, and {title} needs up to {wanted} GB",
                free >> 20
            ));
        }
    }
    Ok(Probe::Needed(vec![Change::Packages(packages)]))
}

/// The package that has the program by which one of the three is known. `nvidia-open` itself is
/// empty.
const fn package_of(what: What) -> &'static str {
    match what {
        What::Driver => "libnvidia-compute",
        What::Docker => "docker-ce-cli",
        What::Toolkit => "nvidia-container-toolkit-base",
    }
}

/// Whose packages of one of the three are looked at.
#[derive(Clone, Copy)]
enum By {
    /// The ones that its step installs.
    This,
    /// Those of others, such as Ubuntu's.
    Others,
}

/// Whether a package is a part of one of the three, from this source.
fn is_part_of(what: What, by: By, name: &str) -> bool {
    match (by, what) {
        (By::This, _) => what.is_own(name),
        (By::Others, What::Driver) => is_another_driver(name),
        (By::Others, What::Docker) => OTHER_DOCKERS.contains(&name),
        (By::Others, What::Toolkit) => OTHER_TOOLKITS.contains(&name),
    }
}

/// Whether no package is there only in part. The command that finishes one is named only if it
/// does not put a second driver, Docker or toolkit over another.
pub(super) fn no_half(look: &dyn Look, there: &BTreeMap<String, Package>) -> Result<(), Probe> {
    let mut halves = there.iter().filter(|(_, it)| !it.is_whole);
    let Some((first, _)) = halves.next() else {
        return Ok(());
    };
    for what in [What::Driver, What::Docker, What::Toolkit] {
        for by in [By::This, By::Others] {
            let parts = there.iter().filter(|(name, _)| is_part_of(what, by, name));
            let parts: Vec<(&String, &Package)> = parts.collect();
            let Some((half, _)) = parts.iter().find(|(_, it)| !it.is_whole) else {
                continue;
            };
            let others = of_others(look, what, there, by)?;
            if !others.is_empty() {
                let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
                return blocked(there_twice(what, &names, &others, Some(half)));
            }
        }
    }
    blocked(format!(
        "the package {first} is installed only in part, by whoever was stopped there. `sudo dpkg \
         --configure -a` goes on with it, and `sudo apt-get install --fix-broken` helps if that does \
         not. Then run this again"
    ))
}

/// Whether a package is a part of a driver of NVIDIA's that this step does not bring.
fn is_another_driver(name: &str) -> bool {
    let begins = |with: &[&str]| with.iter().any(|it| name.starts_with(it));
    begins(DRIVERS) && !begins(NO_DRIVERS) && !What::Driver.is_own(name)
}

/// What says that one of the three, or a part of it, is there beside these packages of it.
/// Asked only where dpkg has some of them.
fn of_others(
    look: &dyn Look,
    what: What,
    there: &BTreeMap<String, Package>,
    by: By,
) -> Result<Vec<String>, Probe> {
    let is_mine = |name: &str| is_part_of(what, by, name);
    let is_another = |name: &&String| match by {
        By::This => is_part_of(what, By::Others, name),
        By::Others => is_part_of(what, By::This, name),
    };
    let packages = there.keys().filter(is_another);
    let mut others: Vec<String> = packages.map(|it| format!("the package {it}")).collect();
    let is_program_there = is_there(look, what).map_err(unknown(what.title()))?;
    // Whether one of these packages has it.
    let has = |names: [&str; 2]| {
        let mut names = names.iter();
        names.any(|name| is_mine(name) && there.contains_key(*name))
    };
    match what {
        What::Driver => {
            if look.has_command(RUN_FILES) {
                others.push(format!(
                    "`{RUN_FILES}`, which NVIDIA's own `.run` installer leaves"
                ));
            }
            let in_use = look.find(DRIVER_IN_USE).map_err(unknown(DRIVER_IN_USE))?;
            if let Found::File(file) = in_use {
                let text = String::from_utf8_lossy(&file.bytes);
                let mut mine = there.iter().filter(|(name, _)| is_mine(name));
                // Of `1:620.70.10-1ubuntu1` the driver itself says the middle.
                let is_in_use = |(_, package): (&String, &Package)| {
                    let version = package.version.rsplit(':').next().unwrap_or_default();
                    let version = version.split('-').next().unwrap_or_default();
                    text.split_ascii_whitespace().any(|word| word == version)
                };
                if !mine.any(is_in_use) {
                    others
                        .push("a driver in use of another version than these packages".to_owned());
                }
            }
        }
        What::Docker => {
            for path in OTHER_PLACES {
                if look.about(path).map_err(unknown(path))?.is_some() {
                    others.push((*path).to_owned());
                }
            }
            if is_program_there && !has(["docker-ce-cli", "docker.io"]) {
                others.push("a `docker` that is not from these packages".to_owned());
            }
            let service = look.service("docker").map_err(unknown("Docker"))?;
            if service.is_active && !has(["docker-ce", "docker.io"]) {
                others.push("a service `docker` that is not from these packages".to_owned());
            }
        }
        What::Toolkit => {
            if !is_program_there && look.has_command("nvidia-container-runtime") {
                others.push("an `nvidia-container-runtime` in another place".to_owned());
            }
            if is_program_there
                && !has(["nvidia-container-toolkit-base", "nvidia-container-runtime"])
            {
                others.push(format!(
                    "a {RUNTIME_PROGRAM} that is not from these packages"
                ));
            }
        }
    }
    Ok(others)
}

/// What a host does who took a driver away, or nothing for the other two.
const fn after_it(what: What) -> &'static str {
    match what {
        What::Driver => {
            ", and start the machine again, because a driver that was taken away stays in use until \
             then"
        }
        What::Docker | What::Toolkit => "",
    }
}

/// How the host takes these packages away and keeps the other one. All of them go at once,
/// because apt finishes those that are left. Settings stay, and so do Docker's files.
fn keeps_the_other(what: What, names: &[&str]) -> String {
    let title = what.title();
    let example = match what {
        What::Driver => ", for example with NVIDIA's `.run` installer once more",
        What::Docker | What::Toolkit => "",
    };
    format!(
        "Do not finish or repair these packages, also if apt or dpkg says so: that would put them \
         over the other one. If the other one is to stay, take all of them away with one command: \
         `sudo apt-get remove {names}`. If apt says that dpkg was interrupted, `sudo dpkg --remove \
         {names}` does it. Wait with that until no renter and nothing else that you need runs here, \
         because it can stop containers and what uses the GPUs. It can also take files that the other \
         one needs, so {title} may have to be installed again after it{example}",
        names = names.join(" ")
    )
}

/// Why nothing is installed where one of the three is there twice, and a package of it is only
/// there in part or its program is gone.
fn there_twice(what: What, names: &[&str], others: &[String], half: Option<&str>) -> String {
    let title = what.title();
    let why = match half {
        Some(half) => format!("the package {half} is installed only in part"),
        None => format!("dpkg says that {title} is installed, and its program is not there"),
    };
    format!(
        "{why}, and {title} is here from somebody else too, or a part of it. The packages are {}. Not \
         from them is {}. {}. Then run setup again. If these packages are to stay, take the other one \
         away as its maker says, once nothing and nobody uses it{}. Then run setup again, which says \
         what they need",
        names.join(", "),
        others.join(", "),
        keeps_the_other(what, names),
        after_it(what)
    )
}

/// Why nothing is installed where two were at work, and how the host goes on.
fn cannot_tell(what: What, own: &[&str], others: &[String], is_half: bool) -> String {
    let title = what.title();
    // Without its packages the step is as if it had never begun.
    let stays = match is_half {
        true => format!("{}. Then run setup again", keeps_the_other(what, own)),
        false => format!(
            "If {title} works and is to stay as it is, run `sudo hostmux uninstall`, which forgets \
             that this step began and leaves {title} and every container, and then setup, which makes \
             hostmux's own changes again"
        ),
    };
    format!(
        "an earlier run of this step was stopped, and somebody else installed {title} too, or a \
         part of it. Of this step's packages there are {}. Not from this step is {}. hostmux \
         cannot tell which of the two is in use, so it installs nothing over it. {stays}. If this \
         step is to go on, take the other one away as its maker says, once nothing and nobody uses \
         it{}. Then run setup again",
        own.join(", "),
        others.join(", "),
        after_it(what)
    )
}

/// The sources and the installers that hostmux knows are for this kind of processor.
pub(super) fn needs_x86_64(look: &dyn Look, title: &str) -> Result<(), Probe> {
    match look.processor() {
        "x86_64" => Ok(()),
        other => blocked(format!(
            "hostmux installs {title} on x86-64 only, and this machine is {other}"
        )),
    }
}

/// The kernel that runs, whose headers the module is built with.
fn kernel(look: &dyn Look) -> Result<String, Probe> {
    let path = "/proc/sys/kernel/osrelease";
    let text = match look.find(path).map_err(unknown(path))? {
        Found::File(file) => String::from_utf8_lossy(&file.bytes).trim().to_owned(),
        _ => String::new(),
    };
    let is_plain = |c: char| c.is_ascii_alphanumeric() || ".+-_~".contains(c);
    match !text.is_empty() && text.chars().all(is_plain) {
        true => Ok(text),
        false => Err(Probe::Unknown(format!("{path} names no kernel"))),
    }
}

/// What of NVIDIA's is on the PCI bus: the number of each device, and its class.
fn on_the_bus(look: &dyn Look) -> Result<Vec<(u32, u32)>, HostError> {
    let read = |slot: &str, name: &str| -> Result<u32, HostError> {
        let path = format!("{PCI}/{slot}/{name}");
        let text = match look.find(&path)? {
            Found::File(file) => String::from_utf8_lossy(&file.bytes).into_owned(),
            _ => String::new(),
        };
        let number = u32::from_str_radix(text.trim().trim_start_matches("0x"), 16);
        number.map_err(|_| HostError(format!("{path} holds no number")))
    };
    let mut found = Vec::new();
    if look.about(PCI)?.is_none() {
        return Ok(found);
    }
    for slot in look.entries(PCI)? {
        if read(&slot, "vendor")? == NVIDIA {
            found.push((read(&slot, "device")?, read(&slot, "class")?));
        }
    }
    Ok(found)
}

/// Whether a device is a GPU: a VGA or a 3D controller.
const fn is_gpu(class: u32) -> bool {
    matches!(class >> 8, 0x0300 | 0x0302)
}

/// How many of NVIDIA's GPUs the machine has, which can be told without their driver.
pub(crate) fn gpus(look: &dyn Look) -> Option<usize> {
    let found = on_the_bus(look).ok()?;
    Some(found.iter().filter(|(_, class)| is_gpu(*class)).count())
}

/// Whether the driver that would be installed is one for this machine.
fn driver_fits(look: &dyn Look, there: &[&str], is_cut: bool) -> Result<(), Probe> {
    let found = on_the_bus(look).map_err(unknown("the GPUs on the PCI bus"))?;
    let by_hand = "Install NVIDIA's driver yourself, and run setup again: \
                   https://docs.nvidia.com/datacenter/tesla/driver-installation-guide/";
    if !found.iter().any(|(_, class)| is_gpu(*class)) {
        return blocked("this machine has no GPU of NVIDIA's on its PCI bus");
    }
    // Class 0x0680 is another bridge, which an NVSwitch is.
    if found.iter().any(|(_, class)| class >> 8 == 0x0680) {
        return blocked(format!(
            "this machine has NVSwitch, which needs NVIDIA's Fabric Manager in the driver's own \
             version. hostmux does not install that. {by_hand}"
        ));
    }
    if found
        .iter()
        .any(|(id, class)| is_gpu(*class) && *id < FIRST_WITH_OPEN)
    {
        return blocked(format!(
            "a GPU of this machine is older than NVIDIA's open kernel modules support, which begin \
             with Turing. {by_hand}"
        ));
    }
    let is_part = |name: &&&str| is_another_driver(name) || What::Driver.is_own(name);
    let mut parts = there.iter().filter(is_part);
    if let (Some(part), false) = (parts.next(), is_cut) {
        return blocked(format!(
            "a part of a driver of NVIDIA's is installed, the package {part}, and there is no \
             `nvidia-smi`. hostmux replaces no driver. {by_hand}"
        ));
    }
    let in_use = look.find(DRIVER_IN_USE).map_err(unknown(DRIVER_IN_USE))?;
    // One of hostmux's own that was cut can be in use already, without all of its packages.
    if in_use != Found::Nothing && !is_cut {
        return blocked(format!(
            "a driver of NVIDIA's is in use, and there is no `nvidia-smi`. hostmux replaces no \
             driver. If you took it away, start the machine again: it stays in use until then. \
             {by_hand}"
        ));
    }
    if look.has_command(RUN_FILES) {
        return blocked(format!(
            "NVIDIA's own `.run` installer has put a driver here, because `{RUN_FILES}` is there, \
             and there is no `nvidia-smi`. hostmux replaces no driver. Take it away with `sudo \
             {RUN_FILES}` and start the machine again, or run that installer again. Then run setup"
        ));
    }
    match look.find(SECURE_BOOT).map_err(unknown("Secure Boot"))? {
        Found::File(file) if file.bytes.last() == Some(&1) => blocked(
            "Secure Boot is on, and the kernel would not load the driver, because its module is \
             built on this machine. Turn Secure Boot off in the machine's firmware, as Vast \
             recommends too, or install the driver yourself with a key that you enrol",
        ),
        _ => Ok(()),
    }
}

/// Whether no other Docker is there, or a part of one.
fn docker_fits(look: &dyn Look, there: &[&str], is_cut: bool) -> Result<(), Probe> {
    for path in ["/snap/docker", "/snap/bin/docker"] {
        if look.about(path).map_err(unknown(path))?.is_some() {
            return blocked(
                "Docker is installed as a snap, with which hostmux does not work. Remove it with \
                 `sudo snap remove docker`, which removes its containers too, and run setup again",
            );
        }
    }
    let others: Vec<&str> = there
        .iter()
        .filter(|name| OTHER_DOCKERS.contains(name))
        .copied()
        .collect();
    if !others.is_empty() {
        return blocked(format!(
            "packages that Docker's own would replace are installed: {}. hostmux replaces nothing \
             that is there. Remove them yourself if nothing needs them, with `sudo apt-get remove \
             {}`, and run setup again",
            others.join(", "),
            others.join(" ")
        ));
    }
    // Docker's own package has a service of the same name.
    let service = look.service("containerd").map_err(unknown("containerd"))?;
    if service.is_active && !there.contains(&"containerd.io") {
        return blocked(
            "the service `containerd` runs here, and it is not from Docker's package. Containers can \
             run in it, for example Kubernetes', which hostmux does not see, and Docker's package \
             would take its place. hostmux replaces nothing that is there. If you need it, install \
             Docker beside it yourself. If not, stop it and take it away as its maker says, once \
             nothing and nobody uses it. Then run setup again",
        );
    }
    match is_cut {
        true => Ok(()),
        false => no_docker_unseen(look),
    }
}

/// Whether no Docker runs whose `docker` is in none of the usual places. Asked where there is no
/// such command, so nobody could tell which containers it has.
pub(super) fn no_docker_unseen(look: &dyn Look) -> Result<(), Probe> {
    let service = look.service("docker").map_err(unknown("Docker"))?;
    let socket = look
        .about(DOCKERS_SOCKET)
        .map_err(unknown(DOCKERS_SOCKET))?;
    if service.is_active || socket.is_some() {
        return blocked(format!(
            "a Docker runs here, or did since this machine started: its service or {DOCKERS_SOCKET} \
             is there, and `docker` is in none of the usual places, such as /usr/bin. hostmux \
             replaces no Docker. If it is yours and works, put its `docker` into /usr/local/bin. \
             If you removed it, start the machine again, or delete {DOCKERS_SOCKET}. Then run setup \
             again"
        ));
    }
    Ok(())
}

/// Whether no other toolkit is there, in a place where hostmux does not use it.
fn toolkit_fits(look: &dyn Look, is_cut: bool) -> Result<(), Probe> {
    match look.has_command("nvidia-container-runtime") && !is_cut {
        false => Ok(()),
        true => blocked(format!(
            "NVIDIA's container toolkit is here already, and its `nvidia-container-runtime` is not \
             {RUNTIME_PROGRAM}, the one that hostmux has Docker use. hostmux installs no second one \
             beside it. If nothing uses the one that is there, take it away and run setup again. Or \
             install NVIDIA's packages yourself, and run setup then"
        )),
    }
}

/// Whether apt can be given the source: nobody but root says what apt does, and the publisher's
/// source is not there in another form, with which apt refuses to work.
fn sources_fit(look: &dyn Look, packages: &Packages) -> Result<(), Probe> {
    for path in APTS_OWN {
        match look.about(path).map_err(unknown(path))? {
            None => continue,
            Some(it) if it.kind == Kind::Directory && it.is_roots_alone() => {}
            Some(_) => {
                return blocked(format!(
                    "others than root can change what is in {path}, and so what apt installs. Make \
                     it a directory that belongs to root and that nobody else can write"
                ));
            }
        }
        for name in look.entries(path).map_err(unknown(path))? {
            let file = format!("{path}/{name}");
            let about = look.about(&file).map_err(unknown(&file))?;
            let is_special = about.is_some_and(|it| it.kind == Kind::Other);
            if is_special && !KEYS.contains(path) {
                return is_a_link(&file);
            }
            // The rights of a link say nothing. Its owner is who made it.
            let is_open = |it: About| match it.kind {
                Kind::Other => it.uid != 0,
                Kind::File | Kind::Directory => !it.is_roots_alone(),
            };
            if about.is_some_and(is_open) {
                return blocked(format!(
                    "others than root can change {file}, and so what apt installs. Look at what is \
                     in it, and make it root's alone with `sudo chown root:root {file}` and `sudo \
                     chmod go-w {file}`"
                ));
            }
        }
    }
    let text = |path: &str| -> Result<Option<String>, Probe> {
        Ok(match look.find(path).map_err(unknown(path))? {
            Found::File(file) => Some(String::from_utf8_lossy(&file.bytes).into_owned()),
            _ => None,
        })
    };
    let own = [
        (&packages.key_file, packages.what.key().0.to_vec()),
        (
            &packages.source_file,
            format!("{}\n", packages.source).into_bytes(),
        ),
    ];
    for (path, bytes) in own {
        match look.find(path).map_err(unknown(path))? {
            Found::Nothing => {}
            Found::File(file) if file.bytes == bytes => {}
            _ => {
                return blocked(format!(
                    "{path} is there already, and is not what hostmux would write. Move it away if \
                     nothing needs it, or install {} yourself",
                    packages.what.title()
                ));
            }
        }
    }
    if let Some(path) = source_of(look, packages.what.address(), &text)? {
        if path != packages.source_file {
            let names = packages.names.join(" ");
            return blocked(format!(
                "{path} names the package source of {} already, and hostmux changes no source that \
                 is there. Install it from there yourself, with `sudo apt-get update` and `sudo \
                 apt-get install {names}`, and run setup again",
                packages.what.title()
            ));
        }
    }
    Ok(())
}

/// The file of apt's that names an address, if there is one.
fn source_of(
    look: &dyn Look,
    address: &str,
    text: &dyn Fn(&str) -> Result<Option<String>, Probe>,
) -> Result<Option<String>, Probe> {
    let directory = "/etc/apt/sources.list.d";
    let mut files = vec!["/etc/apt/sources.list".to_owned()];
    if look.about(directory).map_err(unknown(directory))?.is_some() {
        let entries = look.entries(directory).map_err(unknown(directory))?;
        let is_read = |name: &String| name.ends_with(".list") || name.ends_with(".sources");
        let entries = entries.into_iter().filter(is_read);
        files.extend(entries.map(|name| format!("{directory}/{name}")));
    }
    let address = address.trim_end_matches('/');
    for path in files {
        let there = text(&path)?.unwrap_or_default();
        let mut lines = there.lines().filter(|it| !it.trim_start().starts_with('#'));
        if lines.any(|line| line.contains(address)) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// The file of apt's that names an address with a key of its own, which a source for the same
/// address without one gets in the way of.
#[cfg(feature = "vast")]
pub(super) fn signed_source_of(look: &dyn Look, address: &str) -> Result<Option<String>, Probe> {
    let text = |path: &str| -> Result<Option<String>, Probe> {
        Ok(match look.find(path).map_err(unknown(path))? {
            Found::File(file) => {
                let text = String::from_utf8_lossy(&file.bytes).into_owned();
                let is_signed = text.to_lowercase().contains("signed-by");
                is_signed.then_some(text)
            }
            Found::Other => return is_a_link(path),
            _ => None,
        })
    };
    source_of(look, address, &text)
}
