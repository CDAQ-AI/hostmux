use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::{Exec, Machine, MachineError, RealMachine, SystemExec};
use crate::names::GpuId;
use crate::temp::TempDir;

const GPUS: &str = "0, GPU-aaaa, NVIDIA GeForce RTX 4090\n1, GPU-bbbb, NVIDIA H100, 80GB\n";

/// Plays the two commands from what they would have written.
struct Script {
    gpus: &'static str,
    processes: &'static str,
    containers: &'static str,
    inspected: String,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            gpus: GPUS,
            processes: "",
            containers: "",
            inspected: String::new(),
        }
    }
}

impl Exec for Script {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError> {
        match (program, args) {
            ("nvidia-smi", ["--query-gpu=index,uuid,name", "--format=csv,noheader"]) => {
                Ok(self.gpus.to_owned())
            }
            ("nvidia-smi", ["--query-compute-apps=gpu_uuid", "--format=csv,noheader"]) => {
                Ok(self.processes.to_owned())
            }
            ("docker", ["ps", "--quiet", "--no-trunc"]) => Ok(self.containers.to_owned()),
            ("docker", ["inspect", "--type", "container", "c1"]) => Ok(self.inspected.clone()),
            other => panic!("an unexpected command: {other:?}"),
        }
    }
}

fn ids(names: &[&str]) -> BTreeSet<GpuId> {
    names
        .iter()
        .map(|name| GpuId::try_from(*name).expect("a GPU"))
        .collect()
}

#[test]
fn gpus_and_the_processes_on_them_are_read_from_the_driver() {
    let reading = RealMachine::new(Script {
        processes: "GPU-bbbb\nGPU-bbbb\n",
        ..Script::default()
    })
    .read()
    .expect("a reading");
    assert_eq!(reading.gpus.len(), 2);
    assert_eq!(reading.gpus[1].index, 1);
    assert_eq!(reading.gpus[1].name, "NVIDIA H100, 80GB");
    assert_eq!(reading.busy, ids(&["GPU-bbbb"]));
}

#[test]
fn an_answer_that_is_not_understood_is_an_error_and_never_an_idle_gpu() {
    for gpus in ["", "\n", "0, GPU-aaaa", "x, GPU-aaaa, A", "0, [N/A], A"] {
        let machine = RealMachine::new(Script {
            gpus,
            ..Script::default()
        });
        assert!(machine.read().is_err(), "{gpus:?}");
    }
    for processes in ["GPU-cccc", "[N/A]", "No running processes found"] {
        let machine = RealMachine::new(Script {
            processes,
            ..Script::default()
        });
        assert!(machine.read().is_err(), "{processes:?}");
    }
}

fn inspected(requests: &str, env: &str) -> Result<BTreeSet<GpuId>, MachineError> {
    let machine = RealMachine::new(Script {
        containers: "c1\n",
        inspected: format!(
            r#"[{{"Id":"c1","Name":"/one","Other":1,
                "HostConfig":{{"DeviceRequests":{requests}}},"Config":{{"Env":{env}}}}}]"#
        ),
        ..Script::default()
    });
    let mut containers = machine.containers()?.containers;
    assert_eq!(containers.len(), 1);
    assert_eq!(containers[0].name, "one");
    Ok(containers.remove(0).gpus)
}

