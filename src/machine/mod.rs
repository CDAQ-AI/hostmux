//! The machine: its GPUs, what runs on them, and its containers.
//!
//! The real machine is read by running `nvidia-smi` and `docker`, as a person
//! would. Nothing here changes anything.

mod exec;
pub mod long;
pub mod simulated;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use serde::Deserialize;

pub use exec::{COMMAND_LIMIT, Exec, HOME, PATH, SystemExec};

use crate::names::GpuId;

/// One GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    /// The identifier that stays the same.
    pub id: GpuId,
    /// Its number today, for people. It can change when the machine restarts.
    pub index: u32,
    /// The model.
    pub name: String,
}

/// The GPUs at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// Every GPU, in the driver's order.
    pub gpus: Vec<Gpu>,
    /// The GPUs that a process is computing on.
    pub busy: BTreeSet<GpuId>,
}

/// A running container and the GPUs it was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    /// Docker's identifier.
    pub id: String,
    /// Its name, without Docker's leading slash.
    pub name: String,
    /// The GPUs it was given, whether or not it is using them.
    pub gpus: BTreeSet<GpuId>,
}

/// The running containers at one moment, with the GPUs they can name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    /// Every GPU, in the driver's order.
    pub gpus: Vec<Gpu>,
    /// Every running container.
    pub containers: Vec<Container>,
}

/// The machine could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineError(pub String);

impl fmt::Display for MachineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MachineError {}

/// How long [`Machine::read`] may take: two commands.
pub const READ_LIMIT: Duration = Duration::from_secs(2 * COMMAND_LIMIT.as_secs());

/// A machine with GPUs.
///
/// Everything that changes who holds a GPU waits for these calls, so each
/// returns in time or fails, whatever the machine does.
pub trait Machine: Send + Sync {
    /// Reads the GPUs and what runs on them, within [`READ_LIMIT`].
    ///
    /// # Errors
    ///
    /// Fails rather than leave out a GPU or a process it could not read.
    fn read(&self) -> Result<Reading, MachineError>;

    /// Reads the GPUs and the running containers, within three times [`COMMAND_LIMIT`].
    ///
    /// # Errors
    ///
    /// Fails rather than leave out a container it could not read.
    fn containers(&self) -> Result<Inventory, MachineError>;
}

/// The machine this process runs on.
#[derive(Debug, Default)]
pub struct RealMachine<E = SystemExec> {
    exec: E,
}

impl<E: Exec> RealMachine<E> {
    /// A machine read through `exec`.
    pub const fn new(exec: E) -> Self {
        Self { exec }
    }

    fn gpus(&self) -> Result<Vec<Gpu>, MachineError> {
        let args = ["--query-gpu=index,uuid,name", "--format=csv,noheader"];
        let gpus = parse_gpus(&self.exec.run("nvidia-smi", &args)?)?;
        if gpus.is_empty() {
            return Err(MachineError("nvidia-smi lists no GPU".to_owned()));
        }
        Ok(gpus)
    }
}

impl<E: Exec> Machine for RealMachine<E> {
    fn read(&self) -> Result<Reading, MachineError> {
        let gpus = self.gpus()?;
        let args = ["--query-compute-apps=gpu_uuid", "--format=csv,noheader"];
        let busy = parse_busy(&self.exec.run("nvidia-smi", &args)?, &gpus)?;
        Ok(Reading { gpus, busy })
    }

    fn containers(&self) -> Result<Inventory, MachineError> {
        let gpus = self.gpus()?;
        let listed = self.exec.run("docker", &["ps", "--quiet", "--no-trunc"])?;
        let ids: Vec<&str> = listed.split_whitespace().collect();
        if ids.is_empty() {
            let containers = Vec::new();
            return Ok(Inventory { gpus, containers });
        }
        let args = [&["inspect", "--type", "container"], ids.as_slice()].concat();
        let containers = parse_containers(&self.exec.run("docker", &args)?, &gpus)?;
        Ok(Inventory { gpus, containers })
    }
}

