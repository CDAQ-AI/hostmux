//! A simulated machine with a real coordinator that keeps a rental record.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use hostmux::Exit;
use hostmux::adapter::Scope;
use hostmux::coordinator::{Caller, Coordinator, TICK};
use hostmux::engine::simulated::SimulatedHost;
use hostmux::local::{self, Limits, Server, client};
use hostmux::usage::Usage;
use hostmux::usage::earnings::Earnings;
use serde_json::{Value, json};

use crate::served::{self, kit, ready, serve};
use crate::support::{Run, Typist, run_at};
use crate::temp::TempDir;
use crate::world::{World, cdaq, tick_later};

/// A machine that is set up, with a coordinator that keeps a record.
pub struct Scene {
    pub host: SimulatedHost,
    pub world: World,
    pub directory: TempDir,
    pub coordinator: Arc<Coordinator>,
    pub usage: Arc<Usage>,
    pub readers: Vec<Arc<dyn Earnings>>,
}

impl Scene {
    pub fn new(gpus: u32) -> Self {
        Self::with(gpus, Vec::new())
    }

    pub fn with(gpus: u32, readers: Vec<Arc<dyn Earnings>>) -> Self {
        Self::with_markets(gpus, &[Scope::Gpu], readers)
    }

    pub fn with_markets(gpus: u32, watched: &[Scope], readers: Vec<Arc<dyn Earnings>>) -> Self {
        let world = World::new(gpus, watched);
        let directory = TempDir::new();
        let (coordinator, usage) = start(&world, &directory, &readers);
        let scene = Self {
            host: ready(),
            world,
            directory,
            coordinator,
            usage,
            readers,
        };
        scene.serve();
        scene
    }

    /// Has the simulated machine ask the coordinator at a socket of its own.
    pub fn serve(&self) {
        serve(&self.host, &self.coordinator);
        let socket = self.directory.path().join(format!("{:p}", self.usage));
        let listener = local::bind(&socket).expect("a socket");
        let me = nix::unistd::geteuid().as_raw();
        let callers = BTreeMap::from([(me, Caller::Host)]);
        let server = Server::new(self.coordinator.clone(), callers, Limits::default());
        hostmux::threads::start("test", move || server.serve(&listener)).expect("a thread");
        let text = self.host.text(served::SETTINGS).expect("the settings");
        let digest = hostmux::digest::sha256(text.as_bytes());
        self.host
            .set_coordinator(Some(Arc::new(move |method, path, body| {
                let (status, mut answer) = client::ask(&socket, method, path, body)?;
                if path == "/v1/report" {
                    answer["status"]["settings_digest"] = json!(digest);
                }
                Ok((status, answer))
            })));
    }

    /// The coordinator ends, and another one starts after this time.
    pub fn restart(&mut self, after: Duration) {
        self.world.clock.advance(after);
        (self.coordinator, self.usage) = start(&self.world, &self.directory, &self.readers);
        self.serve();
    }

    /// Goes on for so long, with a look at each tick.
    pub fn go(&self, seconds: u64) {
        for _ in 0..seconds / TICK.as_secs() {
            tick_later(&self.world, &self.coordinator);
        }
        self.world
            .clock
            .advance(Duration::from_secs(seconds % TICK.as_secs()));
    }

    pub fn take(&self, reference: &str, gpus: &[usize]) -> String {
        let request = self.world.request(reference, gpus);
        let hold = self.coordinator.create_hold(&cdaq(), &request);
        hold.expect("a hold").id
    }

    pub fn release(&self, id: &str) {
        let released = self.coordinator.release_hold(&Caller::Host, id, None);
        released.expect("released");
    }

    pub fn run(&self, args: &[&str]) -> Run {
        self.type_in(args, &[])
    }

    pub fn type_in(&self, args: &[&str], lines: &[&str]) -> Run {
        let person = Typist {
            is_there: !lines.is_empty(),
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            ..Typist::default()
        };
        run_at(&self.world.clock, &self.host, &kit(), args, person, true)
    }

    pub fn json(&self, args: &[&str]) -> Value {
        let run = self.run(&[&["usage", "--json"], args].concat());
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        serde_json::from_str(&run.out).expect("one line of JSON")
    }

    pub fn record(&self) -> String {
        let file = self.directory.path().join("usage/2026-01.jsonl");
        fs::read_to_string(file).expect("the record")
    }
}

pub fn start(
    world: &World,
    directory: &TempDir,
    readers: &[Arc<dyn Earnings>],
) -> (Arc<Coordinator>, Arc<Usage>) {
    let usage = Usage::new(directory.path(), world.clock.clone(), readers.to_vec());
    let (parts, book) = (world.parts(), world.disk.book());
    let coordinator = Coordinator::start_recording(parts, book, usage.clone());
    (Arc::new(coordinator), usage)
}
