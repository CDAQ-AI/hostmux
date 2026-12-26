use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::{Exec, Machine, MachineError, RealMachine, SystemExec};
use crate::names::GpuId;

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
    let mut containers = machine.containers()?;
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
    ] {
        let gpus = inspected(&requests, env).expect("a container");
        assert_eq!(gpus, ids(expected), "{requests} {env}");
    }
    assert!(inspected("null", r#"["NVIDIA_VISIBLE_DEVICES=7"]"#).is_err());
    assert!(inspected("7", "[]").is_err());
}

#[test]
fn a_machine_with_no_container_is_not_inspected() {
    let machine = RealMachine::new(Script::default());
    assert_eq!(machine.containers(), Ok(Vec::new()));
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
    let exec = SystemExec {
        limit: Duration::from_millis(50),
    };
    let start = Instant::now();
    let hung = exec.run("/bin/sh", &["-c", "exec sleep 60"]);
    assert!(hung.expect_err("a limit").0.contains("did not finish"));
    assert!(start.elapsed() < Duration::from_secs(30));
}
