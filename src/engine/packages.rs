//! What setup installs of the machine's own base: NVIDIA's driver, Docker and NVIDIA's container
//! toolkit, each from its publisher's own package source.
//!
//! A source is trusted with its publisher's key alone, which is built in and never fetched. What
//! apt would do is looked at first, and nothing is done if it would remove or replace anything
//! that is there.

#[cfg(test)]
mod tests;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::change::Miss;
use super::host::{Act, FileAt, Found, HostError, Look};
use super::work;
use crate::clock::Clock;
use crate::machine::long::{Ended, Long};
use crate::text::printable;

/// How long the lists may take, and an installation, which builds a module for the kernel.
const LISTS_LIMIT: Duration = Duration::from_secs(600);
const INSTALL_LIMIT: Duration = Duration::from_secs(3600);
/// How often somebody else's lock is waited for, and how long each time.
const TRIES: u32 = 30;
const PAUSE: Duration = Duration::from_secs(10);
/// How many lines of apt's own words are shown.
const SHOWN: usize = 6;

/// What every call of apt that changes something gets. The first keeps it from asking, and the
/// second keeps `needrestart` from starting services again that have nothing to do with this.
const VARIABLES: &[(&str, &str)] = &[
    ("DEBIAN_FRONTEND", "noninteractive"),
    ("NEEDRESTART_SUSPEND", "1"),
];

/// One of the three.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// NVIDIA's driver.
    Driver,
    /// Docker.
    Docker,
    /// NVIDIA's container toolkit.
    Toolkit,
}

/// What a publisher says of its packages, once and for all.
struct Published {
    title: &'static str,
    publisher: &'static str,
    names: &'static [&'static str],
    /// The packages that come with those and that nobody else has under these names.
    brought: &'static [&'static str],
    /// The public key, as the publisher has it.
    key: &'static [u8],
    fingerprint: &'static str,
    key_file: &'static str,
    source_file: &'static str,
    /// Where the packages are.
    address: &'static str,
}

const DRIVER: Published = Published {
    title: "NVIDIA's driver",
    publisher: "NVIDIA",
    names: &["nvidia-open"],
    // What it needs in NVIDIA's lists of 2026-12-31. Ubuntu's own have the driver's branch in
    // their names, and so did NVIDIA's older ones. Those that Ubuntu has too are left out, such
    // as `nvidia-settings`, and a few that never come without one of these.
    brought: &[
        "nvidia-driver-open",
        "nvidia-dkms-open",
        "nvidia-kernel-common",
        "nvidia-firmware",
        "libnvidia-cfg1",
        "libnvidia-compute",
        "libnvidia-decode",
        "libnvidia-encode",
        "libnvidia-fbc1",
        "libnvidia-gl",
        "libnvidia-gpucomp",
    ],
    key: include_bytes!("../../packaging/apt-keys/nvidia-cuda.gpg"),
    fingerprint: "EB693B3035CD5710E231E123A4B469963BF863CC",
    key_file: "/usr/share/keyrings/cuda-archive-keyring.gpg",
    source_file: "/etc/apt/sources.list.d/nvidia-cuda.list",
    address: "https://developer.download.nvidia.com/compute/cuda/repos/",
};

const DOCKER: Published = Published {
    title: "Docker",
    publisher: "Docker",
    names: &[
        "docker-ce",
        "docker-ce-cli",
        "containerd.io",
        "docker-buildx-plugin",
        "docker-compose-plugin",
    ],
    brought: &["docker-ce-rootless-extras"],
    key: include_bytes!("../../packaging/apt-keys/docker.asc"),
    fingerprint: "9DC858229FC7DD38854AE2D88D81803C0EBFCD88",
    key_file: "/etc/apt/keyrings/docker.asc",
    source_file: "/etc/apt/sources.list.d/docker.list",
    address: "https://download.docker.com/linux/ubuntu",
};

const TOOLKIT: Published = Published {
    title: "NVIDIA's container toolkit",
    publisher: "NVIDIA",
    names: &[
        "nvidia-container-toolkit",
        "nvidia-container-toolkit-base",
        "libnvidia-container-tools",
        "libnvidia-container1",
    ],
    brought: &[],
    key: include_bytes!("../../packaging/apt-keys/nvidia-container-toolkit.asc"),
    fingerprint: "C95B321B61E88C1809C4F759DDCAE044F796ECB0",
    key_file: "/usr/share/keyrings/nvidia-container-toolkit-keyring.asc",
    source_file: "/etc/apt/sources.list.d/nvidia-container-toolkit.list",
    address: "https://nvidia.github.io/libnvidia-container/stable/deb/",
};

