use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use super::long::{BOUNDS, Bounds, Ended, Long, OUTPUT, RUNNING, began, run_within};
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

/// Runs a script as an installer is run, in a directory of its own.
fn long(script: &str, limit: Duration) -> (TempDir, Ended) {
    long_within(script, limit, SHORT)
}

fn long_within(script: &str, limit: Duration, bounds: Bounds) -> (TempDir, Ended) {
    let temp = TempDir::new();
    let args = ["-c".to_owned(), script.to_owned(), "a-key".to_owned()];
    let long = Long {
        program: "/bin/sh",
        args: &args,
        variables: &[("ASKS", "nobody")],
        limit,
        is_apart: false,
        log: None,
    };
    let ended = run_within(&long, temp.path(), bounds);
    (temp, ended.expect("it ran"))
}

const LONG: Duration = Duration::from_secs(60);
const SHORT: Bounds = Bounds {
    grace: Duration::from_millis(200),
    written: 64 * 1024 * 1024,
    read: 16 * 1024,
};

/// For a program that is to end by itself once it is asked to. A busy computer may take long until
/// it does, and nobody waits longer than that.
const PATIENT: Bounds = Bounds {
    grace: Duration::from_secs(40),
    ..SHORT
};

#[test]
fn a_program_that_takes_long_gets_nothing_but_what_it_is_given() {
    let (temp, ended) = long("pwd; echo $0; cat; env >&2; exit 3", LONG);
    assert_eq!((ended.status, ended.is_stopped), (Some(3), false));
    assert!(!ended.has_left && !ended.is_good());
    let mut lines: Vec<&str> = ended.output.lines().collect();
    let here = lines.remove(0);
    let real = |path: &Path| std::fs::canonicalize(path).expect("a directory");
    assert_eq!(real(Path::new(here)), real(temp.path()));
    assert_eq!(lines.remove(0), "a-key");
    // What a shell sets by itself.
    lines.retain(|line| {
        !["PWD=", "SHLVL=", "_=", "OLDPWD="]
            .iter()
            .any(|it| line.starts_with(it))
    });
    lines.sort_unstable();
    let path = format!("PATH={}", super::PATH);
    assert_eq!(lines, ["ASKS=nobody", "HOME=/root", "LC_ALL=C", &path]);
    // Its output can hold a key, so nobody else reads it, and it is in no debug output.
    let mode = std::fs::metadata(temp.path().join(OUTPUT)).expect("its output");
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    assert!(!format!("{ended:?}").contains("a-key"));
    assert!(!temp.path().join(RUNNING).exists());
}

