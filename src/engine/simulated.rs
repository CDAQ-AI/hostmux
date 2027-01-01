//! A machine for setup that exists only in memory, for tests.
//!
//! It plays the files, the users, Docker and systemd. Any call that changes it
//! can be made to fail, before or after it took effect, or to be the last one of
//! the process.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use super::host::{
    About, Act, BESIDE, FileAt, Found, HostError, Kind, LONGEST, Look, Package, Reload, Service,
};
use super::packages::What;
use super::program::PROGRAM;
use super::work::WORK;
use crate::coordinator::book;
use crate::digest::sha256;
use crate::local::client::Silence;
use crate::machine::long::{Ended, Long};
use crate::machine::{Container, Gpu, Reading};
use crate::names::GpuId;
use crate::service::{SETTINGS, STATE_DIRECTORY};

/// The file by which systemd knows the coordinator.
const UNIT: &str = "/etc/systemd/system/hostmux.service";

/// What goes wrong with a call that changes something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It fails and does nothing.
    FailsBefore,
    /// It does what was asked and fails.
    FailsAfter,
    /// The process ends before it.
    EndsBefore,
    /// The process ends in the middle of it: a file was written beside its place,
    /// a user has no group yet, or a user is gone and its group is not. Where a
    /// call has no middle, this is the same as before it.
    EndsWithin,
    /// The process ends after it.
    EndsAfter,
}

/// Something at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// A file.
    File(FileAt),
    /// A directory: its mode, owner and group.
    Directory(u32, u32, u32),
    /// A program, which is larger than any file that setup reads.
    Program {
        /// Which build of which program it is.
        build: String,
        /// Its mode.
        mode: u32,
        /// Its owner.
        uid: u32,
    },
    /// A link.
    Link,
    /// The same, made by another user than root.
    LinkOf(u32),
    /// One of root's that leads there.
    LinkTo(String),
}

impl Item {
    fn about(&self) -> About {
        let (kind, mode, uid, gid) = match self {
            Self::File(file) => (Kind::File, file.mode, file.uid, file.gid),
            Self::Program { mode, uid, .. } => (Kind::File, *mode, *uid, 0),
            Self::Directory(mode, uid, gid) => (Kind::Directory, *mode, *uid, *gid),
            Self::Link | Self::LinkTo(_) => (Kind::Other, 0o777, 0, 0),
            Self::LinkOf(uid) => (Kind::Other, 0o777, *uid, 0),
        };
        About {
            kind,
            mode,
            uid,
            gid,
        }
    }
}

/// Everything about the machine that a change can reach. Two machines are the
/// same if theirs are equal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content {
    /// The files and directories.
    pub items: BTreeMap<String, Item>,
    /// The runtimes that Docker has now.
    pub runtimes: BTreeSet<String>,
    /// The runtime that a file told Docker to use by default. It keeps it when the
    /// file no longer says so.
    pub default_runtime: Option<String>,
    /// The services.
    pub services: BTreeMap<String, Service>,
    /// Docker's containers, running or not, each with the runtime that it was made
    /// with. No reload touches one.
    pub containers: BTreeMap<String, String>,
    /// The packages that are installed.
    pub packages: BTreeMap<String, Package>,
    /// The commands that are installed.
    pub commands: BTreeSet<String>,
}

/// What goes wrong with apt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Apt {
    /// Somebody else has its lock for so many more calls.
    pub locked_for: usize,
    /// A publisher's source does not answer, answers with something else, or with another key.
    pub bad_lists: bool,
    /// Ubuntu's own sources do not answer.
    pub bad_ubuntu: bool,
    /// A publisher's source is empty.
    pub is_empty: bool,
    /// What apt says of others' packages if it is asked what it would do.
    pub would: String,
    /// An installation fails, with this many of the packages there and the next one in part.
    pub fails_after: Option<usize>,
    /// An installation fails before the first package.
    pub refuses: bool,
    /// dpkg stops once the packages that the named one needs are there, with their programs, and
    /// before the named one is.
    pub stops_early: bool,
    /// It says that all went well, and nothing is installed.
    pub lies: bool,
    /// What it says is so long that only the end of it can be read.
    pub is_endless: bool,
    /// The same for what it says that it would do.
    pub is_plan_endless: bool,
}

/// Plays a marketplace's installer: what it does to the machine with its arguments, and how it
/// ends.
pub type Plays = Arc<dyn Fn(&mut Content, &[String]) -> Ended + Send + Sync>;

/// Answers what the coordinator is asked: the method, the path and the body.
pub type Answers =
    Arc<dyn Fn(&str, &str, Option<&Value>) -> Result<(u16, Value), Silence> + Send + Sync>;

/// Who is at the coordinator's socket.
#[derive(Clone, Default)]
enum At {
    /// The coordinator, as far as it runs. All that it says is which settings it read.
    #[default]
    Itself,
    Nobody,
    Someone(Answers),
}

type Meanwhile = Box<dyn FnOnce(&mut Content) + Send>;

#[derive(Default)]
struct Inner {
    content: Content,
    variables: BTreeMap<String, String>,
    broken: BTreeSet<&'static str>,
    program: String,
    gpus: Vec<Gpu>,
    /// Another processor than x86-64.
    processor: Option<&'static str>,
    free: u64,
    is_user: bool,
    /// The coordinator ends soon after each start if its settings hold this text.
    crashes_on: Option<String>,
    /// The same for one that is started from this build of the program.
    crashing_build: Option<String>,
    /// From which call on it does.
    crashing_from: usize,
    /// The build that the coordinator was started from last.
    runs_build: Option<String>,
    /// systemd refuses every start of the coordinator.
    refuses_starts: bool,
    /// The one that was started last does so, and systemd starts it again.
    is_crashing: bool,
    /// How often a crashing one was looked at since it was started.
    glances: usize,
    deaf_docker: bool,
    fault: Option<(usize, Fault)>,
    has_ended: bool,
    /// The settings that the coordinator read when it was started last.
    has_read: Option<String>,
    calls: Vec<String>,
    reads: usize,
    /// The read that gets no answer.
    silent_read: Option<usize>,
    meanwhile: BTreeMap<usize, Meanwhile>,
    /// The same before a read.
    before_reads: BTreeMap<usize, Meanwhile>,
    /// Another process has the lock.
    is_anothers_lock: bool,
    /// The version that a build calls itself. Any other is this build's.
    versions: BTreeMap<String, String>,
    /// How many questions a coordinator of a build leaves without an answer after its start.
    silent_for: BTreeMap<String, usize>,
    /// How many looks a coordinator of a build runs for before it ends, without an answer.
    ends_after: BTreeMap<String, usize>,
    /// How often it was asked since it was started.
    asked: usize,
    /// Who answers at the coordinator's socket.
    coordinator: At,
    /// The GPUs that a process computes on, and the running containers that have some.
    busy: BTreeSet<GpuId>,
    running: Vec<Container>,
    apt: Apt,
    installer: Option<Plays>,
    /// The arguments that the installer was run with last.
    ran: Vec<String>,
}

/// The machine.
#[derive(Clone, Default)]
pub struct SimulatedHost {
    inner: Arc<Mutex<Inner>>,
    is_locked: Arc<Mutex<bool>>,
    /// The build that this process runs, if it is not the one of whoever set the machine up.
    runs: Option<String>,
}

struct Lock(Arc<Mutex<bool>>);

impl Drop for Lock {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }
}

