//! The built binary as the system runs it: started, asked, killed and started
//! again, with an `nvidia-smi` that reads its answers from files.

#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use hostmux::coordinator::book::first;
use serde_json::{Value, json};
use temp::TempDir;

struct Host {
    directory: TempDir,
}

/// A running service, killed as by a crash when the value goes.
struct Service {
    child: Child,
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Host {
    /// A host on which this test's user is the agent of `cdaq`.
    fn new() -> Self {
        let host = Self {
            directory: TempDir::new(),
        };
        let user = nix::unistd::geteuid().as_raw();
        let settings = json!({
            "format": 1,
            "cooperating": [{ "marketplace": "cdaq", "uid": user }],
            "state_directory": host.path("state"),
            "socket": host.path("s"),
        });
        fs::write(host.path("settings"), settings.to_string()).expect("the settings");
        host.prepare("state");
        host.set_gpus("0, GPU-aaaa, Model\n");
        fs::write(host.path("busy"), "").expect("no process");
        // Another process writes the program, so that no child of this one can
        // hold it open for writing while it is run.
        let directory = host.directory.path().display();
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\n--query-gpu=*) exec cat '{directory}/gpus' ;;\n\
             *) exec cat '{directory}/busy' ;;\nesac\n"
        );
        let made = Command::new("/bin/sh")
            .args(["-c", "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh"])
            .arg(script)
            .arg(host.path("nvidia-smi"))
            .status()
            .expect("a shell");
        assert!(made.success());
        host
    }

    /// As setup does it before the first start.
    fn prepare(&self, state: &str) {
        fs::create_dir(self.path(state)).expect("a directory");
        fs::write(self.path(state).join("holds.json"), first()).expect("the first file");
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn set_gpus(&self, answer: &str) {
        fs::write(self.path("gpus"), answer).expect("the GPUs");
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hostmux"));
        let path = format!("{}:/usr/bin:/bin", self.directory.path().display());
        command
            .args(["run", "--settings"])
            .arg(self.path("settings"))
            .env("PATH", path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }

    /// Starts the service and waits until it answers.
    fn start(&self) -> Service {
        let child = self.command().spawn().expect("the service starts");
        let service = Service { child };
        let start = Instant::now();
        while self.ask("GET", "/v1/status", None).is_none() {
            assert!(start.elapsed() < Duration::from_secs(30), "no answer");
            std::thread::yield_now();
        }
        service
    }

    /// Nothing means that nobody answered.
    fn ask(&self, method: &str, path: &str, body: Option<Value>) -> Option<(u16, Value)> {
        let mut stream = UnixStream::connect(self.path("s")).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        let length = body.len();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}"
        )
        .ok()?;
        let mut text = String::new();
        stream.read_to_string(&mut text).ok()?;
        let (head, body) = text.split_once("\r\n\r\n")?;
        let status = head.split(' ').nth(1)?.parse().ok()?;
        Some((status, serde_json::from_str(body).ok()?))
    }

    fn create(&self, reference: &str) -> Option<(u16, Value)> {
        let hold = json!({
            "gpus": ["GPU-aaaa"], "disk_gb": 1, "ref": reference, "class": "on_demand",
        });
        self.ask("POST", "/v1/holds", Some(hold))
    }
}

/// Root is the host, whatever the settings say, so these tests need a user.
fn is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

#[test]
fn a_killed_coordinator_grants_nothing_and_comes_back_with_its_holds() {
    if is_root() {
        eprintln!("skipped: root cannot be a marketplace's agent");
        return;
    }
    let host = Host::new();
    let service = host.start();
    // A marketplace is not told which settings were read.
    let (_, said) = host.ask("GET", "/v1/status", None).expect("an answer");
    assert_eq!(said.get("settings_digest"), Some(&Value::Null), "{said}");
    let (status, granted) = host.create("lease").expect("an answer");
    assert_eq!(status, 201, "{granted}");

    let mut second = host.command().spawn().expect("a second coordinator");
    assert_eq!(second.wait().expect("it ends").code(), Some(1));

    drop(service);
    assert_eq!(host.create("other"), None, "nobody answers");

    let _service = host.start();
    let (status, body) = host.create("other").expect("an answer");
    assert_eq!((status, &body["error"]["code"]), (409, &json!("gpu_held")));
    assert_eq!(host.create("lease"), Some((201, granted.clone())));
    let id = granted["id"].as_str().expect("an id");
    let release = format!("/v1/holds/{id}/release");
    let (status, _) = host.ask("POST", &release, None).expect("an answer");
    assert_eq!(status, 200);
    assert_eq!(host.create("other").expect("an answer").0, 201);
}