#[test]
fn a_containers_gpus_are_read_however_they_were_given() {
    let request = |inner: &str| format!(r#"[{{"Capabilities":[["gpu"]],{inner}}}]"#);
    for (requests, env, expected) in [
        ("null".to_owned(), "null", &[][..]),
        ("[]".to_owned(), r#"["PATH=/bin"]"#, &[]),
        (
            request(r#""Count":0,"DeviceIDs":["1"]"#),
            "[]",
            &["GPU-bbbb"],
        ),
        (
            request(r#""Count":0,"DeviceIDs":["GPU-aaaa"]"#),
            "[]",
            &["GPU-aaaa"],
        ),
        (
            request(r#""Count":-1,"DeviceIDs":null"#),
            "[]",
            &["GPU-aaaa", "GPU-bbbb"],
        ),
        (
            request(r#""Count":1,"DeviceIDs":[]"#),
            "[]",
            &["GPU-aaaa", "GPU-bbbb"],
        ),
        (r#"[{"Driver":"other","Count":-1}]"#.to_owned(), "[]", &[]),
        (
            "null".to_owned(),
            r#"["NVIDIA_VISIBLE_DEVICES=0,GPU-bbbb"]"#,
            &["GPU-aaaa", "GPU-bbbb"],
        ),
        (
            "null".to_owned(),
            r#"["NVIDIA_VISIBLE_DEVICES=all"]"#,
            &["GPU-aaaa", "GPU-bbbb"],
        ),
        ("null".to_owned(), r#"["NVIDIA_VISIBLE_DEVICES=void"]"#, &[]),
        // Whoever starts a container can write anything there. It may have any.
        (
            "null".to_owned(),
            r#"["NVIDIA_VISIBLE_DEVICES=7"]"#,
            &["GPU-aaaa", "GPU-bbbb"],
        ),
        (
            request(r#""Count":0,"DeviceIDs":["0","nonsense"]"#),
            "[]",
            &["GPU-aaaa", "GPU-bbbb"],
        ),
    ] {
        let gpus = inspected(&requests, env).expect("a container");
        assert_eq!(gpus, ids(expected), "{requests} {env}");
    }
    assert!(inspected("7", "[]").is_err());
}

#[test]
fn a_machine_with_no_container_is_not_inspected() {
    let machine = RealMachine::new(Script::default());
    let read = machine.containers().expect("a readable machine");
    assert_eq!(read.containers, []);
    assert_eq!(read.gpus.len(), 2);
}

#[test]
fn a_command_that_fails_is_missing_or_writes_nonsense_is_an_error() {
    let exec = SystemExec::default();
    let run = |script: &str| exec.run("/bin/sh", &["-c", script]);
    assert_eq!(run("echo one; echo two >&2"), Ok("one\n".to_owned()));
    let failed = run("echo one; exit 3").expect_err("a failure");
    assert!(failed.0.contains("exit status: 3"), "{failed}");
    assert!(run("printf '\\377'").is_err());
    let missing = exec.run("/nonexistent/hostmux-test", &[]);
    assert!(missing.expect_err("missing").0.contains("cannot be run"));
}

#[test]
fn a_command_that_hangs_is_ended_at_its_limit() {
    let exec = SystemExec::new(Duration::from_millis(50));
    let start = Instant::now();
    let hung = exec.run("/bin/sh", &["-c", "exec sleep 60"]);
    assert!(hung.expect_err("a limit").0.contains("did not finish"));
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_command_that_closes_its_output_and_stays_is_ended_at_its_limit() {
    let exec = SystemExec::new(Duration::from_millis(50));
    let start = Instant::now();
    let hung = exec.run("/bin/sh", &["-c", "exec >&-; exec sleep 60"]);
    assert!(hung.expect_err("a limit").0.contains("did not finish"));
    // It was ended: had it been left to sleep, this would wait for a minute.
    while exec.run("/bin/sh", &["-c", "echo"]).is_err() {
        assert!(start.elapsed() < Duration::from_secs(30), "it still runs");
        std::thread::yield_now();
    }
}

/// A process that keeps the output open and that no kill reaches stands for one
/// that the system cannot end.
#[test]
fn a_command_that_cannot_be_ended_is_not_started_again() {
    let temp = TempDir::new();
    let (started, over) = (temp.path().join("started"), temp.path().join("over"));
    let script = format!(
        "echo >> '{}'; (until [ -e '{}' ] || [ ! -e '{}' ]; do sleep 0.01; done) & wait",
        started.display(),
        over.display(),
        // A test that fails removes its directory, and that ends this too.
        started.display()
    );
    let count = || std::fs::read_to_string(&started).map_or(0, |text| text.lines().count());
    let exec = SystemExec::new(Duration::from_millis(500));
    let first = exec.run("/bin/sh", &["-c", &script]);
    assert!(first.expect_err("a limit").0.contains("did not finish"));
    assert_eq!(count(), 1);
    for _ in 0..5 {
        let start = Instant::now();
        let again = exec.run("/bin/sh", &["-c", &script]);
        let error = again.expect_err("the first is still there");
        assert!(error.0.contains("has not ended"), "{error}");
        assert!(start.elapsed() < Duration::from_millis(500), "at once");
    }
    assert_eq!(count(), 1, "nothing piled up");

    std::fs::write(&over, "").expect("a file");
    let start = Instant::now();
    while exec.run("/bin/sh", &["-c", "echo"]).is_err() {
        assert!(start.elapsed() < Duration::from_secs(30), "it never ended");
        std::thread::yield_now();
    }
}

/// Root would run what the caller's list of directories has, and `docker` what it
/// finds in the caller's home.
#[test]
fn a_bare_command_gets_nothing_of_the_callers_environment() {
    let exec = SystemExec::default().with_bare_environment();
    assert!(std::env::vars_os().any(|(name, _)| name == "CARGO_MANIFEST_DIR"));
    let mut found: Vec<String> = exec
        .run("env", &[])
        .expect("its environment")
        .lines()
        .map(str::to_owned)
        .collect();
    found.sort_unstable();
    let path = format!("PATH={}", super::PATH);
    assert_eq!(found, ["HOME=/nonexistent", "LC_ALL=C", &path]);
}
