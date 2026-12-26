//! A machine that exists only in memory, for tests.

use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Container, Gpu, Machine, MachineError, Reading};
use crate::names::GpuId;

#[derive(Default)]
struct Inner {
    reading: Reading,
    containers: Vec<Container>,
    broken: bool,
}

/// The machine.
#[derive(Default)]
pub struct SimulatedMachine {
    inner: Mutex<Inner>,
}

impl SimulatedMachine {
    /// A machine with this many idle GPUs.
    ///
    /// # Panics
    ///
    /// Never: every identifier it makes is valid.
    #[must_use]
    pub fn with_gpus(count: u32) -> Self {
        let machine = Self::default();
        machine.inner().reading.gpus = (0..count)
            .map(|index| Gpu {
                id: GpuId::try_from(format!("GPU-{index:08}")).expect("a valid identifier"),
                index,
                name: "Simulated GPU".to_owned(),
            })
            .collect();
        machine
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The identifier of the GPU with this index.
    ///
    /// # Panics
    ///
    /// Panics if the machine has no such GPU.
    #[must_use]
    pub fn gpu(&self, index: usize) -> GpuId {
        self.inner().reading.gpus[index].id.clone()
    }

    /// Starts a process on a GPU.
    pub fn start_process(&self, gpu: &GpuId) {
        self.inner().reading.busy.insert(gpu.clone());
    }

    /// Ends the processes on a GPU.
    pub fn stop_process(&self, gpu: &GpuId) {
        self.inner().reading.busy.remove(gpu);
    }

    /// Takes a GPU away, as when it fails.
    pub fn lose_gpu(&self, gpu: &GpuId) {
        self.inner().reading.gpus.retain(|known| known.id != *gpu);
    }

    /// Makes every reading fail, or succeed again.
    pub fn set_broken(&self, broken: bool) {
        self.inner().broken = broken;
    }

    /// Replaces the running containers.
    pub fn set_containers(&self, containers: Vec<Container>) {
        self.inner().containers = containers;
    }
}

impl Machine for SimulatedMachine {
    fn read(&self) -> Result<Reading, MachineError> {
        let inner = self.inner();
        if inner.broken {
            return Err(MachineError("the simulated machine is broken".to_owned()));
        }
        Ok(inner.reading.clone())
    }

    fn containers(&self) -> Result<Vec<Container>, MachineError> {
        self.read()?;
        Ok(self.inner().containers.clone())
    }
}