/// The alert is written by the thread that answers the caller, while the main
/// thread is inside the command.
#[test]
fn trouble_found_while_answering_reaches_the_log_and_the_caller() {
    if is_root() {
        eprintln!("skipped: root cannot be a marketplace's agent");
        return;
    }
    let host = Host::new();
    let mut service = host.start();
    host.set_gpus("");
    let (status, body) = host.create("lease").expect("an answer");
    assert_eq!(status, 503);
    assert_eq!(body["error"]["code"], "machine_unreadable");
    let log = service.child.stderr.take().expect("the log is piped");
    let mut line = String::new();
    BufReader::new(log).read_line(&mut line).expect("a line");
    assert!(line.contains("the GPUs cannot be read"), "{line}");
}

/// The steps to look at come from the settings, and the command for alerts from a file beside
/// them. That one is this user's and not root's, so it is never run, and the log says so.
#[test]
fn a_command_that_root_did_not_put_there_is_not_run() {
    if is_root() {
        eprintln!("skipped: every file of root's is root's");
        return;
    }
    let host = Host::new();
    let settings = fs::read_to_string(host.path("settings")).expect("the settings");
    let mut settings: Value = serde_json::from_str(&settings).expect("JSON");
    settings["checks"] = json!([{ "step": "machine-user" }, { "step": "of-a-newer-build" }]);
    fs::write(host.path("settings"), settings.to_string()).expect("the settings");
    let (ran, program) = (host.path("ran"), host.path("tell"));
    let script = format!("#!/bin/sh\ntouch {}\n", ran.display());
    fs::write(&program, script).expect("a program");
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&program, mode).expect("a mode");
    let alerts = json!({ "format": 1, "command": program });
    fs::write(host.path("alerts.json"), alerts.to_string()).expect("the file");

    let mut service = host.start();
    host.set_gpus("");
    assert_eq!(host.create("lease").expect("an answer").0, 503);
    let log = service.child.stderr.take().expect("the log is piped");
    let lines = BufReader::new(log)
        .lines()
        .map(|line| line.expect("a line"));
    let mut lines = lines.filter(|line| line.contains("alert command"));
    let line = lines.next().expect("a line on it");
    assert!(line.contains("others than root can change it"), "{line}");
    assert!(!ran.exists());
}

#[test]
fn a_service_that_cannot_start_says_why_and_exits() {
    let host = Host::new();
    fs::write(host.path("state/holds.json"), "{}").expect("a damaged file");
    let run = host.command().output().expect("the service ends");
    assert_eq!(run.status.code(), Some(1));
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(
        said.contains("`state_directory` names cannot be understood"),
        "{said}"
    );
    assert!(!host.path("s").exists());

    // The file is gone, and then the whole directory. None is made up, at no start.
    fs::remove_file(host.path("state/holds.json")).expect("the file goes");
    for _ in 0..2 {
        for _ in 0..2 {
            let run = host.command().output().expect("the service ends");
            assert_eq!(run.status.code(), Some(1));
            let said = String::from_utf8_lossy(&run.stderr);
            assert!(said.contains("hostmux repair --lost-holds"), "{said}");
            assert!(!host.path("s").exists() && !host.path("state/holds.json").exists());
        }
        fs::remove_dir_all(host.path("state")).expect("the directory goes");
    }

    fs::write(
        host.path("settings"),
        r#"{"format":1,"watched":["elsewhere"]}"#,
    )
    .expect("the settings");
    let run = host.command().output().expect("the service ends");
    assert_eq!(run.status.code(), Some(3));
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(
        said.contains("no adapter for the marketplace in entry 1"),
        "{said}"
    );
}

/// What stands there may be a key in the wrong place, so only the field is named.
#[test]
fn a_directory_or_a_socket_that_cannot_be_used_is_not_repeated() {
    const SECRET: &str = "9b1deb4d3b7d4bad9bdd2b0d7b3dcb6d";
    let host = Host::new();
    fs::write(host.path("file"), "").expect("a file");
    // Below a file there can be nothing.
    let bad = host.path("file").join(SECRET);
    for (state, socket, says) in [
        (bad.clone(), host.path("s"), "`state_directory`"),
        (bad.join("state"), host.path("s"), "`state_directory`"),
        (host.path("state"), bad, "`socket`"),
    ] {
        let settings = json!({ "format": 1, "state_directory": state, "socket": socket });
        fs::write(host.path("settings"), settings.to_string()).expect("the settings");
        let run = host.command().output().expect("the service ends");
        assert_eq!(run.status.code(), Some(1));
        let said = String::from_utf8_lossy(&run.stderr);
        assert!(said.contains(says) && said.contains("os error"), "{said}");
        assert!(!said.contains(SECRET), "{said}");
    }

    let _running = {
        let settings = json!({
            "format": 1, "state_directory": host.path(SECRET), "socket": host.path("s"),
        });
        fs::write(host.path("settings"), settings.to_string()).expect("the settings");
        host.prepare(SECRET);
        host.start()
    };
    let run = host.command().output().expect("the second one ends");
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(said.contains("another coordinator"), "{said}");
    assert!(!said.contains(SECRET), "{said}");
}
