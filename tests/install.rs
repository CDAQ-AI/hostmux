//! `install.sh`, with a throwaway key, a double of `curl` and a machine that is a directory.
//!
//! The script is the one of the repository but for two lines: the key, and the place that it
//! installs to. It finds only the commands that a test gives it.

#[path = "support/temp.rs"]
mod temp;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hostmux::digest::sha256;
#[cfg(feature = "upgrade")]
use hostmux::release::count_keys;
use hostmux::release::{LIST, SIGNATURE, Version, program_name, read_list};
use releasedouble::{Keys, list, release};
use temp::TempDir;

#[path = "../tools/releasedouble/mod.rs"]
#[allow(dead_code)]
mod releasedouble;

const SCRIPT: &str = include_str!("../install.sh");
const SITE: &str = "https://github.com/CDAQ-AI/hostmux/releases";

/// The commands of the system that the script may use as they are.
const TOOLS: &[&str] = &[
    "openssl", "mktemp", "rm", "sed", "grep", "mv", "chmod", "dirname", "cat", "cp", "sh", "head",
];

struct World {
    directory: TempDir,
    keys: Keys,
}

struct Ran {
    code: Option<i32>,
    text: String,
}

fn write(path: &Path, text: &[u8], mode: u32) {
    fs::write(path, text).expect("a file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("a mode");
}

fn command(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").expect("a path");
    let mut all = std::env::split_paths(&path).map(|it| it.join(name));
    all.find(|it| it.exists())
        .unwrap_or_else(|| panic!("{name} is not here"))
}

impl World {
    /// Version 1.1.0 is the newest release, and nothing is installed.
    fn new() -> Self {
        let directory = TempDir::new();
        let keys = Keys::within(directory.path());
        let world = Self { directory, keys };
        for name in ["bin", "tmp", "web", "place"] {
            fs::create_dir(world.at(name)).expect("a directory");
        }
        for tool in TOOLS {
            symlink(command(tool), world.at("bin").join(tool)).expect("a link");
        }
        // The program notes that it was run, and with what.
        world.shim(
            "uname",
            "case \"$1\" in -s) echo Linux ;; -m) echo x86_64 ;; esac",
        );
        world.shim("id", "echo 0");
        // A test is not root, and cannot give a file to it.
        world.shim(
            "install",
            "[ \"$1 $2 $3 $4 $5 $6\" = '-o root -g root -m 755' ] || exit 9\n\
             cp \"$7\" \"$8\" && chmod 755 \"$8\"",
        );
        let sums = match std::env::consts::OS {
            "macos" => format!("exec {} -a 256 \"$@\"", command("shasum").display()),
            _ => format!("exec {} \"$@\"", command("sha256sum").display()),
        };
        world.shim("sha256sum", &sums);
        world.shim("sync", "exit 0");
        world.shim(
            "curl",
            &format!(
                "echo \"curl $*\" >>{root}/log\n\
                 while [ $# -gt 1 ]; do\n\
                   case \"$1\" in --output) out=$2 ;; esac\n\
                   shift\n\
                 done\n\
                 [ -e {root}/down ] && exit 6\n\
                 file=\"{root}/web/${{1#{SITE}/}}\"\n\
                 [ -e \"$file\" ] || exit 22\n\
                 cat \"$file\" >\"$out\"\n\
                 case \"$1\" in *\"$(cat {root}/cut 2>/dev/null || echo nothing)\") exit 18 ;; esac",
                root = world.directory.path().display()
            ),
        );
        world.publish("1.1.0", &world.release("ours", "1.1.0"));
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn shim(&self, name: &str, text: &str) {
        write(
            &self.at("bin").join(name),
            format!("#!/bin/sh\n{text}\n").as_bytes(),
            0o755,
        );
    }

    fn program(&self) -> Vec<u8> {
        let log = self.at("log").display().to_string();
        let version = "[ \"$1\" = --version ] && exit 0";
        format!("#!/bin/sh\n{version}\necho \"program $*\" >>{log}\nexit 4\n").into_bytes()
    }

    fn release(&self, key: &str, version: &str) -> BTreeMap<String, Vec<u8>> {
        release(&self.keys, key, version, &self.program())
    }

    fn publish(&self, version: &str, files: &BTreeMap<String, Vec<u8>>) {
        for at in ["latest/download".to_owned(), format!("download/v{version}")] {
            let at = self.at("web").join(at);
            fs::create_dir_all(&at).expect("a directory");
            for (name, bytes) in files {
                fs::write(at.join(name), bytes).expect("a file");
            }
        }
    }

    /// Changes one file wherever it is there.
    fn replace(&self, name: &str, bytes: &[u8]) {
        for at in ["latest/download", "download/v1.1.0"] {
            fs::write(self.at("web").join(at).join(name), bytes).expect("a file");
        }
    }

    /// The script with this key in the place of its own, if it has one.
    fn script_with(&self, key: &str) -> String {
        let begin = "    keys='";
        assert_eq!(SCRIPT.matches(begin).count(), 1);
        let (before, rest) = SCRIPT.split_once(begin).expect("a key");
        let (_, after) = rest.split_once('\'').expect("its end");
        let script = format!("{before}{begin}{key}'{after}");
        let place = "    place='/usr/local/bin/hostmux'\n";
        assert_eq!(script.matches(place).count(), 1);
        script.replace(place, &format!("    place='{}'\n", self.place().display()))
    }

    fn script(&self) -> String {
        self.script_with(&self.keys.public("ours"))
    }

    fn place(&self) -> PathBuf {
        self.at("place").join("hostmux")
    }

    fn run_script(&self, script: &str, args: &[&str]) -> Ran {
        write(&self.at("install.sh"), script.as_bytes(), 0o644);
        let output = Command::new(command("sh"))
            .arg(self.at("install.sh"))
            .args(args)
            .env_clear()
            .env("PATH", self.at("bin"))
            .env("TMPDIR", self.at("tmp"))
            .stdin(Stdio::null())
            .output()
            .expect("a shell");
        let text = [output.stdout, output.stderr].concat();
        Ran {
            code: output.status.code(),
            text: String::from_utf8(text).expect("text"),
        }
    }

    fn run(&self, args: &[&str]) -> Ran {
        self.run_script(&self.script(), args)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.at("log")).unwrap_or_default()
    }

    /// Nothing was installed or run, and nothing is left.
    #[track_caller]
    fn is_untouched(&self, what: &str) {
        assert!(!self.log().contains("program"), "{what}: it was run");
        self.is_swept(what);
        let left = fs::read_dir(self.at("place")).expect("a directory").count();
        assert_eq!(left, 0, "{what}");
    }

    #[track_caller]
    fn is_swept(&self, what: &str) {
        let left = fs::read_dir(self.at("tmp")).expect("a directory").count();
        assert_eq!(left, 0, "{what}: something is left");
    }
}

#[test]
fn a_signed_release_is_installed_and_not_run() {
    for args in [&[][..], &["--version", "1.1.0"]] {
        let world = World::new();
        let ran = world.run(args);
        assert_eq!(ran.code, Some(0), "{}", ran.text);
        assert!(
            ran.text.contains("hostmux 1.1.0 is installed"),
            "{}",
            ran.text
        );
        assert_eq!(
            fs::read(world.place()).expect("it is there"),
            world.program()
        );
        let left = fs::read_dir(world.at("place"))
            .expect("a directory")
            .count();
        assert_eq!(left, 1);
        world.is_swept("installed");
        let log = world.log();
        assert!(!log.contains("program"), "{log}");
        assert_eq!(log.lines().count(), 3);
        for line in log.lines() {
            assert!(
                line.contains("--proto =https --proto-redir =https"),
                "{line}"
            );
        }
    }
}

#[test]
fn nothing_that_is_not_the_signed_release_is_installed_or_run() {
    type Change = fn(&World);
    let newest: &[&str] = &[];
    let wanted: &[&str] = &["--version", "1.1.0"];
    let cases: &[(&str, &[&str], Change, &str)] = &[
        (
            "a list that was changed after it was signed",
            newest,
            |world| world.replace(LIST, list("1.1.0", b"another").as_bytes()),
            "is not signed with a key of the project's",
        ),
        (
            "a list that somebody else signed",
            newest,
            |world| world.publish("1.1.0", &world.release("theirs", "1.1.0")),
            "is not signed with a key of the project's",
        ),
        (
            "an empty signature",
            newest,
            |world| world.replace(SIGNATURE, b""),
            "is not signed with a key of the project's",
        ),
        (
            "a login page",
            newest,
            |world| {
                world.replace(LIST, b"<html>Log in</html>");
                world.replace(SIGNATURE, b"<html>Log in</html>");
            },
            "A login page of this network or a proxy can be why",
        ),
        (
            "another program than the one that was signed",
            newest,
            |world| {
                let name = program_name(Version::read("1.1.0").expect("a version"));
                world.replace(&name, b"#!/bin/sh\nexit 0\n");
            },
            "is not the file that was signed",
        ),
        (
            "a signed file for another purpose",
            newest,
            |world| {
                let text = b"I owe you a beer.\n";
                world.replace(LIST, text);
                world.replace(SIGNATURE, &world.keys.sign("ours", text));
            },
            "is not one that this script knows",
        ),
        (
            "another signed release than the one that was asked for",
            wanted,
            |world| {
                for (name, bytes) in world.release("ours", "0.9.0") {
                    world.replace(&name, &bytes);
                }
            },
            "what was fetched as 1.1.0 is signed as 0.9.0",
        ),
        (
            "a list that names no program",
            newest,
            |world| {
                let text = list("1.1.0", b"x").replace("hostmux-1.1.0", "hostmux-1.1.1");
                world.replace(LIST, text.as_bytes());
                world.replace(SIGNATURE, &world.keys.sign("ours", text.as_bytes()));
            },
            "does not name hostmux-1.1.0-x86_64-unknown-linux-musl once",
        ),
        (
            "no network",
            newest,
            |world| fs::write(world.at("down"), "").expect("a file"),
            "SHA256SUMS could not be fetched",
        ),
        (
            "a cut list",
            newest,
            |world| fs::write(world.at("cut"), "SHA256SUMS").expect("a file"),
            "SHA256SUMS could not be fetched",
        ),
        (
            "a cut program",
            newest,
            |world| fs::write(world.at("cut"), "musl").expect("a file"),
            "-musl could not be fetched",
        ),
        (
            "a release that is not there",
            &["--version", "1.2.0"],
            |_| {},
            "SHA256SUMS could not be fetched",
        ),
        (
            "another kind of machine",
            newest,
            |world| {
                world.shim(
                    "uname",
                    "case \"$1\" in -s) echo Linux ;; *) echo aarch64 ;; esac",
                )
            },
            "and this is Linux on aarch64",
        ),
        (
            "another system",
            newest,
            |world| {
                world.shim(
                    "uname",
                    "case \"$1\" in -s) echo Darwin ;; *) echo x86_64 ;; esac",
                )
            },
            "and this is Darwin on x86_64",
        ),
        (
            "nobody is root",
            newest,
            |world| world.shim("id", "echo 1000"),
            "which needs root",
        ),
        (
            "no openssl",
            newest,
            |world| fs::remove_file(world.at("bin/openssl")).expect("it was there"),
            "it needs openssl",
        ),
        (
            "no curl",
            newest,
            |world| fs::remove_file(world.at("bin/curl")).expect("it was there"),
            "it needs curl",
        ),
        (
            "no sha256sum",
            newest,
            |world| fs::remove_file(world.at("bin/sha256sum")).expect("it was there"),
            "it needs sha256sum",
        ),
        (
            "a disk that is full",
            newest,
            |world| world.shim("install", "for it; do :; done; echo half >\"$it\"; exit 1"),
            "could not be written",
        ),
        (
            "a version with a path in it",
            &["--version", "../../other"],
            |_| {},
            "a version is written like 1.2.3",
        ),
        (
            "a version that is written in another way",
            &["--version", "01.1.0"],
            |_| {},
            "a version is written like 1.2.3",
        ),
        (
            "a program that cannot be put on the disk",
            newest,
            |world| world.shim("sync", "exit 1"),
            "could not be written to the disk. Nothing was changed",
        ),
    ];
    for (what, args, change, says) in cases {
        let world = World::new();
        change(&world);
        let ran = world.run(args);
        assert_eq!(ran.code, Some(1), "{what}: {}", ran.text);
        assert!(ran.text.contains(says), "{what}: {}", ran.text);
        world.is_untouched(what);
    }
}

#[test]
fn no_option_takes_an_unsigned_file() {
    let world = World::new();
    for args in [
        &["--unsigned"][..],
        &["--version"],
        &["--version", "1.1.0", "--force"],
        &["1.1.0"],
    ] {
        let ran = world.run(args);
        assert_eq!(ran.code, Some(2), "{}", ran.text);
        world.is_untouched("a wrong option");
    }
    assert_eq!(world.log(), "");
    // It says how it is run, and never calls it.
    let is_call = |line: &str| line.trim_start().starts_with("sudo ");
    assert!(!SCRIPT.lines().any(is_call));
}

/// The script of the repository has no key, as long as the owner has made none.
#[test]
fn without_a_key_it_refuses_and_fetches_nothing() {
    let world = World::new();
    let ran = world.run_script(&world.script_with(""), &[]);
    assert_eq!(ran.code, Some(1), "{}", ran.text);
    assert!(
        ran.text.contains("has no key to check a release with"),
        "{}",
        ran.text
    );
    assert_eq!(world.log(), "");
    world.is_untouched("no key");
}

/// Wherever its own download ends, nothing happens before the last line is whole.
#[test]
fn half_of_the_script_does_nothing() {
    let world = World::new();
    let script = world.script();
    let whole = script.trim_end().len();
    let last = script.trim_end().rfind('\n').expect("lines") + 1;
    let ends = script
        .match_indices('\n')
        .map(|(at, _)| at)
        .filter(|at| *at < last);
    for end in ends.chain(last..whole) {
        world.run_script(&script[..end], &[]);
        assert_eq!(world.log(), "", "{end}: {:?}", &script[last..end.max(last)]);
        world.is_untouched("half of it");
    }
    assert_eq!(world.run_script(&script[..whole], &[]).code, Some(0));
}

/// The checked program takes over from the one that is there, and says how it went.
#[test]
fn an_installed_hostmux_is_replaced_by_the_new_one_itself() {
    for (args, exactly) in [(&[][..], ""), (&["--version", "1.1.0"], " --exactly")] {
        let world = World::new();
        let old = b"#!/bin/sh\necho hostmux 1.0.0\n";
        write(&world.place(), old, 0o755);
        let ran = world.run(args);
        assert_eq!(ran.code, Some(4), "{}", ran.text);
        let log = world.log();
        let last = log.lines().last().expect("a line");
        let over = sha256(old);
        assert_eq!(
            last,
            format!("program upgrade --take-over 1.0.0 --over {over}{exactly}")
        );
        assert_eq!(fs::read(world.place()).expect("it is there"), old);
        world.is_swept("it took over");
    }
    let world = World::new();
    write(&world.place(), b"#!/bin/sh\necho something else\n", 0o755);
    let ran = world.run(&[]);
    assert_eq!(ran.code, Some(1), "{}", ran.text);
    assert!(
        ran.text.contains("does not say which hostmux it is"),
        "{}",
        ran.text
    );
    assert!(!world.log().contains("program"));
}

/// The installed one can be a link. The script leaves that to the checked program, and the host
/// reads its words and its exit status. `tests/upgrade.rs` has those words, for the same arguments.
#[test]
fn a_link_is_left_to_the_new_one_whose_words_the_host_reads() {
    let world = World::new();
    let old = b"#!/bin/sh\necho hostmux 1.0.0\n";
    write(&world.at("old"), old, 0o755);
    symlink(world.at("old"), world.place()).expect("a link");
    let program = String::from_utf8(world.program()).expect("text");
    let program = program.replace("exit 4\n", "echo 'it is a link' >&2\nexit 4\n");
    let files = release(&world.keys, "ours", "1.1.0", program.as_bytes());
    world.publish("1.1.0", &files);
    let ran = world.run(&[]);
    assert_eq!(ran.code, Some(4), "{}", ran.text);
    assert!(ran.text.ends_with("it is a link\n"), "{}", ran.text);
    let over = sha256(old);
    let said = format!("program upgrade --take-over 1.0.0 --over {over}\n");
    assert!(world.log().ends_with(&said), "{}", world.log());
    assert!(world.place().is_symlink());
    assert_eq!(fs::read(world.at("old")).expect("it is there"), old);
    world.is_swept("a link");
}

/// The release that brings a new key is signed with the old one, and the next ones with the new.
#[test]
fn a_list_that_any_of_the_keys_signed_is_taken() {
    let world = World::new();
    let both = [world.keys.public("next"), world.keys.public("ours")].concat();
    for keys in [both.clone(), both.trim_end().to_owned()] {
        for signer in ["ours", "next", "theirs"] {
            let _ = fs::remove_file(world.place());
            world.publish("1.1.0", &world.release(signer, "1.1.0"));
            let ran = world.run_script(&world.script_with(&keys), &[]);
            let is_known = signer != "theirs";
            assert_eq!(
                ran.code,
                Some(i32::from(!is_known)),
                "{signer}: {}",
                ran.text
            );
            assert_eq!(world.place().exists(), is_known, "{signer}");
            world.is_swept(signer);
        }
    }
}

/// The program and the script read a signed list by the same rules.
#[test]
fn both_readers_of_a_list_take_the_same_ones() {
    type Edit = fn(&str) -> String;
    let cases: &[(&str, bool, Edit)] = &[
        ("as it is made", true, str::to_owned),
        ("without its last line end", true, |it| {
            it.trim_end().to_owned()
        }),
        ("with one file more", true, |it| {
            format!("{it}{}  other_file-1.txt\n", "0".repeat(64))
        }),
        ("the line ends of another system", false, |it| {
            it.replace('\n', "\r\n")
        }),
        ("one such line end", false, |it| {
            it.replacen(".sh\n", ".sh\r\n", 1)
        }),
        ("a line that is no checksum", false, |it| {
            format!("{it}junk\n")
        }),
        ("an empty line", false, |it| format!("{it}\n")),
        ("an empty line in between", false, |it| {
            it.replacen("1.1.0\n", "1.1.0\n\n", 1)
        }),
        ("a version with a zero before it", false, |it| {
            it.replace("1.1.0", "01.1.0")
        }),
        ("a version of another kind", false, |it| {
            it.replace("1.1.0", "1.1.0-rc")
        }),
        ("a version for a trial", true, |it| {
            it.replace("1.1.0", "1.1.0-pre.2")
        }),
        ("a version of two numbers", false, |it| {
            it.replace("1.1.0", "1.1")
        }),
        ("a number that is too long", false, |it| {
            it.replace("1.1.0", "1.1.1000000")
        }),
        ("two versions", false, |it| {
            it.replacen("1.1.0\n", "1.1.0\n# version 1.2.0\n", 1)
        }),
        ("the program twice", false, |it| {
            let line = it.lines().nth(2).expect("the program");
            format!("{it}{line}\n")
        }),
        ("a name that is only like the program's", false, |it| {
            it.replace("hostmux-1.1.0", "hostmux-1x1.0")
        }),
        ("the name of a binary file", false, |it| {
            it.replace("  host", " *host")
        }),
        ("a name with a space", false, |it| {
            it.replace("install.sh", "install .sh")
        }),
        ("a name with a path", false, |it| {
            it.replace("install.sh", "../install.sh")
        }),
        ("checksums in capitals", false, |it| {
            it.replace(
                |c: char| c.is_ascii_hexdigit() && c.is_ascii_lowercase(),
                "A",
            )
        }),
        ("a byte of nothing in a line", false, |it| {
            it.replace("install.sh", "install\0.sh")
        }),
        ("such a byte in the first line", false, |it| {
            it.replacen("release 1", "release 1\0", 1)
        }),
        ("a letter of another alphabet", false, |it| {
            it.replace("install.sh", "inst\u{e4}ll.sh")
        }),
        ("a space after the first line", false, |it| {
            it.replacen("release 1", "release 1 ", 1)
        }),
        ("another form", false, |it| {
            it.replacen("release 1", "release 2", 1)
        }),
        ("nothing", false, |_| String::new()),
    ];
    let world = World::new();
    for (what, is_good, edit) in cases {
        let _ = fs::remove_file(world.place());
        let text = edit(&list("1.1.0", &world.program()));
        let version = text.lines().nth(1).unwrap_or_default();
        let version = version.trim_start_matches("# version ").to_owned();
        for at in ["latest/download".to_owned(), format!("download/v{version}")] {
            let at = world.at("web").join(at);
            fs::create_dir_all(&at).expect("a directory");
            fs::write(at.join(LIST), &text).expect("a list");
            let signature = world.keys.sign("ours", text.as_bytes());
            fs::write(at.join(SIGNATURE), signature).expect("a signature");
            let name = format!("hostmux-{version}-x86_64-unknown-linux-musl");
            fs::write(at.join(name), world.program()).expect("a program");
        }
        let ran = world.run(&[]);
        assert_eq!(read_list(&text).is_ok(), *is_good, "{what}, the program");
        assert_eq!(
            ran.code == Some(0),
            *is_good,
            "{what}, the script: {}",
            ran.text
        );
        assert_eq!(world.place().exists(), *is_good, "{what}");
    }
}

/// `/tmp` can be mounted so that nothing in it may be run.
#[test]
fn a_directory_where_nothing_may_be_run_is_named_with_the_way_on() {
    let world = World::new();
    write(&world.place(), b"#!/bin/sh\necho hostmux 1.0.0\n", 0o755);
    // The script gives itself the right to run the file. Here that does nothing.
    fs::remove_file(world.at("bin/chmod")).expect("it was there");
    world.shim("chmod", "exit 0");
    let ran = world.run(&["--version", "1.1.0"]);
    assert_eq!(ran.code, Some(1), "{}", ran.text);
    let way_on = "sudo env TMPDIR=/root sh install.sh --version 1.1.0";
    assert!(ran.text.contains(way_on), "{}", ran.text);
    assert!(ran.text.contains("mounted with noexec"), "{}", ran.text);
    assert!(!world.log().contains("program"));
    world.is_swept("it could not be run");
}

/// A loss of power leaves no half of a program under its name.
#[test]
fn the_program_is_on_the_disk_before_and_after_it_has_its_name() {
    let world = World::new();
    let log = world.at("log").display().to_string();
    world.shim("sync", &format!("echo \"sync $*\" >>{log}"));
    let real = command("mv").display().to_string();
    fs::remove_file(world.at("bin/mv")).expect("it was there");
    world.shim("mv", &format!("echo \"mv $*\" >>{log}\nexec {real} \"$@\""));
    assert_eq!(world.run(&[]).code, Some(0));
    let (log, place) = (world.log(), world.place().display().to_string());
    let last: Vec<&str> = log.lines().skip(3).collect();
    let directory = world.at("place").display().to_string();
    assert_eq!(
        last,
        [
            format!("sync {place}.new"),
            format!("mv {place}.new {place}"),
            format!("sync {directory}"),
        ]
    );
}

/// The page's check by hand works with the installer of a release that brings a new key.
#[test]
fn the_check_by_hand_finds_every_key() {
    let page = include_str!("../docs/upgrade.md");
    let (_, rest) = page.split_once("```sh\nawk ").expect("the commands");
    let (commands, _) = rest.split_once("```").expect("their end");
    let world = World::new();
    let both = [world.keys.public("next"), world.keys.public("ours")].concat();
    let by_hand = |shell: &str, signer: &str| {
        let at = TempDir::new();
        for (name, bytes) in world.release(signer, "1.1.0") {
            fs::write(at.path().join(name), bytes).expect("a file");
        }
        let script = world.script_with(both.trim_end());
        fs::write(at.path().join("install.sh"), script).expect("the installer");
        let path = std::env::var("PATH").expect("a path");
        let output = Command::new(shell)
            .args(["-c", &format!("awk {commands}")])
            .current_dir(at.path())
            .env("PATH", format!("{path}:{}", world.at("bin").display()))
            .output()
            .ok()?;
        // One file for each key, and every one is a key.
        let keys = |it: &fs::DirEntry| it.file_name().to_string_lossy().starts_with("key-");
        let files = fs::read_dir(at.path()).expect("the directory");
        assert_eq!(files.flatten().filter(keys).count(), 2, "{shell}");
        let said = [output.stdout, output.stderr].concat();
        assert!(!String::from_utf8_lossy(&said).contains("key from"));
        Some(String::from_utf8_lossy(&said).into_owned())
    };
    for shell in ["sh", "bash", "zsh"] {
        for (signer, good) in [("ours", 1), ("next", 1), ("theirs", 0)] {
            let Some(said) = by_hand(shell, signer) else {
                assert_ne!(shell, "sh");
                continue;
            };
            assert_eq!(said.matches("Verified OK").count(), good, "{shell}: {said}");
            assert_eq!(
                said.to_lowercase().matches("verification failure").count(),
                2 - good
            );
            assert!(said.contains("# version 1.1.0"), "{said}");
            assert!(said.contains("linux-musl: OK"), "{said}");
        }
    }
}

/// The program and the script read the keys by the same rules: one block that is no key that can
/// be used makes all of them useless, also beside a good one.
#[cfg(feature = "upgrade")]
#[test]
fn both_readers_of_the_keys_take_the_same_ones() {
    let world = World::new();
    let (ours, next) = (world.keys.public("ours"), world.keys.public("next"));
    let body = ours.lines().nth(1).expect("a line").to_owned();
    let end = ours.lines().nth(2).expect("a line").to_owned();
    let (begin, over) = ("-----BEGIN PUBLIC KEY-----", "-----END PUBLIC KEY-----");
    let block = |text: &str| format!("{begin}\n{text}\n{over}\n");
    // The last number of the point is another one, so it is not on the curve.
    let off = match &end[56..57] {
        "A" => format!("{}B{}", &end[..56], &end[57..]),
        _ => format!("{}A{}", &end[..56], &end[57..]),
    };
    // The same key in another writing: a bit that says nothing is set.
    let last = end.as_bytes()[57] + 1;
    let spare = format!("{}{}==", &end[..57], char::from(last));
    let other_curve = "MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE".to_owned() + &"A".repeat(32);
    let bad = [
        ("four letters", block("AAAA")),
        ("nothing", format!("{begin}\n{over}\n")),
        ("no letters of a key", block("!!!")),
        ("a line too few", block(&body)),
        ("a line too many", block(&format!("{body}\n{end}\n{end}"))),
        ("one line", block(&format!("{body}{end}"))),
        (
            "one letter too few",
            block(&format!("{body}\n{}", &end[1..])),
        ),
        ("a space", block(&format!("{body} \n{end}"))),
        (
            "the line ends of another system",
            ours.replace('\n', "\r\n"),
        ),
        ("a point off the curve", block(&format!("{body}\n{off}"))),
        ("a spare bit", block(&format!("{body}\n{spare}"))),
        ("another curve", block(&format!("{other_curve}\n{end}"))),
        ("no end", format!("{begin}\n{body}\n{end}\n")),
        ("no beginning", format!("{body}\n{end}\n{over}\n")),
        ("a private key's name", ours.replace("PUBLIC", "PRIVATE")),
        ("a slip in the name", ours.replace("PUBLIC", "PUBIC")),
        (
            "a slip in the last name",
            ours.replace("END PUBLIC", "END PUBIC"),
        ),
        (
            "something after the name",
            ours.replace("KEY-----\n", "KEY----- \n"),
        ),
    ];
    let good = [
        ("one", ours.clone(), 1),
        (
            "two, and words",
            format!("The next\n{next}and this\n{ours}"),
            2,
        ),
        ("no last line end", ours.trim_end().to_owned(), 1),
    ];
    let taken = |what: &str, keys: &str| {
        let _ = fs::remove_file(world.place());
        let ran = world.run_script(&world.script_with(keys), &[]);
        assert_eq!(
            world.place().exists(),
            ran.code == Some(0),
            "{what}: {}",
            ran.text
        );
        world.is_swept(what);
        ran
    };
    for (what, keys, count) in good {
        assert_eq!(count_keys(&keys), Some(count), "{what}");
        assert_eq!(taken(what, &keys).code, Some(0), "{what}");
    }
    for (what, block) in bad {
        for keys in [
            format!("{block}{ours}"),
            format!("{ours}{block}"),
            block.clone(),
        ] {
            assert_eq!(count_keys(&keys), None, "{what}: {keys}");
            let ran = taken(what, &keys);
            assert_eq!(ran.code, Some(1), "{what}: {keys}");
            let says = "a key in this script cannot be used";
            assert!(ran.text.contains(says), "{what}: {}", ran.text);
        }
    }
    // Without a block there is nothing to check with, which each of them says.
    assert_eq!(count_keys("words"), Some(0));
    assert!(taken("words", "words").text.contains("cannot be used"));
}