impl What {
    const fn published(self) -> &'static Published {
        match self {
            Self::Driver => &DRIVER,
            Self::Docker => &DOCKER,
            Self::Toolkit => &TOOLKIT,
        }
    }

    /// The name that people know.
    #[must_use]
    pub const fn title(self) -> &'static str {
        self.published().title
    }

    /// Its packages, without what they need.
    #[must_use]
    pub const fn names(self) -> &'static [&'static str] {
        self.published().names
    }

    /// Whether a package is one that its installation names or brings.
    #[must_use]
    pub fn is_own(self, name: &str) -> bool {
        self.names().contains(&name) || self.published().brought.contains(&name)
    }

    /// Where its publisher has them.
    #[must_use]
    pub const fn address(self) -> &'static str {
        self.published().address
    }

    /// The host of that address.
    #[must_use]
    pub fn host(self) -> &'static str {
        self.address().split('/').nth(2).unwrap_or_default()
    }

    /// The file with its source.
    #[must_use]
    pub const fn source_file(self) -> &'static str {
        self.published().source_file
    }

    /// The publisher's public key, with its fingerprint.
    #[must_use]
    pub const fn key(self) -> (&'static [u8], &'static str) {
        let published = self.published();
        (published.key, published.fingerprint)
    }
}

/// Packages that are installed from their publisher's source, and all that it takes. The plan
/// shows each part of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packages {
    /// Which of the three.
    pub what: What,
    /// The packages that are named to apt, which adds what they need.
    pub names: Vec<String>,
    /// The kernel's own headers, which the driver's module is built with. They come from Ubuntu.
    pub headers: Option<String>,
    /// Where the publisher's key is written.
    pub key_file: String,
    /// The fingerprint of that key.
    pub fingerprint: String,
    /// Where the source is written.
    pub source_file: String,
    /// The source.
    pub source: String,
    /// What is run as root, in this order.
    pub runs: Vec<String>,
}

impl Packages {
    /// The packages for this release of Ubuntu, and for this kernel if a module is built.
    #[must_use]
    pub fn new(what: What, release: &str, kernel: &str) -> Self {
        let it = what.published();
        let codename = match release {
            "22.04" => "jammy",
            _ => "noble",
        };
        let (signed, address) = (it.key_file, it.address);
        let source = match what {
            What::Driver => {
                let release = release.replace('.', "");
                format!("deb [arch=amd64 signed-by={signed}] {address}ubuntu{release}/x86_64/ /")
            }
            What::Docker => {
                format!("deb [arch=amd64 signed-by={signed}] {address} {codename} stable")
            }
            What::Toolkit => format!("deb [arch=amd64 signed-by={signed}] {address}amd64 /"),
        };
        let mut packages = Self {
            what,
            names: it.names.iter().map(|name| (*name).to_owned()).collect(),
            headers: (what == What::Driver).then(|| format!("linux-headers-{kernel}")),
            key_file: it.key_file.to_owned(),
            fingerprint: it.fingerprint.to_owned(),
            source_file: it.source_file.to_owned(),
            source,
            runs: Vec::new(),
        };
        let versions = packages
            .names
            .iter()
            .map(|name| format!("{name}=<version>"));
        let wanted = packages.with_headers(versions.collect());
        packages.runs = vec![
            shown("apt-get", &packages.own_lists()),
            shown("apt-get", &all_lists()),
            shown("apt-cache", &packages.versions()),
            shown("apt-get", &install(&wanted, true)),
            shown("apt-get", &install(&wanted, false)),
        ];
        packages
    }

    /// The headers come first: without them there is no module.
    fn with_headers(&self, names: Vec<String>) -> Vec<String> {
        self.headers.iter().cloned().chain(names).collect()
    }

    /// Reads the lists of this source alone, and fails if they are not signed with its key.
    fn own_lists(&self) -> Vec<String> {
        let only = format!("Dir::Etc::sourcelist={}", self.source_file);
        let options = [
            only.as_str(),
            "Dir::Etc::sourceparts=-",
            "APT::Get::List-Cleanup=0",
            "APT::Update::Error-Mode=any",
        ];
        let options = options.iter().flat_map(|it| ["-o", it]);
        words(options.chain(["update"]))
    }

    fn versions(&self) -> Vec<String> {
        words(
            ["madison"]
                .into_iter()
                .chain(self.names.iter().map(String::as_str)),
        )
    }