fn parse_gpus(csv: &str) -> Result<Vec<Gpu>, MachineError> {
    csv.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut cells = line.splitn(3, ',').map(str::trim);
            let index = cells.next().and_then(|cell| cell.parse().ok());
            let id = cells.next().and_then(|cell| GpuId::try_from(cell).ok());
            match (index, id, cells.next()) {
                (Some(index), Some(id), Some(name)) => Ok(Gpu {
                    id,
                    index,
                    name: name.to_owned(),
                }),
                _ => Err(MachineError(format!(
                    "nvidia-smi described a GPU as {line:?}"
                ))),
            }
        })
        .collect()
}

fn parse_busy(csv: &str, gpus: &[Gpu]) -> Result<BTreeSet<GpuId>, MachineError> {
    csv.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            gpus.iter()
                .find(|gpu| gpu.id.as_str() == line)
                .map(|gpu| gpu.id.clone())
                .ok_or_else(|| {
                    MachineError(format!("nvidia-smi put a process on the GPU {line:?}"))
                })
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Inspected {
    id: String,
    name: String,
    host_config: HostConfig,
    config: ContainerConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostConfig {
    device_requests: Option<Vec<DeviceRequest>>,
}

#[derive(Deserialize)]
struct DeviceRequest {
    #[serde(rename = "Driver", default)]
    driver: String,
    #[serde(rename = "Count", default)]
    count: i64,
    #[serde(rename = "DeviceIDs", default)]
    ids: Option<Vec<String>>,
    #[serde(rename = "Capabilities", default)]
    capabilities: Option<Vec<Vec<String>>>,
}

impl DeviceRequest {
    fn is_for_gpus(&self) -> bool {
        self.driver == "nvidia"
            || self
                .capabilities
                .iter()
                .flatten()
                .flatten()
                .any(|capability| capability == "gpu")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerConfig {
    env: Option<Vec<String>>,
}

fn parse_containers(json: &str, gpus: &[Gpu]) -> Result<Vec<Container>, MachineError> {
    let inspected: Vec<Inspected> = serde_json::from_str(json)
        .map_err(|error| MachineError(format!("docker inspect answered: {error}")))?;
    inspected
        .into_iter()
        .map(|container| {
            let mut given = BTreeSet::new();
            for request in container.host_config.device_requests.iter().flatten() {
                if !request.is_for_gpus() {
                    continue;
                }
                match request.ids.as_deref() {
                    // A count without identifiers does not say which GPUs, so
                    // the container is taken to have them all.
                    None | Some([]) if request.count != 0 => given.extend(all(gpus)),
                    None => {}
                    Some(ids) => given.extend(named(ids.iter().map(String::as_str), gpus)),
                }
            }
            for variable in container.config.env.iter().flatten() {
                if let Some(value) = variable.strip_prefix("NVIDIA_VISIBLE_DEVICES=") {
                    match value {
                        "" | "void" | "none" => {}
                        "all" => given.extend(all(gpus)),
                        ids => given.extend(named(ids.split(','), gpus)),
                    }
                }
            }
            Ok(Container {
                id: container.id,
                name: container.name.trim_start_matches('/').to_owned(),
                gpus: given,
            })
        })
        .collect()
}

fn all(gpus: &[Gpu]) -> impl Iterator<Item = GpuId> {
    gpus.iter().map(|gpu| gpu.id.clone())
}

/// The GPUs that a container names by index or by identifier. Whoever starts a
/// container chooses the names, so one that nobody knows is no reason to fail:
/// the container is taken to have every GPU.
fn named<'a>(names: impl Iterator<Item = &'a str>, gpus: &[Gpu]) -> Vec<GpuId> {
    let find = |name: &str| {
        let name = name.trim();
        let mut known = gpus.iter();
        known.find(|gpu| gpu.id.as_str() == name || gpu.index.to_string() == name)
    };
    let found: Option<Vec<GpuId>> = names.map(|name| Some(find(name)?.id.clone())).collect();
    found.unwrap_or_else(|| all(gpus).collect())
}