/// The directories of the simulated machine, as Ubuntu has them.
const DIRECTORIES: &[&str] = &[
    "/",
    "/etc",
    "/etc/docker",
    "/etc/systemd",
    "/etc/systemd/system",
    "/etc/apt",
    "/etc/apt/keyrings",
    "/etc/apt/sources.list.d",
    "/proc",
    "/proc/net",
    "/usr",
    "/usr/bin",
    "/usr/lib",
    "/usr/local",
    "/usr/local/bin",
    "/usr/share",
    "/usr/share/keyrings",
    "/var",
    "/var/lib",
];

/// Docker's configuration on the simulated machine. The layout is deliberate:
/// setup has to keep it.
pub const DOCKER: &str = r#"{
    "exec-opts": ["native.cgroupdriver=cgroupfs"],
    "live-restore": true,
    "runtimes": {
        "nvidia": { "path": "/var/lib/other/shim", "runtimeArgs": [] }
    }
}
"#;

impl SimulatedHost {
    /// A machine on which every condition is met: a supported system, two GPUs,
    /// and Docker with a runtime of another marketplace's.
    ///
    /// # Panics
    ///
    /// Never: every identifier it makes is valid.
    #[must_use]
    pub fn ready() -> Self {
        let host = Self::default();
        {
            let mut inner = host.inner();
            inner.program = "hostmux".to_owned();
            inner.free = 1 << 40;
            inner.content.commands = ["docker", "nvidia-smi", "systemctl"]
                .map(str::to_owned)
                .into();
            inner.gpus = (0..2)
                .map(|index| Gpu {
                    id: GpuId::try_from(format!("GPU-{index:08}")).expect("a valid identifier"),
                    index,
                    name: "Simulated GPU".to_owned(),
                })
                .collect();
            for path in DIRECTORIES {
                let directory = Item::Directory(0o755, 0, 0);
                inner.content.items.insert((*path).to_owned(), directory);
            }
            for (path, build) in [
                ("/usr/bin/nvidia-container-runtime", "NVIDIA's"),
                ("/usr/local/bin/hostmux", "hostmux"),
            ] {
                let program = Item::Program {
                    build: build.to_owned(),
                    mode: 0o755,
                    uid: 0,
                };
                inner.content.items.insert(path.to_owned(), program);
            }
            let link = ("/etc/os-release".to_owned(), Item::Link);
            inner.content.items.extend([link]);
            let own = ["runc", "io.containerd.runc.v2"].map(str::to_owned);
            inner.content.runtimes = own.into();
            inner.content.services.insert(
                "docker".to_owned(),
                Service {
                    is_known: true,
                    is_enabled: true,
                    is_active: true,
                    is_changing: false,
                },
            );
        }
        host.put("/usr/lib/os-release", "ID=ubuntu\nVERSION_ID=\"22.04\"\n");
        host.put(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\n\
             nobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n\
             owner:x:1000:1000::/home/owner:/bin/bash\n",
        );
        host.put(
            "/etc/group",
            "root:x:0:\nnogroup:x:65534:\ndocker:x:998:owner\nowner:x:1000:\n",
        );
        host.put("/etc/docker/daemon.json", DOCKER);
        host.put(DRIVER, "NVRM version: NVIDIA UNIX Open Kernel Module\n");
        host.put("/proc/sys/kernel/osrelease", "6.8.0-1-generic\n");
        host.put(
            "/etc/apt/sources.list",
            "deb http://archive.ubuntu.com/ubuntu jammy main\n",
        );
        host.put_gpu("0000:01:00.0", "0x2684", "0x030000");
        host.put_gpu("0000:02:00.0", "0x2684", "0x030000");
        // SSH listens, and nothing else.
        let row = format!("{:08X}:{:04X} {:08X}:{:04X} 0A", 0, 22, 0, 0);
        host.put(
            "/proc/net/tcp",
            &format!("  sl  local_address rem_address   st\n   0: {row}\n"),
        );
        host.change(reload_docker);
        host
    }

    /// The same machine as a fresh system has it: the GPUs are in it, and neither their driver nor
    /// Docker nor NVIDIA's container toolkit.
    #[must_use]
    pub fn fresh() -> Self {
        let host = Self::ready();
        host.change(|content| {
            let gone = [
                "/etc/docker",
                "/etc/docker/daemon.json",
                "/usr/bin/nvidia-container-runtime",
                DRIVER,
            ];
            gone.iter()
                .for_each(|path| drop(content.items.remove(*path)));
            content.services.clear();
            content.runtimes.clear();
            content.commands = ["systemctl", "python3", "wget", "curl", "lsb_release"]
                .map(str::to_owned)
                .into();
            for name in ["python3", "python3-requests", "wget"] {
                install(content, name, "1");
            }
        });
        let groups = "root:x:0:\nnogroup:x:65534:\nowner:x:1000:\n";
        host.put("/etc/group", groups);
        host
    }

    /// Puts something of NVIDIA's on the PCI bus.
    pub fn put_gpu(&self, slot: &str, device: &str, class: &str) {
        let at = format!("{PCI}/{slot}");
        self.change(|content| {
            for path in ["/sys", "/sys/bus", "/sys/bus/pci", PCI, at.as_str()] {
                let directory = Item::Directory(0o755, 0, 0);
                content.items.insert(path.to_owned(), directory);
            }
        });
        for (name, value) in [("vendor", "0x10de"), ("device", device), ("class", class)] {
            self.put(&format!("{at}/{name}"), &format!("{value}\n"));
        }
    }

    /// Starts the whole machine again: a driver that was installed since is in use then, and
    /// nothing that ran goes on. This process is a new one.
    pub fn reboot(&self) {
        self.restart();
        let has_driver = self.content().commands.contains("nvidia-smi");
        if has_driver {
            let content = self.content();
            let own = content.packages.get("libnvidia-compute");
            let version = own.map_or("550", |it| &it.version);
            let text =
                format!("NVRM version: NVIDIA UNIX Open Kernel Module  {version}  Release\n");
            self.put(DRIVER, &text);
        }
    }

    /// Has apt go wrong.
    pub fn set_apt(&self, apt: Apt) {
        self.inner().apt = apt;
    }

    /// Whoever runs a marketplace's installer runs this.
    pub fn set_installer(&self, plays: Plays) {
        self.inner().installer = Some(plays);
    }

