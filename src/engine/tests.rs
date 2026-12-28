use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Mutex;

use nix::unistd::{getegid, geteuid};
use serde_json::{Value, json};

use super::entry::{Standing, Without, put_in, runtimes, standing, take_out};
use super::host::{Act, FileAt, Found, Look, Reload};
use super::rooted::Rooted;
use super::simulated::DOCKER;
use crate::machine::{Exec, MachineError};
use crate::temp::TempDir;

const NAME: &str = "nvidia-stock";
const PROGRAM: &str = "/usr/bin/nvidia-container-runtime";

/// Configurations in every layout that Docker reads.
const LAYOUTS: &[&str] = &[
    DOCKER,
    "{}",
    "{ }\n",
    "{\n}\n",
    "\n\t{\"debug\":true}",
    "{\"runtimes\":{}}",
    "{\"runtimes\": { }, \"debug\": true}",
    "{\"debug\":true,\"runtimes\":{\"a\":{\"path\":\"/a\"}}}\n",
    "{\"a}\\\"{\": \"}\", \"b\": [1, {\"c\": \"]\\\\\"}], \"n\": -1.5e3 }",
    "{\"\\u0061\": null,\r\n \"runtimes\"  :  {\r\n \"x y\":{\"path\":\"/x\"}\r\n}\r\n}",
];

#[test]
fn an_entry_goes_in_and_comes_out_byte_for_byte() {
    for text in LAYOUTS {
        let (new, entry) = put_in(Some(text), NAME, PROGRAM).unwrap_or_else(|e| panic!("{e}"));
        let mut expected: Value = serde_json::from_str(text).expect("JSON");
        expected["runtimes"][NAME] = json!({ "path": PROGRAM });
        let data: Value = serde_json::from_str(&new).expect("JSON");
        assert_eq!(data, expected);
        assert_eq!(standing(Some(&new), NAME, PROGRAM), Ok(Standing::There));
        assert_eq!(
            take_out(&new, &entry),
            Ok(Without::Text((*text).to_owned())),
            "{text}"
        );
        assert_eq!(take_out(text, &entry), Ok(Without::Same));
    }
    let (new, entry) = put_in(None, NAME, PROGRAM).expect("a new file");
    assert!(entry.made_file && entry.made_table);
    assert_eq!(take_out(&new, &entry), Ok(Without::Nothing));
}

#[test]
fn an_entry_comes_out_of_a_file_that_was_written_anew() {
    for text in LAYOUTS {
        let (new, entry) = put_in(Some(text), NAME, PROGRAM).expect("an entry");
        let mut data: Value = serde_json::from_str(&new).expect("JSON");
        data["added"] = json!([{ "b": 2 }]);
        // As other tools write it: in one line, or with an empty list.
        data["runtimes"][NAME] = json!({ "path": PROGRAM, "runtimeArgs": [] });
        for written in [data.to_string(), format!("{data:#}")] {
            let Ok(Without::Text(left)) = take_out(&written, &entry) else {
                panic!("{written}");
            };
            let mut expected: Value = serde_json::from_str(text).expect("JSON");
            expected["added"] = json!([{ "b": 2 }]);
            let left: Value = serde_json::from_str(&left).expect("JSON");
            assert_eq!(left, expected);
        }
    }
    // The file was made for it, and someone added to it since.
    let (new, entry) = put_in(None, NAME, PROGRAM).expect("a new file");
    let more = new.replacen('{', "{\"debug\": true,", 1);
    let Ok(Without::Text(left)) = take_out(&more, &entry) else {
        panic!("{more}");
    };
    let left: Value = serde_json::from_str(&left).expect("JSON");
    assert_eq!(left, json!({ "debug": true }));
}