/// It is ended with what it started, also if that does not listen.
#[test]
fn a_program_that_hangs_is_stopped_with_its_children() {
    let child = "(trap '' TERM; while :; do sleep 0.01; done) & echo $!; wait; wait";
    // The second one ends at the first signal, and its child does not.
    for script in [format!("trap '' TERM; {child}"), child.to_owned()] {
        let start = Instant::now();
        // A busy computer may take longer to start the child than the first of them.
        let limits = [300, 3_000, 15_000].map(Duration::from_millis);
        let mut runs = limits.into_iter().map(|limit| long(&script, limit).1);
        let ended = runs.find(|ended| !ended.output.is_empty());
        let ended = ended.expect("a child that started");
        assert!(ended.is_stopped && !ended.is_good());
        let child = Pid::from_raw(ended.output.trim().parse().expect("its number"));
        while kill(child, None).is_ok() {
            if start.elapsed() > Duration::from_secs(60) {
                let _ = kill(child, Signal::SIGKILL);
                panic!("it still runs");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The one that leads the group can end at the first signal, while what it started still tidies
/// up. That has the same time, and nobody waits longer than it takes.
#[test]
fn what_a_program_started_has_time_to_end_too() {
    let child = "trap 'sleep 1; echo tidy; exit 1' TERM; echo ready; while :; do sleep 0.01; done";
    let bounds = Bounds {
        grace: Duration::from_secs(40),
        ..SHORT
    };
    // A busy computer may take longer to come to the trap than the first of them.
    let limits = [300, 3_000, 15_000].map(Duration::from_millis);
    let mut runs = limits.into_iter().map(|limit| {
        let script = format!("({child}) & wait");
        let start = Instant::now();
        let ended = long_within(&script, limit, bounds).1;
        (ended, start.elapsed().saturating_sub(limit))
    });
    let (ended, took) = runs
        .find(|(ended, _)| !ended.output.is_empty())
        .expect("one that came to its trap");
    assert!(ended.is_stopped && !ended.is_good());
    assert!(ended.output.contains("tidy\n"), "{}", ended.output);
    assert!(took < Duration::from_secs(30), "{took:?}");
}

/// One that was stopped has failed, whatever it says of itself.
#[test]
fn a_program_that_was_stopped_and_ends_well_has_failed() {
    let script = "trap 'exit 0' TERM; echo ready; while :; do sleep 0.01; done";
    let limits = [300, 3_000, 15_000].map(Duration::from_millis);
    let mut runs = limits
        .into_iter()
        .map(|limit| long_within(script, limit, PATIENT).1);
    let ended = runs.find(|ended| !ended.output.is_empty());
    let ended = ended.expect("one that came to its trap");
    assert_eq!((ended.status, ended.is_stopped), (Some(0), true));
    assert!(!ended.is_good());
}

/// The time to tidy up is none to fill the disk.
#[test]
fn a_program_that_writes_on_while_it_tidies_up_is_ended() {
    let writes = "while :; do echo more; sleep 0.01; done";
    let script = format!("trap '{writes}' TERM; echo ready; while :; do sleep 0.01; done");
    let bounds = Bounds {
        grace: Duration::from_secs(40),
        written: 20,
        ..SHORT
    };
    let limits = [300, 3_000, 15_000].map(Duration::from_millis);
    let mut runs = limits.into_iter().map(|limit| {
        let start = Instant::now();
        let ended = long_within(&script, limit, bounds).1;
        (ended, start.elapsed().saturating_sub(limit))
    });
    let (ended, took) = runs
        .find(|(ended, _)| ended.output.contains("more"))
        .expect("one that came to its trap");
    assert!(ended.is_stopped && ended.status.is_none(), "{ended:?}");
    assert!(took < Duration::from_secs(30), "{took:?}");
}

/// If nobody can tell how the one that leads a group ended, the others do not go on. It ends by a
/// signal here that has no name.
#[cfg(target_os = "linux")]
#[test]
fn a_group_that_cannot_be_looked_at_is_ended() {
    let child = "trap '' TERM; echo ready > child; exec sleep 60";
    let script = format!(
        "trap 'kill -34 $$' TERM; ({child}) & echo $! > number; until [ -s child ]; do sleep \
         0.01; done; echo > ready; while :; do sleep 0.01; done"
    );
    let args = ["-c".to_owned(), script];
    for limit in [300, 3_000, 15_000].map(Duration::from_millis) {
        let temp = TempDir::new();
        let long = Long {
            program: "/bin/sh",
            args: &args,
            variables: &[],
            limit,
            is_apart: false,
            log: None,
        };
        let ended = run_within(&long, temp.path(), PATIENT);
        if !temp.path().join("ready").exists() {
            continue;
        }
        assert!(ended.is_err(), "{ended:?}");
        let number = std::fs::read_to_string(temp.path().join("number")).expect("its number");
        let stat = format!("/proc/{}/stat", number.trim());
        // One that has ended is `Z`, and for a moment `X` while it is cleared away.
        let has_ended = |it: &str| it.contains(") Z ") || it.contains(") X ");
        let runs = || std::fs::read_to_string(&stat).is_ok_and(|it| !has_ended(&it));
        let until = Instant::now() + Duration::from_secs(20);
        while runs() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!runs(), "it goes on");
        return;
    }
    panic!("it never came to its trap");
}

/// Nobody waits for what an installer leaves behind, and it is said that it is there.
#[test]
fn what_a_program_leaves_behind_is_seen_and_not_waited_for() {
    let start = Instant::now();
    let (_temp, ended) = long("sleep 60 & echo $!", LONG);
    assert!(start.elapsed() < Duration::from_secs(30));
    assert!(ended.is_good() && ended.has_left);
    let left = ended.output.trim().parse().expect("its number");
    kill(Pid::from_raw(left), Signal::SIGKILL).expect("it was there");
}

/// Only the end of a long output is kept, and it is there while the program runs, who it is.
#[test]
fn the_end_of_a_long_output_is_read_and_the_process_is_noted() {
    let script = "until [ -s running ]; do sleep 0.01; done; read n at < running; \
                  [ \"$n\" = $$ ] && echo same > ok; yes | head -n 20000; echo last";
    let (temp, ended) = long(script, LONG);
    assert!(temp.path().join("ok").exists());
    assert!(ended.output.ends_with("y\nlast\n"));
    // From the beginning of a line, and it is said that there was more.
    assert!(ended.is_cut && ended.output.starts_with("y\n"));
    assert!((16 * 1024 - 2..=16 * 1024).contains(&ended.output.len()));
    let missing = Long {
        program: "/nonexistent/hostmux-test",
        args: &[],
        variables: &[],
        limit: LONG,
        is_apart: false,
        log: None,
    };
    assert!(run_within(&missing, TempDir::new().path(), SHORT).is_err());
    let stat = format!(
        "7 (a) (b) {}",
        (3..=30).map(|n| format!("{n} ")).collect::<String>()
    );
    assert_eq!(began(&stat), Some("22"));
    assert_eq!(began("7 (a"), None);
}

/// What is decided from an output is decided from all of it, and a warning is not in between.
#[test]
fn an_output_is_whole_or_says_that_it_is_not() {
    let run = |script: &str, read: u64| {
        let temp = TempDir::new();
        let args = ["-c".to_owned(), script.to_owned()];
        let long = Long {
            program: "/bin/sh",
            args: &args,
            variables: &[],
            limit: LONG,
            is_apart: true,
            log: Some("own.log"),
        };
        run_within(&long, temp.path(), Bounds { read, ..SHORT }).expect("it ran")
    };
    let script = "printf 'key=abc'; echo 'W: a warning' >&2; echo 'def'; echo 'one more'; \
                  printf 'old\\nkey=abcdef\\nthe reason\\n' > own.log";
    let whole = run(script, 1024);
    assert!(!whole.is_cut);
    assert_eq!(whole.output, "key=abcdef\none more\n");
    assert_eq!(whole.errors, "W: a warning\n");
    assert_eq!(whole.log, "old\nkey=abcdef\nthe reason\n");
    // The rest of a key would not be known as a part of one.
    let cut = run(script, 14);
    assert!(cut.is_cut);
    assert_eq!(
        (cut.output.as_str(), cut.log.as_str()),
        ("one more\n", "the reason\n")
    );
    assert_eq!(run("exit 0", 14).log, "");
    // A link leads to a file that is somebody else's to show.
    assert_eq!(
        run("echo theirs > theirs; ln -s theirs own.log", 14).log,
        ""
    );
}

/// A program that writes without an end is stopped.
#[test]
fn a_program_that_writes_without_an_end_is_stopped() {
    let temp = TempDir::new();
    let args = ["-c".to_owned(), "yes".to_owned()];
    let long = Long {
        program: "/bin/sh",
        args: &args,
        variables: &[],
        limit: LONG,
        is_apart: false,
        log: None,
    };
    let written = 64 * 1024;
    let start = Instant::now();
    let ended = run_within(&long, temp.path(), Bounds { written, ..SHORT }).expect("it ran");
    assert!(ended.is_stopped && !ended.is_good());
    assert!(start.elapsed() < LONG / 2);
}

/// Whoever asks something gets no answer, also if somebody is at the terminal. This test runs
/// itself once more, with something typed.
#[test]
fn a_program_that_asks_gets_no_answer() {
    const INSIDE: &str = "HOSTMUX_TEST_IS_INSIDE";
    if std::env::var_os(INSIDE).is_some() {
        println!("<{}>", long("cat", LONG).1.output);
        return;
    }
    let mut inside = std::process::Command::new(std::env::current_exe().expect("this test"))
        .args([
            "--exact",
            "machine::tests::a_program_that_asks_gets_no_answer",
        ])
        .arg("--nocapture")
        .env(INSIDE, "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("it runs");
    let mut typed = inside.stdin.take().expect("a way in");
    std::io::Write::write_all(&mut typed, b"typed\n").expect("it is typed");
    drop(typed);
    let said = inside.wait_with_output().expect("it ends").stdout;
    let said = String::from_utf8_lossy(&said).into_owned();
    assert!(said.contains("<>"), "{said}");
}

/// What apt lists for a few packages is longer than any end of it that would do to be shown.
#[test]
fn a_long_list_is_read_from_its_beginning() {
    let temp = TempDir::new();
    let script = "echo first; yes 'one more version' | head -n 200000; echo last";
    let args = ["-c".to_owned(), script.to_owned()];
    let list = Long {
        program: "/bin/sh",
        args: &args,
        variables: &[],
        limit: LONG,
        is_apart: true,
        log: None,
    };
    let ended = run_within(&list, temp.path(), BOUNDS).expect("it ran");
    assert!(!ended.is_cut && ended.output.starts_with("first\n"));
    assert!(ended.output.ends_with("\nlast\n"));
}
