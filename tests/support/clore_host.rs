//! A coordinator with the adapter for Clore.ai, before a double of Clore.ai.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hostmux::adapter::clore::{CALLS, Clore, Key, Pace, Parts};
use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::{Adapter, Block};
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::Kind;
use hostmux::coordinator::{self, Coordinator, HoldRequest, Priority, TICK};
use hostmux::names::{Class, Reference};

use crate::cloredouble::{Double, KEY, SERVER, Server};
use crate::temp::TempDir;
use crate::world::{Disk, Heard, SharedDisk, name};

/// A machine that is on Clore.ai, with everything around it.
pub struct Host {
    pub clore: Server,
    pub clock: Arc<ManualClock>,
    pub disk: Arc<Disk>,
    pub alerts: Arc<Heard>,
    pub pace: Pace,
    pub server: u64,
    /// It is not there yet.
    pub note: PathBuf,
    _directory: TempDir,
    pub priority: Priority,
    /// The other marketplaces that the coordinator watches.
    pub others: Vec<Arc<FakeAdapter>>,
}

/// Every request that a test made is one that the document lists, and none came too soon.
impl Drop for Host {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for (method, path) in self.clore.log() {
            let mut calls = CALLS.iter();
            let is_listed = calls.any(|(known, pattern, _)| *known == method && *pattern == path);
            assert!(is_listed, "{method} {path}");
        }
        assert_eq!(self.clore.too_soon(), 0, "one request a second");
    }
}

impl Host {
    pub fn new(gpus: u32) -> Self {
        let clock = Arc::new(ManualClock::default());
        let directory = TempDir::new();
        Self {
            clore: Server::start(gpus, clock.clone()),
            clock,
            disk: Arc::default(),
            alerts: Arc::default(),
            pace: Pace::default(),
            server: SERVER,
            note: directory.path().join("note.json"),
            _directory: directory,
            priority: Priority::NeverDisplace,
            others: Vec::new(),
        }
    }

    /// The adapter as a new process would have it.
    pub fn adapter_with(&self, key: &str) -> Clore {
        // It does not know when the last one asked, and a process takes a while to start.
        self.clock.advance(Duration::from_secs(2));
        Clore::new(Parts {
            address: self.clore.address(),
            server: self.server,
            key: Key::new(key).expect("a key"),
            machine: self.clore.machine(),
            clock: self.clock.clone(),
            pace: self.pace,
            note: Some(self.note.clone()),
        })
        .expect("an adapter")
    }

    pub fn adapter(&self) -> Clore {
        self.adapter_with(KEY)
    }

    pub fn start(&self) -> Coordinator {
        let mut adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(self.adapter())];
        for other in &self.others {
            adapters.push(other.clone());
        }
        let parts = coordinator::Parts {
            machine: self.clore.machine(),
            adapters,
            cooperating: vec![name("cdaq")],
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

    /// Whether the last settings that were sent hide the server.
    pub fn sent(&self) -> Vec<bool> {
        let sent = self.clore.sent();
        sent.iter().map(|it| it["availability"] == true).collect()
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