#[test]
fn a_configuration_that_is_not_understood_is_refused_without_its_content() {
    for text in [
        "",
        "[]",
        "null",
        "{\"proxy\": \"secret\"",
        "{\"proxy\": \"secret\",}",
        "// secret\n{}",
        "{\"runtimes\": \"secret\"}",
        "{\"runtimes\": null}",
        "{\"secret\": 1, \"secret\": 2}",
        "{\"secret\": 1, \"\\u0073ecret\": 2}",
        "{\"runtimes\": {\"secret\": {}, \"secret\": {}}}",
    ] {
        for why in [
            put_in(Some(text), NAME, PROGRAM).expect_err(text),
            runtimes(Some(text)).expect_err(text),
        ] {
            assert!(!why.contains("secret"), "{why}");
        }
    }
    let other = format!("{{\"runtimes\": {{\"{NAME}\": {{\"path\": \"/x\"}}}}}}");
    assert_eq!(
        standing(Some(&other), NAME, PROGRAM),
        Ok(Standing::Different)
    );
}

/// Notes each command and runs none.
#[derive(Default)]
struct Notes(Mutex<Vec<String>>);

impl Notes {
    fn all(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().expect("the notes"))
    }
}

impl Exec for Notes {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, MachineError> {
        let command = format!("{program} {}", args.join(" "));
        let answer = match args {
            ["show", "gone", ..] => "LoadState=not-found\nUnitFileState=\nActiveState=inactive\n",
            ["show", ..] => "LoadState=loaded\nUnitFileState=enabled\nActiveState=active\n",
            ["--context", ..] => "{\"runc\":{\"path\":\"runc\"},\"nvidia\":{\"path\":\"x\"}}\n",
            _ => "",
        };
        self.0.lock().expect("the notes").push(command);
        Ok(answer.to_owned())
    }
}

fn file(text: &str, mode: u32) -> FileAt {
    FileAt {
        bytes: text.as_bytes().to_vec(),
        mode,
        uid: geteuid().as_raw(),
        gid: getegid().as_raw(),
    }
}

#[test]
fn files_are_put_in_place_as_a_whole_and_links_are_not_followed() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let (uid, gid) = (geteuid().as_raw(), getegid().as_raw());
    assert_eq!(host.find("/etc/x"), Ok(Found::Nothing));
    host.make_directory("/etc", 0o750, uid, gid).expect("made");
    assert_eq!(
        host.find("/etc"),
        Ok(Found::Directory {
            mode: 0o750,
            uid,
            gid
        })
    );
    assert!(host.make_directory("/etc", 0o750, uid, gid).is_err());

    // What a stopped run left beside it is no obstacle, and neither is it kept.
    let beside = directory.path().join("etc/x.hostmux-new");
    fs::write(&beside, "half").expect("a file");
    for (text, mode) in [("one", 0o600), ("two", 0o640)] {
        host.write("/etc/x", &file(text, mode)).expect("written");
        assert_eq!(host.find("/etc/x"), Ok(Found::File(file(text, mode))));
        assert!(!beside.exists());
    }

    // A link is told, not read, and replaced as itself.
    let outside = directory.path().join("outside");
    fs::write(&outside, "outside").expect("a file");
    symlink(&outside, directory.path().join("etc/link")).expect("a link");
    assert_eq!(host.find("/etc/link"), Ok(Found::Other));
    host.write("/etc/link", &file("new", 0o600))
        .expect("written");
    assert_eq!(fs::read_to_string(&outside).expect("text"), "outside");
    host.remove_file("/etc/link").expect("removed");

    assert_eq!(host.remove_directory("/etc"), Ok(false));
    fs::write(&beside, "half").expect("a file");
    host.remove_file("/etc/x").expect("removed");
    host.remove_file("/etc/x").expect("no error");
    assert!(!beside.exists());
    assert_eq!(host.remove_directory("/etc"), Ok(true));
    assert_eq!(host.remove_directory("/etc"), Ok(true));
    host.remove_file("/etc/x").expect("no error");
    assert!(host.write("/etc/x", &file("", 0o600)).is_err());
    assert!(notes.all().is_empty());
}

