//! A coordinator with the adapter for Vast, before a double of Vast.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::vast::{CALLS, Key, Pace, Parts, Vast};
use hostmux::adapter::{Adapter, Block};
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::Kind;
use hostmux::coordinator::{self, Alert, Coordinator, HoldRequest, Priority, TICK};
use hostmux::names::{Class, Reference};

use crate::vastdouble::{Double, KEY, MACHINE, Server};
use crate::world::{Disk, Heard, SharedDisk, name};

/// A machine that is on Vast, with everything around it.
pub struct Host {
    pub vast: Server,
    pub clock: Arc<ManualClock>,
    pub disk: Arc<Disk>,
    pub alerts: Arc<Heard>,
    pub pace: Pace,
    pub priority: Priority,
    pub machine_id: u64,
    pub proofs: PathBuf,
    /// The other marketplaces that the coordinator watches.
    pub others: Vec<Arc<FakeAdapter>>,
}

/// Every request that a test made is one that the document lists.
impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.proofs);
        if std::thread::panicking() {
            return;
        }
        for (method, path) in self.vast.log() {
            // A test may have changed the number on the way.
            assert!(
                [self.machine_id, MACHINE]
                    .iter()
                    .any(|machine| is_listed(*machine, &method, &path)),
                "{method} {path}"
            );
        }
    }
}

/// A file of a test's own, which is not there yet.
fn proofs_file() -> PathBuf {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("hostmux-proofs-{}-{count}.json", std::process::id());
    std::env::temp_dir().join(name)
}

pub fn is_listed(machine: u64, method: &str, path: &str) -> bool {
    CALLS.iter().any(|(known, pattern, _)| {
        let pattern = pattern.replace("{machine}", &machine.to_string());
        let (pattern, path): (Vec<_>, Vec<_>) =
            (pattern.split('/').collect(), path.split('/').collect());
        let mut parts = pattern.iter().zip(&path);
        *known == method
            && pattern.len() == path.len()
            && parts.all(|(known, part)| known == part || known.starts_with('{'))
    })
}

impl Host {
    pub fn new(gpus: u32) -> Self {
        let clock = Arc::new(ManualClock::default());
        Self {
            vast: Server::start(gpus, clock.clone()),
            clock,
            disk: Arc::default(),
            alerts: Arc::default(),
            pace: Pace::default(),
            priority: Priority::NeverDisplace,
            machine_id: MACHINE,
            proofs: proofs_file(),
            others: Vec::new(),
        }
    }

    /// The adapter as a new process would have it.
    pub fn adapter_with(&self, key: &str) -> Vast {
        Vast::new(Parts {
            address: self.vast.address(),
            machine_id: self.machine_id,
            key: Key::new(key).expect("a key"),
            machine: self.vast.machine(),
            clock: self.clock.clone(),
            pace: self.pace,
            proofs: Some(self.proofs.clone()),
        })
        .expect("an adapter")
    }

    pub fn adapter(&self) -> Vast {
        self.adapter_with(KEY)
    }

    pub fn start(&self) -> Coordinator {
        let mut adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(self.adapter())];
        for other in &self.others {
            adapters.push(other.clone());
        }
        let parts = coordinator::Parts {
            machine: self.vast.machine(),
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

    /// How many of the host's rentals this machine has.
    pub fn blocks(&self) -> usize {
        self.vast.own(MACHINE).len()
    }

    pub fn creates(&self) -> usize {
        let log = self.vast.log();
        log.iter()
            .filter(|(_, path)| path.contains("/asks/"))
            .count()
    }

    /// How many requests so far have this in their path.
    pub fn count(&self, part: &str) -> usize {
        let log = self.vast.log();
        log.iter().filter(|(_, path)| path.contains(part)).count()
    }

    /// What was said of Vast's troubles.
    pub fn trouble(&self) -> String {
        let alerts = self.alerts.take();
        let said = alerts.iter().filter_map(|alert| match alert {
            Alert::Unhealthy { error, .. } => Some(error.to_string()),
            _ => None,
        });
        said.collect::<Vec<_>>().join("\n")
    }

    /// Everything the host was told.
    pub fn told(&self) -> String {
        let alerts = self.alerts.take();
        let said: Vec<String> = alerts.iter().map(ToString::to_string).collect();
        said.join("\n")
    }

    /// Takes every block away, as someone else would who has the account.
    pub fn take_blocks_away(&self) {
        for (id, ..) in self.vast.own(MACHINE) {
            self.vast.end(id);
        }
    }

    /// How long GPU 0 stays on offer from now on, in looks, if so many are made.
    pub fn looks_open(&self, coordinator: &Coordinator, looks: usize) -> usize {
        let is_open = |_: &usize| {
            self.tick(coordinator, 1);
            self.vast.is_open(0)
        };
        (0..looks).filter(is_open).count()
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
pub fn block(slots: &[u32], disk_gb: u64) -> Block {
    Block {
        gpus: slots.iter().map(|slot| Double::gpu(*slot)).collect(),
        disk_gb,
        ..Block::default()
    }
}

/// The same for someone who has these GPUs.
pub fn held(slots: &[u32], disk_gb: u64) -> Block {
    let block = block(slots, disk_gb);
    Block {
        held: block.gpus.clone(),
        ..block
    }
}