    /// What the host reads in the plan.
    pub(super) fn says(&self) -> String {
        let it = self.what.published();
        format!(
            "writes {}'s public key, with the fingerprint {}, to {}, and the source `{}` to {}. That \
             key is trusted for that source alone. Then it runs, as root and with `{}`: {}. \
             <version> is the newest one in that source. Nothing is installed if apt would remove, replace or \
             upgrade a package that is there",
            it.publisher,
            self.fingerprint,
            self.key_file,
            self.source,
            self.source_file,
            VARIABLES
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join(" "),
            self.runs
                .iter()
                .map(|run| format!("`{run}`"))
                .collect::<Vec<_>>()
                .join(", then ")
        )
    }

    /// Where it is, for a message.
    pub(super) fn place(&self) -> String {
        format!("{} and its package source", self.what.title())
    }

    /// Whether every package that it names is there.
    ///
    /// # Errors
    ///
    /// Fails if dpkg does not answer.
    pub fn is_there(&self, look: &dyn Look) -> Result<bool, HostError> {
        let there = look.packages()?;
        let mut names = self.names.iter();
        Ok(names.all(|name| there.get(name).is_some_and(|it| it.is_whole)))
    }

    /// Installs them.
    ///
    /// # Errors
    ///
    /// [`Miss::NotBegun`] says that nothing was installed, and that the source and the key are
    /// gone again.
    pub(super) fn make(&self, act: &dyn Act, clock: &dyn Clock) -> Result<(), Miss> {
        let before = act.packages()?;
        let own = [&self.source_file, &self.key_file];
        let mut files = Vec::new();
        for path in own {
            if act.find(path)? == Found::Nothing {
                files.push(path);
            }
        }
        let made = self.install(act, clock);
        // What is left there is of no use and hurts nobody. The next run takes it away.
        work::end(act);
        let Err(error) = made else {
            return Ok(());
        };
        let is_untouched = act.packages().is_ok_and(|now| now == before);
        let mut gone = files.iter().map(|path| act.remove_file(path));
        match is_untouched && gone.all(|gone| gone.is_ok()) {
            true => Err(Miss::NotBegun(error)),
            false => Err(Miss::Failed(error)),
        }
    }

    fn install(&self, act: &dyn Act, clock: &dyn Clock) -> Result<(), HostError> {
        work::begin(act)?;
        let (key, _) = self.what.key();
        if let Some((directory, _)) = self.key_file.rsplit_once('/') {
            if act.find(directory)? == Found::Nothing {
                act.make_directory(directory, 0o755, 0, 0)?;
            }
        }
        put(act, &self.key_file, key)?;
        put(
            act,
            &self.source_file,
            format!("{}\n", self.source).as_bytes(),
        )?;
        run(act, clock, "apt-get", &self.own_lists(), LISTS_LIMIT).map_err(|error| {
            HostError(format!(
                "the list of {}'s packages could not be read from {}, or it is not signed with the \
                 key {}: {error}",
                self.what.title(),
                self.what.host(),
                self.fingerprint
            ))
        })?;
        run(act, clock, "apt-get", &all_lists(), LISTS_LIMIT)?;
        let offered = run(act, clock, "apt-cache", &self.versions(), LISTS_LIMIT)?;
        let offered = whole(&offered, "which versions there are")?;
        let mut wanted = Vec::new();
        for name in &self.names {
            let version = newest(offered, name, self.what.address()).ok_or_else(|| {
                HostError(format!("{} has no package {name}", self.what.address()))
            })?;
            wanted.push(format!("{name}={version}"));
        }
        let wanted = self.with_headers(wanted);
        let plan = run(act, clock, "apt-get", &install(&wanted, true), LISTS_LIMIT)?;
        if let Some(why) = objection(whole(&plan, "what it would do")?) {
            return Err(HostError(why));
        }
        run(
            act,
            clock,
            "apt-get",
            &install(&wanted, false),
            INSTALL_LIMIT,
        )?;
        match self.is_there(act.as_look())? {
            true => Ok(()),
            false => Err(HostError(
                "apt said that all went well, and dpkg does not show the packages".to_owned(),
            )),
        }
    }
}

/// Writes a file of the source, unless it is there already as an earlier run wrote it.
fn put(act: &dyn Act, path: &str, bytes: &[u8]) -> Result<(), HostError> {
    match act.find(path)? {
        Found::File(file) if file.bytes == bytes && file.uid == 0 && file.mode & 0o022 == 0 => {
            Ok(())
        }
        Found::Nothing => act.write(
            path,
            &FileAt {
                bytes: bytes.to_vec(),
                // apt reads it as a user of its own.
                mode: 0o644,
                uid: 0,
                gid: 0,
            },
        ),
        _ => Err(HostError(format!("{path} is there already"))),
    }
}

fn words<'a>(words: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    words.into_iter().map(str::to_owned).collect()
}

fn all_lists() -> Vec<String> {
    words(["update"])
}

