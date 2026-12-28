//! A machine for setup that exists only in memory, for tests.
//!
//! It plays the files, the users, Docker and systemd. Any call that changes it
//! can be made to fail, before or after it took effect, or to be the last one of
//! the process.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::host::{Act, FileAt, Found, HostError, Look, Reload, Service};
use crate::machine::Gpu;
use crate::names::GpuId;

/// What goes wrong with a call that changes something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It fails and does nothing.
    FailsBefore,
    /// It does what was asked and fails.
    FailsAfter,
    /// The process ends before it.
    EndsBefore,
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
    /// A link.
    Link,
}

/// Everything about the machine that a change can reach. Two machines are the
/// same if theirs are equal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content {
    /// The files and directories.
    pub items: BTreeMap<String, Item>,
    /// The runtimes that Docker has now.
    pub runtimes: BTreeSet<String>,
    /// The services.
    pub services: BTreeMap<String, Service>,
}

type Meanwhile = Box<dyn FnOnce(&mut Content) + Send>;

#[derive(Default)]
struct Inner {
    content: Content,
    variables: BTreeMap<String, String>,
    commands: BTreeSet<String>,
    broken: BTreeSet<&'static str>,
    program: Vec<u8>,
    gpus: Vec<Gpu>,
    free: u64,
    is_user: bool,
    crashes: bool,
    deaf_docker: bool,
    fault: Option<(usize, Fault)>,
    has_ended: bool,
    calls: Vec<String>,
    reads: usize,
    meanwhile: BTreeMap<usize, Meanwhile>,
}

/// The machine.
#[derive(Clone, Default)]
pub struct SimulatedHost {
    inner: Arc<Mutex<Inner>>,
    is_locked: Arc<Mutex<bool>>,
}

struct Lock(Arc<Mutex<bool>>);

impl Drop for Lock {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }
}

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
            inner.program = b"hostmux".to_vec();
            inner.free = 1 << 40;
            inner.commands = ["docker", "nvidia-smi", "systemctl"]
                .map(str::to_owned)
                .into();
            inner.gpus = (0..2)
                .map(|index| Gpu {
                    id: GpuId::try_from(format!("GPU-{index:08}")).expect("a valid identifier"),
                    index,
                    name: "Simulated GPU".to_owned(),
                })
                .collect();
            for path in [
                "/etc",
                "/etc/docker",
                "/etc/systemd/system",
                "/usr/local/bin",
                "/var/lib",
            ] {
                let directory = Item::Directory(0o755, 0, 0);
                inner.content.items.insert(path.to_owned(), directory);
            }
            inner.content.services.insert(
                "docker".to_owned(),
                Service {
                    is_known: true,
                    is_enabled: true,
                    is_active: true,
                },
            );
        }
        host.put("/etc/os-release", "ID=ubuntu\nVERSION_ID=\"22.04\"\n");
        host.put(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\nowner:x:1000:1000::/home/owner:/bin/bash\n",
        );
        host.put(
            "/etc/group",
            "root:x:0:\ndocker:x:998:owner\nowner:x:1000:\n",
        );
        host.put("/etc/docker/daemon.json", DOCKER);
        host.put("/usr/bin/nvidia-container-runtime", "NVIDIA's");
        host.put("/usr/local/bin/hostmux", "hostmux");
        host.change(|content| {
            for path in [
                "/usr/bin/nvidia-container-runtime",
                "/usr/local/bin/hostmux",
            ] {
                if let Some(Item::File(file)) = content.items.get_mut(path) {
                    file.mode = 0o755;
                }
            }
            read_runtimes(content);
        });
        host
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
        self.inner().commands.remove(name);
    }

    /// Leaves this much free space, in bytes.
    pub fn set_free_space(&self, free: u64) {
        self.inner().free = free;
    }

    /// The process that looks is not root's.
    pub fn become_user(&self) {
        self.inner().is_user = true;
    }

    /// Has every service that is started end again soon.
    pub fn set_crashes(&self, crashes: bool) {
        self.inner().crashes = crashes;
    }

    /// Has Docker keep its old configuration when it is to read it again.
    pub fn set_deaf_docker(&self, deaf: bool) {
        self.inner().deaf_docker = deaf;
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
        inner.meanwhile.clear();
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

    /// Every call that changed something, or was to.
    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        self.inner().calls.clone()
    }

    /// How often the machine was read.
    #[must_use]
    pub fn reads(&self) -> usize {
        self.inner().reads
    }

    /// Another setup is running, or not any more.
    pub fn set_locked(&self, locked: bool) {
        *self
            .is_locked
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = locked;
    }

    fn call<T>(
        &self,
        name: String,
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
        inner.reads += 1;
        if inner.has_ended {
            return Err(HostError("the process has ended".to_owned()));
        }
        if inner.broken.contains(part) {
            return Err(HostError(format!("{part} does not answer")));
        }
        read(&inner).map_err(HostError)
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Docker's own runtimes and those of its configuration.
fn read_runtimes(content: &mut Content) {
    let text = match content.items.get("/etc/docker/daemon.json") {
        Some(Item::File(file)) => String::from_utf8_lossy(&file.bytes).into_owned(),
        _ => "{}".to_owned(),
    };
    // As Docker does, one it cannot read changes nothing.
    if let Ok(data) = serde_json::from_str::<serde_json::Value>(&text) {
        let named = data["runtimes"].as_object();
        let named = named.into_iter().flatten().map(|it| it.0.clone());
        let own = ["runc", "io.containerd.runc.v2"].map(str::to_owned);
        content.runtimes = named.chain(own).collect();
    }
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
            let items = &inner.content.items;
            if inner.is_user {
                if let Some(Item::Directory(mode, ..)) = items.get(parent(path)) {
                    if mode & 0o005 == 0 {
                        return Err("it cannot be read: permission denied".to_owned());
                    }
                }
            }
            Ok(match items.get(path) {
                None => Found::Nothing,
                Some(Item::Link) => Found::Other,
                Some(Item::File(file)) => Found::File(file.clone()),
                Some(&Item::Directory(mode, uid, gid)) => Found::Directory { mode, uid, gid },
            })
        })
    }

    fn free_space(&self, _: &str) -> Result<u64, HostError> {
        self.look("free space", |inner| Ok(inner.free))
    }

    fn is_this_program(&self, path: &str) -> Result<bool, HostError> {
        self.look(path, |inner| match inner.content.items.get(path) {
            Some(Item::File(file)) => Ok(file.bytes == inner.program),
            _ => Err(format!("{path} cannot be compared")),
        })
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.inner().variables.get(name).cloned()
    }

    fn has_command(&self, name: &str) -> bool {
        self.inner().commands.contains(name)
    }

    fn gpus(&self) -> Result<Vec<Gpu>, HostError> {
        self.look("nvidia-smi", |inner| Ok(inner.gpus.clone()))
    }

    fn docker_runtimes(&self) -> Result<BTreeSet<String>, HostError> {
        self.look("docker", |inner| match inner.content.services["docker"] {
            Service {
                is_active: true, ..
            } => Ok(inner.content.runtimes.clone()),
            _ => Err("docker does not run".to_owned()),
        })
    }

    fn service(&self, name: &str) -> Result<Service, HostError> {
        self.look("systemctl", |inner| {
            let service = inner.content.services.get(name);
            Ok(service.copied().unwrap_or_default())
        })
    }
}

