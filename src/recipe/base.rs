//! What the machine needs before marketplaces can share it, as steps that install it: NVIDIA's
//! driver, Docker and NVIDIA's container toolkit. A step is there only if its software is not.
//! Nothing that is there already is replaced or upgraded.

use super::machine::release_of;
use crate::engine::change::{Change, RUNTIME_PROGRAM};
use crate::engine::host::{About, Found, HostError, Kind, Look};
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
const OTHER_DRIVERS: &[&str] = &[
    "nvidia-driver-",
    "nvidia-dkms-",
    "nvidia-headless-",
    "nvidia-kernel-",
    "nvidia-open",
    "nvidia-utils-",
    "libnvidia-compute-",
    "linux-modules-nvidia-",
    "cuda-drivers",
];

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
    let half = there.iter().find(|(_, it)| !it.is_whole);
    if let Some((name, _)) = half {
        return blocked(format!(
            "the package {name} is installed only in part, by whoever was stopped there. `sudo dpkg \
             --configure -a` goes on with it, and `sudo apt-get install --fix-broken` helps if that \
             does not. Then run this again"
        ));
    }
    let has_all = what.names().iter().all(|name| there.contains_key(*name));
    // An installation of hostmux's own that was cut can have left some of the packages out.
    if is_there(look, what).map_err(unknown(title))? && (has_all || !is_begun) {
        return Ok(Probe::Satisfied);
    }
    if has_all {
        return blocked(format!(
            "dpkg says that {title} is installed, and its program is not there. `sudo apt-get \
             install --reinstall {}` puts it back",
            what.names().join(" ")
        ));
    }
    let release = release_of(look)?;
    needs_x86_64(look, title)?;
    let found: Vec<&str> = there.keys().map(String::as_str).collect();
    match what {
        What::Driver => driver_fits(look, &found, is_begun)?,
        What::Docker => docker_fits(look, &found)?,
        What::Toolkit => {}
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
fn driver_fits(look: &dyn Look, there: &[&str], is_begun: bool) -> Result<(), Probe> {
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
    let parts: Vec<&&str> = there
        .iter()
        .filter(|name| OTHER_DRIVERS.iter().any(|other| name.starts_with(other)))
        .collect();
    if let (Some(part), false) = (parts.first(), is_begun) {
        return blocked(format!(
            "a part of a driver of NVIDIA's is installed, the package {part}, and there is no \
             `nvidia-smi`. hostmux replaces no driver. {by_hand}"
        ));
    }
    let in_use = look.find(DRIVER_IN_USE).map_err(unknown(DRIVER_IN_USE))?;
    // One of hostmux's own that was cut can be in use already, without all of its packages.
    if in_use != Found::Nothing && !is_begun {
        return blocked(format!(
            "a driver of NVIDIA's is in use, and there is no `nvidia-smi`. hostmux replaces no \
             driver. {by_hand}"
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
fn docker_fits(look: &dyn Look, there: &[&str]) -> Result<(), Probe> {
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
    match others.is_empty() {
        true => Ok(()),
        false => blocked(format!(
            "packages that Docker's own would replace are installed: {}. hostmux replaces nothing \
             that is there. Remove them yourself if nothing needs them, with `sudo apt-get remove \
             {}`, and run setup again",
            others.join(", "),
            others.join(" ")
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