/// Installs what is named, or only says what that would do. The files of a package's settings
/// that somebody changed stay as they are.
fn install(names: &[String], only_say: bool) -> Vec<String> {
    let mut args = words([
        "install",
        "--yes",
        "--no-remove",
        "-o",
        "Dpkg::Options::=--force-confdef",
        "-o",
        "Dpkg::Options::=--force-confold",
    ]);
    if only_say {
        args = words(["install", "--simulate"]);
    }
    args.extend(names.iter().cloned());
    args
}

/// A command as the plan shows it.
fn shown(program: &str, args: &[String]) -> String {
    let words: Vec<&str> = [program]
        .into_iter()
        .chain(args.iter().map(String::as_str))
        .collect();
    words.join(" ")
}

/// Runs apt, and waits as long as somebody else has its lock. It takes every lock before it
/// does anything, so without one nothing was done.
fn run(
    act: &dyn Act,
    clock: &dyn Clock,
    program: &str,
    args: &[String],
    limit: Duration,
) -> Result<Ended, HostError> {
    let long = Long {
        program,
        args,
        variables: VARIABLES,
        limit,
        // What it says is read, and a warning can come in the middle of a line.
        is_apart: true,
        log: None,
    };
    let what = || shown(program, args);
    for tried in 1.. {
        let ended = act.run_long(&long)?;
        if ended.is_good() {
            return Ok(ended);
        }
        let is_locked = ended.errors.contains("Could not get lock");
        if !is_locked {
            return Err(HostError(format!("`{}` {}", what(), how(&ended))));
        }
        if tried == TRIES {
            let of = lines(&ended.errors);
            return Err(HostError(format!(
                "another package manager has been at work for {} minutes: {of}. Wait for its end",
                (PAUSE * TRIES).as_secs() / 60
            )));
        }
        clock.sleep(PAUSE);
    }
    Err(HostError("apt was not run".to_owned()))
}

/// What apt said, if it is all of it. Nothing is decided from a part.
fn whole<'a>(ended: &'a Ended, what: &str) -> Result<&'a str, HostError> {
    match ended.is_cut {
        false => Ok(&ended.output),
        true => Err(HostError(format!(
            "apt said more than hostmux reads when it was asked {what}, so nothing was installed"
        ))),
    }
}

fn how(ended: &Ended) -> String {
    let how = match (ended.is_stopped, ended.status) {
        (true, _) => "took too long and was stopped".to_owned(),
        (_, Some(status)) => format!("ended with status {status}"),
        (_, None) => "was ended by a signal".to_owned(),
    };
    match lines(&ended.errors) {
        said if said.is_empty() => how,
        said => format!("{how}: {said}"),
    }
}

/// apt's own words of what went wrong. A proxy's address can have a password in it.
fn lines(output: &str) -> String {
    let of = |begins: &[&str]| -> Vec<String> {
        let lines = output.lines().map(str::trim);
        let lines = lines.filter(|line| begins.iter().any(|it| line.starts_with(it)));
        lines
            .map(|line| printable(&work::without_secrets(line, None)))
            .collect()
    };
    let mut said = of(&["E:", "dpkg: error"]);
    said.dedup();
    said.truncate(SHOWN);
    said.join(" ").trim_end_matches('.').to_owned()
}

/// The newest version of a package that a source has, from what `apt-cache madison` says. The
/// newest comes first.
fn newest<'a>(offered: &'a str, name: &str, address: &str) -> Option<&'a str> {
    let is_version = |text: &str| {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || ".+-:~".contains(c);
        !text.is_empty() && text.chars().all(is_plain)
    };
    offered.lines().find_map(|line| {
        let mut cells = line.split('|').map(str::trim);
        let (of, version, from) = (cells.next()?, cells.next()?, cells.next()?);
        (of == name && from.starts_with(address) && is_version(version)).then_some(version)
    })
}

/// Why what apt would do is not done: it says so with `Remv` for a package that goes, and names
/// the version that is there in square brackets.
fn objection(plan: &str) -> Option<String> {
    let mut changed = Vec::new();
    for line in plan.lines() {
        let mut words = line.split_ascii_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some("Remv"), Some(name), _) => changed.push(name),
            (Some("Inst"), Some(name), Some(was)) if was.starts_with('[') => changed.push(name),
            _ => {}
        }
    }
    (!changed.is_empty()).then(|| {
        format!(
            "apt would remove, replace or upgrade what is there: {}. hostmux does not do that. \
             Bring the system up to date yourself, with `apt-get update` and `apt-get upgrade`, \
             start it again if it has a new kernel, and run setup again",
            printable(&changed.join(", "))
        )
    })
}