    /// The arguments that the installer was run with last.
    #[must_use]
    pub fn ran(&self) -> Vec<String> {
        self.inner().ran.clone()
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Everything that a change can reach.
    #[must_use]
    pub fn content(&self) -> Content {
        self.inner().content.clone()
    }

    /// Changes the machine from outside, as someone else would.
    pub fn change(&self, change: impl FnOnce(&mut Content)) {
        change(&mut self.inner().content);
    }

    /// Puts a file of root's there that everyone can read.
    pub fn put(&self, path: &str, text: &str) {
        let file = FileAt {
            bytes: text.as_bytes().to_vec(),
            mode: 0o644,
            uid: 0,
            gid: 0,
        };
        self.change(|content| {
            content.items.insert(path.to_owned(), Item::File(file));
        });
    }

    /// What a file holds, as text.
    #[must_use]
    pub fn text(&self, path: &str) -> Option<String> {
        match self.inner().content.items.get(path) {
            Some(Item::File(file)) => Some(String::from_utf8_lossy(&file.bytes).into_owned()),
            _ => None,
        }
    }

    /// Sets a variable of the process's environment.
    pub fn set_variable(&self, name: &str, value: &str) {
        self.inner()
            .variables
            .insert(name.to_owned(), value.to_owned());
    }

    /// Has a part of the machine not answer: `docker`, `systemctl`, `nvidia-smi`
    /// or a path.
    pub fn break_down(&self, what: &'static str) {
        self.inner().broken.insert(what);
    }

    /// Has every part answer again.
    pub fn mend(&self) {
        self.inner().broken.clear();
    }

    /// Takes a command away.
    pub fn uninstall_command(&self, name: &str) {
        self.inner().content.commands.remove(name);
    }

    /// The machine has another processor.
    pub fn set_processor(&self, name: &'static str) {
        self.inner().processor = Some(name);
    }

    /// The driver shows these GPUs.
    pub fn set_gpus(&self, gpus: Vec<Gpu>) {
        self.inner().gpus = gpus;
    }

    /// A process computes on these GPUs, and these containers run.
    pub fn set_on_gpus(&self, busy: BTreeSet<GpuId>, running: Vec<Container>) {
        let mut inner = self.inner();
        (inner.busy, inner.running) = (busy, running);
    }

    /// Leaves this much free space, in bytes.
    pub fn set_free_space(&self, free: u64) {
        self.inner().free = free;
    }

    /// The process that looks is not root's.
    pub fn become_user(&self) {
        self.inner().is_user = true;
    }

    /// Has the coordinator end soon after each start. systemd starts it again and
    /// again after a wait, so that it is seldom found running.
    pub fn set_crashes(&self, crashes: bool) {
        self.inner().crashes_on = crashes.then(String::new);
    }

    /// The same, for settings that hold this text.
    pub fn set_crashes_on(&self, text: &str) {
        self.inner().crashes_on = Some(text.to_owned());
    }

    /// The same machine as a process sees it that runs another build of hostmux.
    #[must_use]
    pub fn as_build(&self, build: &str) -> Self {
        Self {
            runs: Some(build.to_owned()),
            ..self.clone()
        }
    }

    /// Has a coordinator end soon after each start if it is started from this build.
    pub fn set_crashing_build(&self, build: Option<&str>) {
        self.set_crashing_from(build, 0);
    }

    /// The same for each start after this call that changes something, the first being number 0.
    pub fn set_crashing_from(&self, build: Option<&str>, call: usize) {
        let mut inner = self.inner();
        inner.crashing_build = build.map(str::to_owned);
        inner.crashing_from = call;
    }

    /// Has a build call itself this version.
    pub fn set_version(&self, build: &str, version: &str) {
        let mut inner = self.inner();
        inner.versions.insert(build.to_owned(), version.to_owned());
    }

    /// Has a coordinator of this build answer nothing for so many questions after each start, as
    /// one that is at its first look.
    pub fn set_silent_for(&self, build: &str, questions: usize) {
        let mut inner = self.inner();
        inner.silent_for.insert(build.to_owned(), questions);
    }

    /// Has a coordinator of this build end after it was seen running so often, each time before it
    /// has answered anything.
    pub fn set_ends_after(&self, build: &str, looks: usize) {
        self.inner().ends_after.insert(build.to_owned(), looks);
    }

    /// A coordinator that ended again and again stays up from now on, without another start.
    pub fn settle(&self) {
        self.inner().is_crashing = false;
    }

    /// The build that the coordinator was started from last.
    #[must_use]
    pub fn build_in_use(&self) -> Option<String> {
        self.inner().runs_build.clone()
    }

    /// Which build is at a path.
    #[must_use]
    pub fn build_at(&self, path: &str) -> Option<String> {
        match self.inner().content.items.get(path) {
            Some(Item::Program { build, .. }) => Some(build.clone()),
            _ => None,
        }
    }

    fn put_program(
        &self,
        name: String,
        path: &str,
        build: impl Fn(&Inner) -> Option<String>,
    ) -> Result<(), HostError> {
        let half = |inner: &mut Inner| {
            let items = &mut inner.content.items;
            if matches!(items.get(parent(path)), Some(Item::Directory(..))) {
                let half = Item::Program {
                    build: "half of one".to_owned(),
                    mode: 0o600,
                    uid: 0,
                };
                items.insert(beside(path), half);
            }
        };
        self.call_in_two(name, half, |inner| {
            let build = build(inner).ok_or("there is no program to copy")?;
            let items = &mut inner.content.items;
            if !matches!(items.get(parent(path)), Some(Item::Directory(..))) {
                return Err("there is no such directory".to_owned());
            }
            items.remove(&beside(path));
            let program = Item::Program {
                build,
                mode: 0o755,
                uid: 0,
            };
            items.insert(path.to_owned(), program);
            Ok(())
        })
    }

    /// Has systemd refuse every start of the coordinator. It does so by itself after one that
    /// ended again and again, if the service's file does not take its limit away.
    pub fn set_refuses_starts(&self, refuses: bool) {
        self.inner().refuses_starts = refuses;
    }

    /// Has Docker keep its old configuration when it is to read it again.
    pub fn set_deaf_docker(&self, deaf: bool) {
        self.inner().deaf_docker = deaf;
    }

    /// Has someone answer at the coordinator's socket, or nobody. Otherwise the coordinator says
    /// there which settings it read, as long as it runs, and nothing else.
    pub fn set_coordinator(&self, answers: Option<Answers>) {
        self.inner().coordinator = answers.map_or(At::Nobody, At::Someone);
    }

    /// Something goes wrong with a call that changes something, the first being
    /// number 0. Calls are counted anew.
    pub fn set_fault(&self, call: usize, fault: Fault) {
        let mut inner = self.inner();
        inner.fault = Some((call, fault));
        inner.calls.clear();
    }

    /// A new process, with nothing going wrong. Calls and reads are counted anew.
    pub fn restart(&self) {
        let mut inner = self.inner();
        inner.fault = None;
        inner.has_ended = false;
        inner.calls.clear();
        inner.reads = 0;
        inner.silent_read = None;
        inner.meanwhile.clear();
        inner.before_reads.clear();
    }

    /// Whether the process was ended by a fault.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.inner().has_ended
    }

    /// Changes the machine right before a call that changes it, the first being
    /// number 0.
    pub fn before_call(&self, call: usize, change: impl FnOnce(&mut Content) + Send + 'static) {
        self.inner().meanwhile.insert(call, Box::new(change));
    }

    /// The same right before a read, the first being number 0. Reads are counted anew.
    pub fn before_read(&self, read: usize, change: impl FnOnce(&mut Content) + Send + 'static) {
        let mut inner = self.inner();
        inner.before_reads.insert(read, Box::new(change));
        inner.reads = 0;
    }

    /// Whether something goes wrong with a call or a read of this process.
    #[must_use]
    pub fn is_disturbed(&self) -> bool {
        let inner = self.inner();
        inner.fault.is_some() || inner.silent_read.is_some() || !inner.broken.is_empty()
    }

    /// Whether the coordinator that was started last ends again and again.
    #[must_use]
    pub fn is_crashing(&self) -> bool {
        self.inner().is_crashing
    }

