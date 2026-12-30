//! A machine, its marketplaces and a coordinator, all in memory.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostmux::adapter::Scope;
use hostmux::adapter::fake::FakeAdapter;
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::{Book, Kind, Storage};
use hostmux::coordinator::drift::{Check, Finding};
use hostmux::coordinator::view::{GpuView, HoldView};
use hostmux::coordinator::{
    Alert, Alerts, Caller, Coordinator, HoldRequest, Parts, Priority, Refusal, TICK,
};
use hostmux::machine::simulated::SimulatedMachine;
use hostmux::names::{Class, GpuId, Marketplace, Reference};

type OnSave = Box<dyn FnMut(&Book) -> io::Result<()> + Send>;

/// The disk: the last book saved, and what happens at each save. It keeps the
/// text, so that a restart finds only what the file would hold.
#[derive(Default)]
pub struct Disk {
    book: Mutex<Option<String>>,
    on_save: Mutex<Option<OnSave>>,
}

impl Disk {
    pub fn book(&self) -> Book {
        let text = self.book.lock().unwrap().clone();
        text.map_or_else(Book::default, |text| {
            serde_json::from_str(&text).expect("a book")
        })
    }

    pub fn on_save(&self, hook: impl FnMut(&Book) -> io::Result<()> + Send + 'static) {
        *self.on_save.lock().unwrap() = Some(Box::new(hook));
    }

    pub fn set_full(&self, full: bool) {
        self.on_save(move |_| {
            if full {
                Err(io::Error::from(io::ErrorKind::StorageFull))
            } else {
                Ok(())
            }
        });
    }
}

pub struct SharedDisk(pub Arc<Disk>);

impl Storage for SharedDisk {
    fn save(&self, book: &Book) -> io::Result<()> {
        if let Some(hook) = self.0.on_save.lock().unwrap().as_mut() {
            hook(book)?;
        }
        *self.0.book.lock().unwrap() = Some(serde_json::to_string(book)?);
        Ok(())
    }
}

#[derive(Default)]
pub struct Heard(Mutex<Vec<Alert>>);

impl Heard {
    /// The alerts since this was last asked.
    pub fn take(&self) -> Vec<Alert> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl Alerts for Heard {
    fn raise(&self, alert: &Alert) {
        self.0.lock().unwrap().push(alert.clone());
    }
}

pub struct World {
    pub machine: Arc<SimulatedMachine>,
    pub markets: Vec<Arc<FakeAdapter>>,
    pub clock: Arc<ManualClock>,
    pub alerts: Arc<Heard>,
    pub disk: Arc<Disk>,
    pub priority: Priority,
    /// The steps of setup, each with the marketplace that needs it.
    pub steps: Vec<(&'static str, &'static str)>,
    /// What a look at a step finds, if it does not hold.
    pub findings: Arc<Mutex<BTreeMap<&'static str, Finding>>>,
    /// What the coordinator says of its settings.
    pub settings_digest: Option<String>,
}

pub fn name(text: &str) -> Marketplace {
    Marketplace::try_from(text).expect("a marketplace's name")
}

/// The agent of the cooperating marketplace `cdaq`.
pub fn cdaq() -> Caller {
    Caller::Marketplace(name("cdaq"))
}

/// The agent of a second cooperating marketplace.
pub fn second() -> Caller {
    Caller::Marketplace(name("second"))
}

impl World {
    /// Two cooperating marketplaces, and a watched one for each scope, named
    /// `watched-1`, `watched-2` and so on.
    pub fn new(gpus: u32, watched: &[Scope]) -> Self {
        let markets = (1..)
            .zip(watched)
            .map(|(number, scope)| {
                Arc::new(FakeAdapter::new(name(&format!("watched-{number}")), *scope))
            })
            .collect();
        Self {
            machine: Arc::new(SimulatedMachine::with_gpus(gpus)),
            markets,
            clock: Arc::default(),
            alerts: Arc::default(),
            disk: Arc::default(),
            priority: Priority::NeverDisplace,
            steps: Vec::new(),
            findings: Arc::default(),
            settings_digest: None,
        }
    }

    /// Starts a coordinator from what is on the disk, as after a crash.
    pub fn start(&self) -> Arc<Coordinator> {
        Arc::new(Coordinator::start(self.parts(), self.disk.book()))
    }

    /// What a coordinator here works with.
    pub fn parts(&self) -> Parts {
        Parts {
            machine: self.machine.clone(),
            adapters: self
                .markets
                .iter()
                .map(|market| Arc::clone(market) as Arc<_>)
                .collect(),
            cooperating: vec![name("cdaq"), name("second")],
            clock: self.clock.clone(),
            storage: Box::new(SharedDisk(self.disk.clone())),
            alerts: self.alerts.clone(),
            priority: self.priority,
            checks: self.steps.iter().map(|step| self.check(*step)).collect(),
            settings_digest: self.settings_digest.clone(),
        }
    }

    fn check(&self, (step, serves): (&'static str, &'static str)) -> Check {
        let findings = Arc::clone(&self.findings);
        Check {
            step: step.to_owned(),
            says: format!("Do {step}"),
            serves: [name(serves)].into(),
            fix: "hostmux repair".to_owned(),
            probe: Box::new(move || {
                let findings = findings.lock().unwrap();
                findings.get(step).cloned().unwrap_or(Finding::Holds)
            }),
        }
    }

    /// From now on a look at this step finds this.
    pub fn find(&self, step: &'static str, finding: Finding) {
        self.findings.lock().unwrap().insert(step, finding);
    }

    pub fn gpu(&self, index: usize) -> GpuId {
        self.machine.gpu(index)
    }

    pub fn gpus(&self, indexes: &[usize]) -> BTreeSet<GpuId> {
        indexes.iter().map(|index| self.gpu(*index)).collect()
    }

    /// An on-demand renter's request, to be changed where a test needs to.
    pub fn request(&self, reference: &str, indexes: &[usize]) -> HoldRequest {
        HoldRequest {
            gpus: self.gpus(indexes),
            disk_gb: 10,
            reference: Reference::try_from(reference).expect("a reference"),
            class: Class::OnDemand,
            kind: Kind::Renter,
            marketplace: None,
            wait: Duration::ZERO,
        }
    }

    pub fn rehearsal(&self, reference: &str, index: usize) -> HoldRequest {
        HoldRequest {
            kind: Kind::Rehearsal,
            ..self.request(reference, &[index])
        }
    }
}

/// The next tick, when it is due.
pub fn tick_later(world: &World, coordinator: &Coordinator) {
    world.clock.advance(TICK);
    coordinator.tick();
}

/// What a caller sees of one GPU.
pub fn see(coordinator: &Coordinator, caller: &Caller, index: usize) -> GpuView {
    let gpus = coordinator.view(caller).gpus.expect("a readable machine");
    gpus[index].clone()
}

pub fn refusal(answer: Result<HoldView, Refusal>) -> Refusal {
    answer.expect_err("a refusal")
}
