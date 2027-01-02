//! A coordinator with the adapter for Lium, before a double of Lium.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::lium::{CALLS, Lium, Pace, Parts, Pass};
use hostmux::adapter::{Adapter, Block};
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::Kind;
use hostmux::coordinator::{self, Coordinator, HoldRequest, Priority, TICK};
use hostmux::names::{Class, NodeId, Reference};

use crate::liumdouble::{Double, KEY, LAST_DAY, NODE, Server};
use crate::temp::TempDir;
use crate::world::{Disk, Heard, SharedDisk, name};

/// A machine that is on Lium, with everything around it.
pub struct Host {
    pub lium: Server,
    pub clock: Arc<ManualClock>,
    pub disk: Arc<Disk>,
    pub alerts: Arc<Heard>,
    pub pace: Pace,
    pub node: &'static str,
    /// It is not there yet.
    pub note: PathBuf,
    _directory: TempDir,
    pub priority: Priority,
    /// The adapter is told that no other marketplace is watched.
    pub is_alone: bool,
    /// The other marketplaces that the coordinator watches.
    pub others: Vec<Arc<FakeAdapter>>,
}

/// Every request that a test made is one that the document lists.
impl Drop for Host {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for (method, target, _) in self.lium.log() {
            assert!(is_listed(&method, &target), "{method} {target}");
        }
    }
}

/// Whether the adapter's list has this request.
pub fn is_listed(method: &str, target: &str) -> bool {
    CALLS.iter().any(|(known, pattern, _)| {
        let pattern = pattern.strip_prefix("https://lium.io").unwrap_or(pattern);
        let mut rest = target;
        let parts: Vec<&str> = pattern.split(['{', '}']).collect();
        // What is in braces is a name or a day, and every other part is there as it is.
        let fits = parts.chunks(2).all(|part| {
            let Some(after) = rest.strip_prefix(part[0]) else {
                return false;
            };
            let is_name = |c: char| c.is_ascii_alphanumeric() || c == '-';
            rest = if part.len() > 1 {
                after.trim_start_matches(is_name)
            } else {
                after
            };
            true
        });
        *known == method && fits && rest.is_empty()
    })
}

impl Host {
    pub fn new(gpus: u32) -> Self {
        let clock = Arc::new(ManualClock::default());
        let directory = TempDir::new();
        Self {
            lium: Server::start(gpus, clock.clone()),
            clock,
            disk: Arc::default(),
            alerts: Arc::default(),
            pace: Pace::default(),
            node: NODE,
            note: directory.path().join("note.json"),
            _directory: directory,
            priority: Priority::NeverDisplace,
            is_alone: false,
            others: Vec::new(),
        }
    }

    /// Whether hostmux has written down a pause of its own that is not over.
    pub fn has_pause(&self) -> bool {
        match std::fs::read_to_string(&self.note) {
            Ok(text) => !text.contains("\"state\":\"lifted\""),
            Err(_) => false,
        }
    }

    /// The adapter as a new process would have it.
    pub fn adapter_with(&self, key: &str) -> Lium {
        Lium::new(Parts {
            address: self.lium.address(),
            limits: Some(self.lium.address()),
            node: NodeId::try_from(self.node).expect("a node's ID"),
            pass: Pass::new(key).expect("a key and its last day"),
            machine: self.lium.machine(),
            clock: self.clock.clone(),
            pace: self.pace,
            note: Some(self.note.clone()),
            is_alone: self.is_alone,
        })
        .expect("an adapter")
    }

    pub fn adapter(&self) -> Lium {
        self.adapter_with(&format!("{KEY}@{LAST_DAY}"))
    }

    pub fn start(&self) -> Coordinator {
        let mut adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(self.adapter())];
        for other in &self.others {
            adapters.push(other.clone());
        }
        let parts = coordinator::Parts {
            machine: self.lium.machine(),
            adapters,
            cooperating: vec![name("cdaq"), name("second")],
            clock: self.clock.clone(),
            storage: Box::new(SharedDisk(self.disk.clone())),
            alerts: self.alerts.clone(),
            priority: self.priority,
            checks: Vec::new(),
            settings_digest: None,
        };
        Coordinator::start(parts, self.disk.book())
    }

    pub fn tick(&self, coordinator: &Coordinator, times: usize) {
        for _ in 0..times {
            self.clock.advance(TICK);
            coordinator.tick();
        }
    }

    /// Everything the host was told.
    pub fn told(&self) -> String {
        let alerts = self.alerts.take();
        let said: Vec<String> = alerts.iter().map(ToString::to_string).collect();
        said.join("\n")
    }

    /// What was asked of Lium beside reading: whether it was to pause the node.
    pub fn sent(&self) -> Vec<bool> {
        let log = self.lium.log().into_iter();
        let changes = log
            .filter(|(method, target, _)| method != "GET" && target.contains("/new-rentals/pause"));
        changes.map(|(method, ..)| method == "POST").collect()
    }
}

pub fn request(reference: &str, slots: &[u32]) -> HoldRequest {
    HoldRequest {
        gpus: slots.iter().map(|slot| Double::gpu(*slot)).collect(),
        disk_gb: 10,
        reference: Reference::try_from(reference).expect("a reference"),
        class: Class::OnDemand,
        kind: Kind::Renter,
        marketplace: None,
        wait: Duration::ZERO,
    }
}

/// A block for a request that is not granted yet.
pub fn block(slots: &[u32]) -> Block {
    Block {
        gpus: slots.iter().map(|slot| Double::gpu(*slot)).collect(),
        ..Block::default()
    }
}

/// The same for someone who has these GPUs.
pub fn held(slots: &[u32]) -> Block {
    let block = block(slots);
    Block {
        held: block.gpus.clone(),
        ..block
    }
}