    /// Every call that changed something, or was to.
    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        self.inner().calls.clone()
    }

    /// The settings that the coordinator read when it was started last. They are what it goes
    /// by, whatever is on the disk now.
    #[must_use]
    pub fn settings_in_use(&self) -> Option<String> {
        self.inner().has_read.clone()
    }

    /// How often the machine was read.
    #[must_use]
    pub fn reads(&self) -> usize {
        self.inner().reads
    }

    /// Has the machine give no answer to one read, the first being number 0.
    /// Reads are counted anew.
    pub fn set_silent_read(&self, read: usize) {
        let mut inner = self.inner();
        inner.silent_read = Some(read);
        inner.reads = 0;
    }

    /// Another setup is running, or not any more.
    pub fn set_locked(&self, locked: bool) {
        *self
            .is_locked
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = locked;
        self.inner().is_anothers_lock = locked;
    }

    fn call<T>(
        &self,
        name: String,
        does: impl FnOnce(&mut Inner) -> Result<T, String>,
    ) -> Result<T, HostError> {
        self.call_in_two(name, |_| {}, does)
    }

    /// A call that can end half-way, with what is there then.
    fn call_in_two<T>(
        &self,
        name: String,
        half: impl FnOnce(&mut Inner),
        does: impl FnOnce(&mut Inner) -> Result<T, String>,
    ) -> Result<T, HostError> {
        let mut inner = self.inner();
        let ended = || HostError("the process has ended".to_owned());
        if inner.has_ended {
            return Err(ended());
        }
        let number = inner.calls.len();
        if let Some(change) = inner.meanwhile.remove(&number) {
            change(&mut inner.content);
        }
        inner.calls.push(name.clone());
        let fault = inner.fault.filter(|(at, _)| *at == number).map(|it| it.1);
        let failed = || HostError(format!("{name}: it failed, as the test wants"));
        match fault {
            Some(Fault::FailsBefore) => return Err(failed()),
            Some(Fault::EndsBefore) => {
                inner.has_ended = true;
                return Err(ended());
            }
            Some(Fault::EndsWithin) => {
                half(&mut inner);
                inner.has_ended = true;
                return Err(ended());
            }
            _ => {}
        }
        let done = does(&mut inner).map_err(|why| HostError(format!("{name}: {why}")));
        match fault {
            Some(Fault::FailsAfter) => Err(failed()),
            Some(Fault::EndsAfter) => {
                inner.has_ended = true;
                Err(ended())
            }
            _ => done,
        }
    }

    fn look<T>(
        &self,
        part: &str,
        read: impl FnOnce(&Inner) -> Result<T, String>,
    ) -> Result<T, HostError> {
        let mut inner = self.inner();
        let number = inner.reads;
        inner.reads += 1;
        if let Some(change) = inner.before_reads.remove(&number) {
            change(&mut inner.content);
        }
        if inner.has_ended {
            return Err(HostError("the process has ended".to_owned()));
        }
        if inner.broken.contains(part) || inner.silent_read == Some(number) {
            return Err(HostError(format!("{part} does not answer")));
        }
        read(&inner).map_err(HostError)
    }
}

fn parent(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) | None => "/",
        Some((parent, _)) => parent,
    }
}

/// Where a file is written before it takes its place.
fn beside(path: &str) -> String {
    format!("{path}{BESIDE}")
}

/// The number that the system gives the next user of its own: from 997 down.
fn free_number(content: &Content) -> u32 {
    let mut taken = rows(content, "/etc/passwd");
    taken.extend(rows(content, "/etc/group"));
    let is_taken = |id: &u32| {
        let id = id.to_string();
        let mut rows = taken.iter();
        rows.any(|row| row.split(':').nth(2) == Some(id.as_str()))
    };
    (1..=997).rev().find(|id| !is_taken(id)).expect("a number")
}

/// Docker reads its configuration again. It drops the runtimes that it had if the
/// file names any or none, and keeps them all if the file does not speak of
/// runtimes, or if it refuses the file. It tells nobody that it did. It refuses one
/// that lacks the default runtime, also if only its memory names that.
fn reload_docker(content: &mut Content) {
    let text = match content.items.get("/etc/docker/daemon.json") {
        Some(Item::File(file)) => String::from_utf8_lossy(&file.bytes).into_owned(),
        _ => return,
    };
    let Ok(data) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let own = ["runc", "io.containerd.runc.v2"].map(str::to_owned);
    let has = match data.get("runtimes").and_then(|it| it.as_object()) {
        Some(named) => named.keys().cloned().chain(own).collect(),
        None => content.runtimes.clone(),
    };
    let default = data.get("default-runtime").and_then(|it| it.as_str());
    let default = default.map(str::to_owned);
    let default = default.or_else(|| content.default_runtime.clone());
    if default.as_ref().is_none_or(|name| has.contains(name)) {
        content.runtimes = has;
        content.default_runtime = default;
    }
}

/// systemd reads its files again. One that runs goes on without its file, and the link of one that
/// starts with the machine stays.
fn reload_systemd(content: &mut Content) {
    let names = content.items.keys().filter_map(|path| unit(path));
    let names: Vec<String> = names.chain(["docker".to_owned()]).collect();
    content.services.retain(|name, service| {
        service.is_known = names.contains(name);
        service.is_known || service.is_active || service.is_enabled
    });
    for name in names {
        content.services.entry(name).or_default().is_known = true;
    }
}

/// Whether settings name a key's file that is not there. The coordinator ends then.
fn lacks_a_key(content: &Content, settings: &str) -> bool {
    let settings: serde_json::Value = serde_json::from_str(settings).unwrap_or_default();
    let watched = settings["watched"].as_array().into_iter().flatten();
    let mut keys = watched.filter_map(|entry| entry["key_file"].as_str());
    keys.any(|path| !content.items.contains_key(path))
}

/// Whether the coordinator's file of holds is gone or damaged. It ends then.
fn lacks_its_book(content: &Content) -> bool {
    match content
        .items
        .get(&format!("{STATE_DIRECTORY}/{}", book::FILE))
    {
        Some(Item::File(file)) => book::read_book(&file.bytes).is_err(),
        _ => true,
    }
}

/// systemd starts the coordinator, and makes the directory for its state if it is gone. The
/// coordinator ends at once without its book there.
fn start_coordinator(inner: &mut Inner) -> Result<(), String> {
    let content = &mut inner.content;
    // systemd counts the starts of its own too.
    let unit = content.items.get(UNIT);
    let has_limit = match unit {
        Some(Item::File(file)) => {
            !String::from_utf8_lossy(&file.bytes).contains("\nStartLimitIntervalSec=0\n")
        }
        _ => false,
    };
    if inner.refuses_starts || inner.is_crashing && has_limit {
        return Err("Start request repeated too quickly".to_owned());
    }
    let settings = match content.items.get(SETTINGS) {
        Some(Item::File(file)) => String::from_utf8_lossy(&file.bytes).into_owned(),
        // The condition of the service is not met, which is no failure.
        _ => return Ok(()),
    };
    if !rows(content, "/etc/passwd")
        .iter()
        .any(|row| is_row(row, "hostmux"))
    {
        return Err("the service has no user".to_owned());
    }
    known(inner, "hostmux")?.is_active = true;
    let build = match inner.content.items.get(PROGRAM) {
        Some(Item::Program { build, .. }) => Some(build.clone()),
        _ => None,
    };
    let crashes_on = inner.crashes_on.as_ref();
    let is_due = build.is_some() && inner.calls.len() >= inner.crashing_from;
    inner.is_crashing = is_due && inner.crashing_build == build
        || crashes_on.is_some_and(|text| settings.contains(text))
        || lacks_a_key(&inner.content, &settings)
        || lacks_its_book(&inner.content);
    inner.runs_build = build;
    inner.has_read = Some(settings);
    inner.glances = 0;
    inner.asked = 0;
    let items = &mut inner.content.items;
    let directory = Item::Directory(0o700, 997, 997);
    items.entry(STATE_DIRECTORY.to_owned()).or_insert(directory);
    Ok(())
}

/// An ordinary user is kept out of what is closed to others, and of all that is
/// in a directory that is.
fn may_reach(inner: &Inner, path: &str) -> Result<(), String> {
    let mut at = path;
    while inner.is_user && at != "/" {
        at = parent(at);
        if matches!(inner.content.items.get(at), Some(Item::Directory(mode, ..)) if mode & 1 == 0) {
            return Err("it cannot be read: permission denied".to_owned());
        }
    }
    Ok(())
}