#[test]
fn no_path_leads_out_of_the_machine_or_into_a_message() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    for path in ["", "/", "secret", "/a/../secret", "/a/./secret", "//secret"] {
        let error = host.find(path).expect_err(path);
        assert!(!error.0.contains("secret"));
        assert!(host.write(path, &file("", 0o600)).is_err(), "{path}");
        assert!(host.remove_file(path).is_err(), "{path}");
    }
    let root = std::path::Path::new("/");
    assert!(Rooted::under(root, &notes, &notes).is_err());
    let up = directory.path().join("../".repeat(30));
    assert!(Rooted::under(&up, &notes, &notes).is_err());
}

#[test]
fn only_one_run_has_the_lock() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    fs::create_dir(directory.path().join("state")).expect("a directory");
    let first = host.lock("/state").expect("no error");
    assert!(first.is_some());
    assert!(host.lock("/state").expect("no error").is_none());
    drop(first);
    assert!(host.lock("/state").expect("no error").is_some());
    assert!(host.lock("/gone").is_err());
}

#[test]
fn the_commands_are_these_and_no_shell() {
    let directory = TempDir::new();
    let (look, act) = (Notes::default(), Notes::default());
    let host = Rooted::under(directory.path(), &look, &act).expect("a machine");
    let service = host.service("hostmux").expect("a service");
    assert!(service.is_known && service.is_enabled && service.is_active);
    let gone = host.service("gone").expect("a service");
    assert!(!gone.is_known && !gone.is_enabled && !gone.is_active);
    let runtimes = host.docker_runtimes().expect("runtimes");
    assert_eq!(runtimes.into_iter().collect::<Vec<_>>(), ["nvidia", "runc"]);
    assert_eq!(
        look.all(),
        [
            "systemctl show hostmux --property=LoadState,UnitFileState,ActiveState",
            "systemctl show gone --property=LoadState,UnitFileState,ActiveState",
            "docker --context default info --format {{json .Runtimes}}",
        ]
    );
    // Reading never uses the commands that change something.
    assert!(act.all().is_empty());

    host.add_user("u", "/home/u", false).expect("done");
    host.add_user("u", "/home/u", true).expect("done");
    host.remove_user("u").expect("done");
    host.remove_group("u").expect("done");
    host.enable("s", true).expect("done");
    host.enable("s", false).expect("done");
    host.run("s", true).expect("done");
    host.run("s", false).expect("done");
    for what in [Reload::Docker, Reload::Systemd, Reload::Coordinator] {
        host.reload(what).expect("done");
    }
    let user = "useradd --system --no-create-home --home-dir /home/u --shell /usr/sbin/nologin";
    assert_eq!(
        act.all(),
        [
            &format!("{user} --user-group u"),
            &format!("{user} --gid u u"),
            "userdel u",
            "groupdel u",
            "systemctl enable s",
            "systemctl disable s",
            "systemctl start s",
            "systemctl stop s",
            "systemctl reload docker",
            "systemctl daemon-reload",
            "systemctl try-restart hostmux",
        ]
    );
    assert!(look.all().is_empty());
}

#[test]
fn a_program_is_compared_whole() {
    let directory = TempDir::new();
    let notes = Notes::default();
    let host = Rooted::under(directory.path(), &notes, &notes).expect("a machine");
    let this = std::env::current_exe().expect("this program");
    let there = directory.path().join("p");
    fs::copy(&this, &there).expect("a copy");
    fs::set_permissions(&there, fs::Permissions::from_mode(0o755)).expect("rights");
    assert_eq!(host.is_this_program("/p"), Ok(true));
    let mut bytes = fs::read(&there).expect("bytes");
    *bytes.last_mut().expect("a byte") ^= 1;
    fs::write(&there, bytes).expect("written");
    assert_eq!(host.is_this_program("/p"), Ok(false));
    assert!(host.is_this_program("/gone").is_err());
    assert!(host.free_space("/not/there/yet").expect("a number") > 0);
}