impl Act for SimulatedHost {
    fn as_look(&self) -> &dyn Look {
        self
    }

    fn write(&self, path: &str, file: &FileAt) -> Result<(), HostError> {
        self.call(format!("write {path}"), |inner| {
            let items = &mut inner.content.items;
            if !matches!(items.get(parent(path)), Some(Item::Directory(..))) {
                return Err("there is no such directory".to_owned());
            }
            items.insert(path.to_owned(), Item::File(file.clone()));
            Ok(())
        })
    }

    fn remove_file(&self, path: &str) -> Result<(), HostError> {
        self.call(format!("remove {path}"), |inner| {
            if let Some(Item::Directory(..)) = inner.content.items.get(path) {
                return Err("it is a directory".to_owned());
            }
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
        self.call(format!("add the user {name}"), |inner| {
            let content = &mut inner.content;
            let mut users = rows(content, "/etc/passwd");
            let mut groups = rows(content, "/etc/group");
            if users.iter().any(|row| is_row(row, name)) {
                return Err("it is there already".to_owned());
            }
            let group = groups.iter().find(|row| is_row(row, name));
            let gid = match (group, joins_group) {
                (Some(row), true) => row.split(':').nth(2).unwrap_or_default().to_owned(),
                (None, false) => "997".to_owned(),
                _ => return Err("the group is not as it was said to be".to_owned()),
            };
            if !joins_group {
                groups.push(format!("{name}:x:{gid}:"));
            }
            users.push(format!("{name}:x:997:{gid}::{home}:/usr/sbin/nologin"));
            set_rows(content, "/etc/passwd", &users);
            set_rows(content, "/etc/group", &groups);
            Ok(())
        })
    }

    fn remove_user(&self, name: &str) -> Result<(), HostError> {
        self.call(format!("remove the user {name}"), |inner| {
            let content = &mut inner.content;
            if content.services.get(name).is_some_and(|it| it.is_active) {
                return Err("a process of the user runs".to_owned());
            }
            let mut users = rows(content, "/etc/passwd");
            let count = users.len();
            users.retain(|row| !is_row(row, name));
            if users.len() == count {
                return Err("there is no such user".to_owned());
            }
            // Its own group goes with it, unless someone else is in it.
            let mut groups = rows(content, "/etc/group");
            groups.retain(|row| !is_row(row, name) || !row.ends_with(':'));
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
            let service = known(inner, service)?;
            service.is_enabled = on;
            Ok(())
        })
    }

    fn run(&self, service: &str, on: bool) -> Result<(), HostError> {
        let word = if on { "start" } else { "stop" };
        self.call(format!("{word} {service}"), |inner| {
            let crashes = inner.crashes;
            known(inner, service)?.is_active = on && !crashes;
            Ok(())
        })
    }

    fn reload(&self, what: Reload) -> Result<(), HostError> {
        self.call(format!("reload {what:?}"), |inner| {
            let deaf = inner.deaf_docker;
            let content = &mut inner.content;
            match what {
                Reload::Docker if !content.services["docker"].is_active => {
                    return Err("docker does not run".to_owned());
                }
                Reload::Docker if deaf => {}
                Reload::Docker => read_runtimes(content),
                Reload::Systemd => {
                    let names = content.items.keys().filter_map(|path| unit(path));
                    let names: Vec<String> = names.chain(["docker".to_owned()]).collect();
                    content.services.retain(|name, _| names.contains(name));
                    for name in names {
                        let service = content.services.entry(name).or_default();
                        service.is_known = true;
                    }
                }
                Reload::Coordinator => {
                    known(inner, "hostmux")?;
                }
            }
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