/// Rows of `/etc/passwd` or `/etc/group`.
fn rows(content: &Content, path: &str) -> Vec<String> {
    match content.items.get(path) {
        Some(Item::File(file)) => String::from_utf8_lossy(&file.bytes)
            .lines()
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn set_rows(content: &mut Content, path: &str, rows: &[String]) {
    if let Some(Item::File(file)) = content.items.get_mut(path) {
        file.bytes = rows
            .iter()
            .flat_map(|row| [row.as_bytes(), b"\n"].concat())
            .collect();
    }
}

fn is_row(row: &str, name: &str) -> bool {
    row.split(':').next() == Some(name)
}

impl Look for SimulatedHost {
    fn is_root(&self) -> bool {
        !self.inner().is_user
    }

    fn find(&self, path: &str) -> Result<Found, HostError> {
        self.look(path, |inner| {
            may_reach(inner, path)?;
            let item = inner.content.items.get(path);
            if let Some(Item::File(FileAt { mode, .. })) = item {
                if inner.is_user && mode & 0o004 == 0 {
                    return Err("it cannot be read: permission denied".to_owned());
                }
            }
            Ok(match item {
                None => Found::Nothing,
                Some(Item::Link | Item::LinkOf(_) | Item::LinkTo(_)) => Found::Other,
                Some(Item::Program { .. }) => return Err("it is too large".to_owned()),
                Some(Item::File(file)) if file.bytes.len() as u64 > LONGEST => {
                    return Err("it is too large".to_owned());
                }
                Some(Item::File(file)) => Found::File(file.clone()),
                Some(&Item::Directory(mode, uid, gid)) => Found::Directory { mode, uid, gid },
            })
        })
    }

    fn both_ends(&self, path: &str) -> Result<Vec<Vec<u8>>, HostError> {
        self.look(path, |inner| {
            may_reach(inner, path)?;
            // Whoever opens a link without following it gets an error.
            if let Some(Item::Link | Item::LinkOf(_) | Item::LinkTo(_)) =
                inner.content.items.get(path)
            {
                return Err("it is a link".to_owned());
            }
            let Some(Item::File(file)) = inner.content.items.get(path) else {
                return Ok(Vec::new());
            };
            let (bytes, longest) = (&file.bytes, usize::try_from(LONGEST).unwrap_or(usize::MAX));
            Ok(match bytes.len().checked_sub(longest) {
                None | Some(0) => vec![bytes.clone()],
                Some(from) => vec![bytes[..longest].to_vec(), bytes[from..].to_vec()],
            })
        })
    }

    fn leads_to(&self, path: &str) -> Result<Option<String>, HostError> {
        self.look(path, |inner| {
            may_reach(inner, path)?;
            Ok(match inner.content.items.get(path) {
                Some(Item::LinkTo(to)) => Some(to.clone()),
                Some(Item::Link | Item::LinkOf(_)) => Some("elsewhere".to_owned()),
                _ => None,
            })
        })
    }

    fn about(&self, path: &str) -> Result<Option<About>, HostError> {
        self.look(path, |inner| {
            may_reach(inner, path)?;
            Ok(inner.content.items.get(path).map(Item::about))
        })
    }

    fn free_space(&self, _: &str) -> Result<u64, HostError> {
        self.look("free space", |inner| Ok(inner.free))
    }

    fn entries(&self, path: &str) -> Result<Vec<String>, HostError> {
        self.look(path, |inner| {
            may_reach(inner, path)?;
            let items = &inner.content.items;
            if items
                .get(path)
                .is_some_and(|it| !matches!(it, Item::Directory(..)))
            {
                return Err("it is no directory".to_owned());
            }
            let inside = items.keys().filter(|inside| parent(inside) == path);
            let name = |inside: &String| inside.rsplit('/').next().unwrap_or_default().to_owned();
            Ok(inside.map(name).collect())
        })
    }

    fn is_this_program(&self, path: &str) -> Result<bool, HostError> {
        self.look(path, |inner| match inner.content.items.get(path) {
            Some(Item::Program { build, .. }) => {
                Ok(build == self.runs.as_ref().unwrap_or(&inner.program))
            }
            _ => Err(format!("{path} cannot be compared")),
        })
    }

    fn digest(&self, path: &str) -> Result<Option<String>, HostError> {
        self.look(path, |inner| match inner.content.items.get(path) {
            None => Ok(None),
            Some(Item::Program { build, .. }) => Ok(Some(sha256(build.as_bytes()))),
            Some(Item::File(file)) => Ok(Some(sha256(&file.bytes))),
            Some(_) => Err(format!("{path} cannot be read")),
        })
    }

    fn is_locked(&self, _: &str) -> Result<bool, HostError> {
        self.look("/proc/locks", |inner| Ok(inner.is_anothers_lock))
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.inner().variables.get(name).cloned()
    }

    fn processor(&self) -> &'static str {
        self.inner().processor.unwrap_or("x86_64")
    }

    fn has_command(&self, name: &str) -> bool {
        self.inner().content.commands.contains(name)
    }

    fn gpus(&self) -> Result<Vec<Gpu>, HostError> {
        self.look("nvidia-smi", |inner| {
            match inner.content.items.contains_key(DRIVER) {
                true => Ok(inner.gpus.clone()),
                false => Err("nvidia-smi failed (exit status: 9)".to_owned()),
            }
        })
    }

    fn on_gpus(&self) -> Result<(Reading, Vec<Container>), HostError> {
        let gpus = self.gpus()?;
        self.look("docker", |inner| {
            let busy = inner.busy.clone();
            Ok((Reading { gpus, busy }, inner.running.clone()))
        })
    }

    fn docker_runtimes(&self) -> Result<BTreeSet<String>, HostError> {
        self.look("docker", |inner| match docker(&inner.content) {
            // Whoever is not in the group cannot reach it.
            _ if inner.is_user => Err("docker failed (exit status: 1)".to_owned()),
            Service {
                is_active: true, ..
            } => Ok(inner.content.runtimes.clone()),
            _ => Err("docker does not run".to_owned()),
        })
    }

    fn containers_of(&self, runtime: &str) -> Result<BTreeSet<String>, HostError> {
        self.docker_runtimes()?;
        let inner = self.inner();
        let containers = inner.content.containers.iter();
        let of = containers.filter(|(_, with)| *with == runtime);
        Ok(of.map(|(name, _)| name.clone()).collect())
    }

    fn containers(&self) -> Result<BTreeSet<String>, HostError> {
        self.docker_runtimes()?;
        Ok(self.inner().content.containers.keys().cloned().collect())
    }

    fn packages(&self) -> Result<BTreeMap<String, Package>, HostError> {
        self.look("dpkg-query", |inner| Ok(inner.content.packages.clone()))
    }

    fn service(&self, name: &str) -> Result<Service, HostError> {
        self.look("systemctl", |inner| {
            let service = inner.content.services.get(name);
            Ok(service.copied().unwrap_or_default())
        })
        .map(|mut service| {
            let mut inner = self.inner();
            if name == "hostmux" && service.is_active && inner.is_crashing {
                inner.glances += 1;
                // It ends at once and waits two seconds for its next start, so that a
                // look each second seldom finds it running.
                service.is_active = inner.glances % 3 == 0;
                service.is_changing = !service.is_active;
                if service.is_active {
                    // It is started with what is on the disk by now, which may be put right.
                    let glances = inner.glances;
                    let _ = start_coordinator(&mut inner);
                    inner.glances = glances;
                }
            } else if name == "hostmux" && service.is_active {
                let build = inner.runs_build.clone().unwrap_or_default();
                if let Some(looks) = inner.ends_after.get(&build).copied() {
                    // The two seconds before systemd starts it again.
                    service.is_active = inner.glances % (looks + 2) < looks;
                    service.is_changing = !service.is_active;
                    inner.glances += 1;
                }
            }
            service
        })
    }

    fn read_coordinator(&self, _: &str, path: &str) -> Result<(u16, Value), Silence> {
        let nobody = || Err(Silence::NotAsked("nobody is at its socket".to_owned()));
        let at = self.inner().coordinator.clone();
        if matches!(at, At::Nobody) {
            return nobody();
        }
        let look = self.look("the coordinator", |_| Ok(()));
        look.map_err(|error| Silence::NotAsked(error.0))?;
        // The real one tells the host's own things to root alone, and knows no other user here.
        if self.inner().is_user {
            return Ok((403, serde_json::json!({ "code": "unknown_caller" })));
        }
        if let At::Someone(answers) = at {
            return answers("GET", path, None);
        }
        let mut inner = self.inner();
        let service = inner.content.services.get("hostmux");
        let runs = service.is_some_and(|it| it.is_active) && !inner.is_crashing;
        let build = inner.runs_build.clone().unwrap_or_default();
        inner.asked += 1;
        let is_silent = inner.ends_after.contains_key(&build)
            || inner
                .silent_for
                .get(&build)
                .is_some_and(|it| inner.asked <= *it);
        if runs && is_silent {
            return Err(Silence::Unclear(
                "the coordinator did not answer".to_owned(),
            ));
        }
        let version = inner.versions.get(&build);
        let version = version.map_or(crate::VERSION, String::as_str);
        match &inner.has_read {
            Some(read) if runs && path == "/v1/status" => Ok((
                200,
                serde_json::json!({
                    "settings_digest": sha256(read.as_bytes()),
                    "version": version,
                    // Everybody whom the settings name, as the host is told.
                    "other_marketplaces": crate::service::entries(read.as_bytes())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|it| it.name)
                        .collect::<Vec<_>>(),
                }),
            )),
            _ => nobody(),
        }
    }
}

impl Act for SimulatedHost {
    fn as_look(&self) -> &dyn Look {
        self
    }

    fn write(&self, path: &str, file: &FileAt) -> Result<(), HostError> {
        let half = |inner: &mut Inner| {
            let items = &mut inner.content.items;
            if matches!(items.get(parent(path)), Some(Item::Directory(..))) {
                let half = FileAt {
                    bytes: file.bytes.clone(),
                    mode: 0o600,
                    uid: 0,
                    gid: 0,
                };
                items.insert(beside(path), Item::File(half));
            }
        };
        self.call_in_two(format!("write {path}"), half, |inner| {
            let items = &mut inner.content.items;
            if !matches!(items.get(parent(path)), Some(Item::Directory(..))) {
                return Err("there is no such directory".to_owned());
            }
            items.remove(&beside(path));
            items.insert(path.to_owned(), Item::File(file.clone()));
            Ok(())
        })
    }

    fn install_this_program(&self, path: &str) -> Result<(), HostError> {
        self.put_program(format!("install {path}"), path, |inner| {
            Some(self.runs.clone().unwrap_or_else(|| inner.program.clone()))
        })
    }

    fn copy_program(&self, from: &str, to: &str) -> Result<(), HostError> {
        self.put_program(format!("copy {from} to {to}"), to, |inner| {
            match inner.content.items.get(from) {
                Some(Item::Program { build, .. }) => Some(build.clone()),
                _ => None,
            }
        })
    }

    fn clear_beside(&self, path: &str) -> Result<(), HostError> {
        self.call(format!("clear beside {path}"), |inner| {
            inner.content.items.remove(&beside(path));
            Ok(())
        })
    }

    fn remove_file(&self, path: &str) -> Result<(), HostError> {
        self.call(format!("remove {path}"), |inner| {
            if let Some(Item::Directory(..)) = inner.content.items.get(path) {
                return Err("it is a directory".to_owned());
            }
            inner.content.items.remove(&beside(path));
            inner.content.items.remove(path);
            Ok(())
        })
    }

    fn make_directory(&self, path: &str, mode: u32, uid: u32, gid: u32) -> Result<(), HostError> {
        self.call(format!("make {path}"), |inner| {
            let items = &mut inner.content.items;
            if items.contains_key(path) {
                return Err("it is there already".to_owned());
            }
            if !matches!(items.get(parent(path)), Some(Item::Directory(..))) {
                return Err("there is no such directory".to_owned());
            }
            items.insert(path.to_owned(), Item::Directory(mode, uid, gid));
            Ok(())
        })
    }

    fn remove_directory(&self, path: &str) -> Result<bool, HostError> {
        self.call(format!("remove {path}"), |inner| {
            let items = &mut inner.content.items;
            if items.keys().any(|inside| parent(inside) == path) {
                return Ok(false);
            }
            items.remove(path);
            Ok(true)
        })
    }

    fn add_user(&self, name: &str, home: &str, joins_group: bool) -> Result<(), HostError> {
        // The list of users is written before the list of groups.
        let half = |inner: &mut Inner| {
            let mut users = rows(&inner.content, "/etc/passwd");
            let id = free_number(&inner.content);
            users.push(format!("{name}:x:{id}:{id}::{home}:/usr/sbin/nologin"));
            set_rows(&mut inner.content, "/etc/passwd", &users);
        };
        self.call_in_two(format!("add the user {name}"), half, |inner| {
            let content = &mut inner.content;
            let id = free_number(content);
            let mut users = rows(content, "/etc/passwd");
            let mut groups = rows(content, "/etc/group");
            if users.iter().any(|row| is_row(row, name)) {
                return Err("it is there already".to_owned());
            }
            let group = groups.iter().find(|row| is_row(row, name));
            let gid = match (group, joins_group) {
                (Some(row), true) => row.split(':').nth(2).unwrap_or_default().to_owned(),
                (None, false) => id.to_string(),
                _ => return Err("the group is not as it was said to be".to_owned()),
            };
            if !joins_group {
                groups.push(format!("{name}:x:{gid}:"));
            }
            users.push(format!("{name}:x:{id}:{gid}::{home}:/usr/sbin/nologin"));
            set_rows(content, "/etc/passwd", &users);
            set_rows(content, "/etc/group", &groups);
            Ok(())
        })
    }

    fn leave_group(&self, name: &str) -> Result<(), HostError> {
        self.call(format!("take {name} out of its group"), |inner| {
            let content = &mut inner.content;
            let mut users = rows(content, "/etc/passwd");
            let user = users.iter_mut().find(|row| is_row(row, name));
            let user = user.ok_or("there is no such user")?;
            let mut cells: Vec<&str> = user.split(':').collect();
            cells[3] = "65534";
            *user = cells.join(":");
            set_rows(content, "/etc/passwd", &users);
            Ok(())
        })
    }

    fn remove_user(&self, name: &str) -> Result<(), HostError> {
        let half = |inner: &mut Inner| {
            let mut users = rows(&inner.content, "/etc/passwd");
            users.retain(|row| !is_row(row, name));
            set_rows(&mut inner.content, "/etc/passwd", &users);
        };
        self.call_in_two(format!("remove the user {name}"), half, |inner| {
            let content = &mut inner.content;
            if content.services.get(name).is_some_and(|it| it.is_active) {
                return Err("a process of the user runs".to_owned());
            }
            let mut users = rows(content, "/etc/passwd");
            let user = users.iter().position(|row| is_row(row, name));
            let user = users.remove(user.ok_or("there is no such user")?);
            let own = user.split(':').nth(3);
            // The group of its name goes with it, whoever made it, if it is the
            // user's own, nobody is in it and it is no other user's own.
            let is_others = users.iter().any(|row| row.split(':').nth(3) == own);
            let mut groups = rows(content, "/etc/group");
            groups.retain(|row| {
                let is_own = is_row(row, name) && row.split(':').nth(2) == own;
                !is_own || !row.ends_with(':') || is_others
            });
            set_rows(content, "/etc/passwd", &users);
            set_rows(content, "/etc/group", &groups);
            Ok(())
        })
    }

    fn remove_group(&self, name: &str) -> Result<(), HostError> {
        self.call(format!("remove the group {name}"), |inner| {
            let content = &mut inner.content;
            let mut groups = rows(content, "/etc/group");
            groups.retain(|row| !is_row(row, name));
            set_rows(content, "/etc/group", &groups);
            Ok(())
        })
    }

    fn enable(&self, service: &str, on: bool) -> Result<(), HostError> {
        let word = if on { "enable" } else { "disable" };
        self.call(format!("{word} {service}"), |inner| {
            // Both have systemd read its files again.
            reload_systemd(&mut inner.content);
            known(inner, service)?.is_enabled = on;
            Ok(())
        })
    }

    fn run(&self, service: &str, on: bool) -> Result<(), HostError> {
        let word = if on { "start" } else { "stop" };
        self.call(format!("{word} {service}"), |inner| {
            if on {
                // One that waits for its next start gets it now.
                let is_up = known(inner, service)?.is_active && !inner.is_crashing;
                return match is_up {
                    true => Ok(()),
                    false => start_coordinator(inner),
                };
            }
            // One that runs can be stopped, also if its file is gone.
            let services = &mut inner.content.services;
            let stopped = services.get_mut(service);
            let stopped = stopped.filter(|it| it.is_known || it.is_active);
            stopped.ok_or("systemd does not know it")?.is_active = false;
            Ok(())
        })
    }

    fn reload(&self, what: Reload) -> Result<(), HostError> {
        self.call(format!("reload {what:?}"), |inner| {
            let deaf = inner.deaf_docker;
            let content = &mut inner.content;
            match what {
                Reload::Docker if !docker(content).is_active => {
                    return Err("docker does not run".to_owned());
                }
                Reload::Docker if deaf => {}
                Reload::Docker => reload_docker(content),
                Reload::Systemd => reload_systemd(content),
                Reload::Coordinator => {
                    let service = known(inner, "hostmux")?;
                    if std::mem::take(&mut service.is_active) {
                        start_coordinator(inner)?;
                    }
                }
            }
            Ok(())
        })
    }

    fn ask_coordinator(
        &self,
        _: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), Silence> {
        if method == "GET" {
            return self.read_coordinator("", path);
        }
        let At::Someone(answers) = self.inner().coordinator.clone() else {
            return Err(Silence::NotAsked("nobody is at its socket".to_owned()));
        };
        // The hold's own number is not in the name of the call.
        let what = path.rsplit('/').next().unwrap_or_default();
        let fault = {
            let mut inner = self.inner();
            if inner.has_ended {
                return Err(Silence::NotAsked("the process has ended".to_owned()));
            }
            let number = inner.calls.len();
            if let Some(change) = inner.meanwhile.remove(&number) {
                change(&mut inner.content);
            }
            inner.calls.push(format!("ask for {what}"));
            let fault = inner.fault.filter(|(at, _)| *at == number).map(|it| it.1);
            inner.has_ended = matches!(fault, Some(Fault::EndsBefore | Fault::EndsWithin));
            fault
        };
        // Whoever asks cannot tell one that did nothing from one that did.
        let failed = || Err(Silence::Unclear("it failed, as the test wants".to_owned()));
        if matches!(
            fault,
            Some(Fault::FailsBefore | Fault::EndsBefore | Fault::EndsWithin)
        ) {
            return failed();
        }
        // The coordinator keeps its holds on this machine, so nothing is locked here.
        let answer = answers(method, path, body);
        match fault {
            Some(Fault::FailsAfter) => failed(),
            Some(Fault::EndsAfter) => {
                self.inner().has_ended = true;
                failed()
            }
            _ => answer,
        }
    }

    fn run_long(&self, long: &Long<'_>) -> Result<Ended, HostError> {
        let is_apt = matches!(long.program, "apt-get" | "apt-cache");
        // The arguments of an installer have a key in them.
        let name = match is_apt {
            true => format!("{} {}", long.program, long.args.join(" ")),
            false => format!("{} (an installer)", long.program),
        };
        let half = |inner: &mut Inner| {
            if long.args.iter().any(|arg| arg == "--no-remove") {
                let half = Some(inner.apt.fails_after.unwrap_or(1));
                let _ = play_apt(
                    &mut inner.content,
                    long,
                    &Apt {
                        fails_after: half,
                        ..Apt::default()
                    },
                );
            }
        };
        let mut ended = self.call_in_two(name, half, |inner| {
            if !inner.content.items.contains_key(WORK) {
                return Err("there is no directory for it".to_owned());
            }
            if is_apt {
                // It takes no lock only to look.
                let locks = !long
                    .args
                    .iter()
                    .any(|it| it == "madison" || it == "--simulate");
                if locks && inner.apt.locked_for > 0 {
                    inner.apt.locked_for -= 1;
                    return Ok(apt_ended(
                        100,
                        "Reading package lists...",
                        "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process \
                         77 (unattended-upgr)\nN: Be aware that removing the lock file is not a \
                         solution and may break your system.\nE: Unable to acquire the dpkg \
                         frontend lock (/var/lib/dpkg/lock-frontend), is another process using it?",
                    ));
                }
                let apt = inner.apt.clone();
                return Ok(play_apt(&mut inner.content, long, &apt));
            }
            inner.ran = long.args.to_vec();
            let plays = inner.installer.clone().ok_or("nobody plays it")?;
            Ok(plays(&mut inner.content, long.args))
        })?;
        // Only who asks for them has them by themselves.
        if !long.is_apart {
            ended.output.push_str(&std::mem::take(&mut ended.errors));
        }
        if long.log.is_none() {
            ended.log.clear();
        }
        Ok(ended)
    }

    fn clear_work(&self) -> Result<(), HostError> {
        self.call("clear the work".to_owned(), |inner| {
            let is_in = |path: &str| path == WORK || path.starts_with(&format!("{WORK}/"));
            inner.content.items.retain(|path, _| !is_in(path));
            Ok(())
        })
    }

    fn lock(&self, directory: &str) -> Result<Option<Box<dyn Send>>, HostError> {
        if self.find(directory)? == Found::Nothing {
            return Err(HostError(format!("{directory} is not there")));
        }
        let mut is_locked = self
            .is_locked
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *is_locked {
            return Ok(None);
        }
        *is_locked = true;
        Ok(Some(Box::new(Lock(Arc::clone(&self.is_locked)))))
    }
}

/// Where the driver that is in use says which one it is.
const DRIVER: &str = "/proc/driver/nvidia/version";
/// Where the devices of the PCI bus are.
const PCI: &str = "/sys/bus/pci/devices";

fn docker(content: &Content) -> Service {
    content.services.get("docker").copied().unwrap_or_default()
}

fn install(content: &mut Content, name: &str, version: &str) {
    let package = Package {
        version: version.to_owned(),
        is_whole: true,
    };
    content.packages.insert(name.to_owned(), package);
}

/// How a program ended, with what it said.
#[must_use]
pub fn ended(status: i32, output: &str) -> Ended {
    Ended {
        status: Some(status),
        is_stopped: false,
        has_left: false,
        output: format!("{output}\n"),
        is_cut: false,
        errors: String::new(),
        log: String::new(),
    }
}

/// How apt ended. It says what it does on its output, and what is wrong beside it, where a
/// warning is also if nothing is wrong.
fn apt_ended(status: i32, output: &str, errors: &str) -> Ended {
    Ended {
        errors: format!(
            "W: Some index files failed to download. They have been ignored, or old ones used \
             instead.\n{errors}\n"
        ),
        ..ended(status, output)
    }
}

/// How many versions of each package a publisher's source has, and how many packages one that is
/// installed needs. Both make apt say more than a real one does.
const VERSIONS: usize = 200;
const NEEDED: usize = 200;

/// What `madison` says of a package: each version on a line, the newest first.
fn versions(name: &str, from: &str) -> String {
    let row = |version: &str| format!(" {name} | {version} | {from} jammy/stable amd64 Packages\n");
    let older = (1..VERSIONS).rev();
    let older = older.map(|n| row(&format!("5:9.0.{n}-1~ubuntu.22.04~jammy")));
    [row("9.1")].into_iter().chain(older).collect()
}

/// What apt says that it would do, with what others need of it in the middle.
fn simulation(names: &[&str], would: &str) -> String {
    let needed: Vec<String> = (0..NEEDED).map(|n| format!("libneeded{n}")).collect();
    let all: Vec<&str> = needed.iter().map(String::as_str).collect();
    let row = |what: &str, name: &str| {
        format!("{what} {name} (9.1 Publisher's own source:ubuntu22.04/stable [amd64])\n")
    };
    let mut said = format!(
        "NOTE: This is only a simulation!\nReading package lists...\nBuilding dependency \
         tree...\nReading state information...\nThe following additional packages will be \
         installed:\n  {}\n0 upgraded, {NEEDED} newly installed, 0 to remove and 7 not \
         upgraded.\n",
        all.join(" ")
    );
    said.push_str(&row("Inst", all[0]));
    if !would.is_empty() {
        said.push_str(&format!("{would}\n"));
    }
    for what in ["Inst", "Conf"] {
        said.extend(all.iter().chain(names).map(|name| row(what, name)));
    }
    said
}

/// apt, with the sources that are on the machine. It takes a publisher's packages from their own
/// source alone.
fn play_apt(content: &mut Content, long: &Long<'_>, apt: &Apt) -> Ended {
    let args: Vec<&str> = long.args.iter().map(String::as_str).collect();
    let has = |arg: &str| args.contains(&arg);
    let has_source = |content: &Content, what: What| {
        let key = |text: &str| {
            let path = text.split("signed-by=").nth(1)?.split(']').next()?;
            matches!(content.items.get(path)?, Item::File(file) if file.bytes == what.key().0)
                .then_some(())
        };
        match content.items.get(what.source_file()) {
            Some(Item::File(file)) => {
                let text = String::from_utf8_lossy(&file.bytes);
                text.contains(what.address()) && key(&text).is_some()
            }
            _ => false,
        }
    };
    if has("update") {
        let is_own = args
            .iter()
            .any(|arg| arg.starts_with("Dir::Etc::sourcelist="));
        let read =
            "Hit 1 http://archive.ubuntu.com/ubuntu jammy InRelease\nReading package lists...";
        return match (is_own, apt.bad_lists, apt.bad_ubuntu) {
            (true, true, _) => apt_ended(100, read, "E: The repository is not signed."),
            (false, _, true) => apt_ended(
                100,
                read,
                "E: Failed to fetch http://archive.ubuntu.com/ubuntu",
            ),
            _ => apt_ended(0, read, ""),
        };
    }
    let all = [What::Driver, What::Docker, What::Toolkit];
    if has("madison") {
        let rows = all
            .into_iter()
            .filter(|what| has_source(content, *what) && !apt.is_empty);
        let rows = rows.flat_map(|what| {
            let names = what.names().iter().filter(|name| has(name));
            names.map(move |name| versions(name, what.address()))
        });
        return Ended {
            is_cut: apt.is_endless,
            ..apt_ended(0, &rows.collect::<String>(), "")
        };
    }
    let named = args.iter().filter(|arg| !arg.contains("::"));
    let named: Vec<(&str, &str)> = named.filter_map(|arg| arg.split_once('=')).collect();
    if has("--simulate") {
        let names: Vec<&str> = named.iter().map(|(name, _)| *name).collect();
        return Ended {
            is_cut: apt.is_plan_endless,
            ..apt_ended(0, &simulation(&names, &apt.would), "")
        };
    }
    if apt.refuses {
        return apt_ended(
            100,
            "Reading package lists...",
            "E: You don't have enough free space in /var/cache/apt/archives/.",
        );
    }
    if apt.lies {
        return apt_ended(0, "Processing triggers", "");
    }
    let headers = args.iter().filter(|arg| arg.starts_with("linux-headers-"));
    let named = headers.map(|name| (*name, "6.8")).chain(named);
    let broken = "E: Sub-process /usr/bin/dpkg returned an error code (1)";
    for (at, (name, version)) in named.enumerate() {
        // The programs are in packages that the named one needs, which come first.
        let of = all
            .into_iter()
            .find(|what| what.names().first() == Some(&name));
        if let Some(what) = of {
            let needed = match what {
                What::Driver => "libnvidia-compute",
                What::Docker => "docker-ce-cli",
                What::Toolkit => "nvidia-container-toolkit-base",
            };
            install(content, needed, version);
            unpack(content, what);
            if apt.stops_early {
                // Docker's service is in the package that is named.
                if what == What::Docker {
                    content.services.remove("docker");
                }
                return apt_ended(100, "Unpacking", broken);
            }
        }
        install(content, name, version);
        if apt.fails_after == Some(at) {
            if let Some(package) = content.packages.get_mut(name) {
                package.is_whole = false;
            }
            return apt_ended(100, "Setting up", broken);
        }
    }
    apt_ended(0, "Processing triggers", "")
}

/// What dpkg does with packages that it unpacked and did not finish.
pub fn finish(content: &mut Content, what: What) {
    if content.packages.contains_key(what.names()[0]) {
        unpack(content, what);
    }
}

/// What the packages put on the machine.
fn unpack(content: &mut Content, what: What) {
    let command = match what {
        What::Driver => "nvidia-smi",
        What::Docker => "docker",
        What::Toolkit => "nvidia-container-runtime",
    };
    content.commands.insert(command.to_owned());
    match what {
        What::Driver => {}
        What::Toolkit => {
            let program = Item::Program {
                build: "NVIDIA's".to_owned(),
                mode: 0o755,
                uid: 0,
            };
            let path = "/usr/bin/nvidia-container-runtime";
            content.items.insert(path.to_owned(), program);
        }
        What::Docker => {
            let service = Service {
                is_known: true,
                is_enabled: true,
                is_active: true,
                is_changing: false,
            };
            content.services.insert("docker".to_owned(), service);
            let own = ["runc", "io.containerd.runc.v2"].map(str::to_owned);
            content.runtimes = own.into();
            let directory = Item::Directory(0o755, 0, 0);
            content.items.insert("/etc/docker".to_owned(), directory);
            let mut groups = rows(content, "/etc/group");
            if !groups.iter().any(|row| is_row(row, "docker")) {
                groups.push("docker:x:998:".to_owned());
            }
            set_rows(content, "/etc/group", &groups);
        }
    }
}

/// The service that a file of systemd's describes.
fn unit(path: &str) -> Option<String> {
    let name = path.strip_prefix("/etc/systemd/system/")?;
    name.strip_suffix(".service").map(str::to_owned)
}

fn known<'a>(inner: &'a mut Inner, name: &str) -> Result<&'a mut Service, String> {
    let service = inner.content.services.get_mut(name);
    let unknown = || "systemd does not know it".to_owned();
    service.filter(|it| it.is_known).ok_or_else(unknown)
}
