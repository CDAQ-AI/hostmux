//! A double of the page where hostmux's releases are, for tests, and a throwaway key.
//!
//! It answers as GitHub does: the newest release's address leads to the one of its version,
//! and that one to another host, which has the file. The lists are signed by `openssl`, with a
//! key that is made when a test begins and goes with it, so what the tests check is what the
//! owner's own command makes. No key is kept anywhere.

#[allow(
    clippy::duplicate_mod,
    reason = "a test can include more than one double"
)]
#[path = "../hangup.rs"]
mod hangup;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};

use hostmux::digest::sha256;
use hostmux::release::{FIRST_LINE, LIST, SIGNATURE, Version, program_name};
use hostmux::threads;

/// A directory with key pairs, each under a name.
pub struct Keys(PathBuf);

fn openssl(args: &[&str]) {
    let mut openssl = Command::new("openssl");
    openssl
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = openssl.status().expect("openssl is here");
    assert!(status.success(), "openssl {args:?}");
}

impl Keys {
    pub fn within(directory: &Path) -> Self {
        Self(directory.to_owned())
    }

    fn at(&self, name: &str) -> String {
        self.0.join(name).to_str().expect("a plain path").to_owned()
    }

    /// The public half of the key of this name, which is made if it is not there.
    pub fn public(&self, name: &str) -> String {
        let (private, public) = (self.at(&format!("{name}.key")), self.at(name));
        if !Path::new(&private).exists() {
            let curve = "ec_paramgen_curve:P-256";
            openssl(&[
                "genpkey",
                "-algorithm",
                "EC",
                "-pkeyopt",
                curve,
                "-out",
                &private,
            ]);
            openssl(&["pkey", "-in", &private, "-pubout", "-out", &public]);
        }
        fs::read_to_string(public).expect("a public key")
    }

    /// Signs a text with the key of this name.
    pub fn sign(&self, name: &str, text: &[u8]) -> Vec<u8> {
        self.public(name);
        let (private, text_at) = (self.at(&format!("{name}.key")), self.at("text"));
        let signature = self.at("signature");
        fs::write(&text_at, text).expect("a text");
        openssl(&[
            "dgst", "-sha256", "-sign", &private, "-out", &signature, &text_at,
        ]);
        fs::read(signature).expect("a signature")
    }
}

/// The signed list of a release.
pub fn list(version: &str, program: &[u8]) -> String {
    let name = program_name(Version::read(version).expect("a version"));
    let (program, installer) = (sha256(program), sha256(b"the installer"));
    format!("{FIRST_LINE}\n# version {version}\n{program}  {name}\n{installer}  install.sh\n")
}

/// The files of a whole release, signed.
pub fn release(keys: &Keys, key: &str, version: &str, program: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let list = list(version, program);
    let name = program_name(Version::read(version).expect("a version"));
    BTreeMap::from([
        (SIGNATURE.to_owned(), keys.sign(key, list.as_bytes())),
        (LIST.to_owned(), list.into_bytes()),
        (name, program.to_vec()),
    ])
}

/// What one address answers.
#[derive(Clone)]
pub enum Answer {
    File(Vec<u8>),
    /// A status without anything.
    Status(u16),
    /// Another address.
    To(String),
    /// It says that it has more than it sends, and hangs up.
    CutOff(Vec<u8>),
    /// It says that there is this much, and sends nothing of it.
    Claims(u64),
    /// It hangs up at once.
    Nothing,
}

#[derive(Default)]
struct Inner {
    answers: BTreeMap<String, Answer>,
    asked: Vec<String>,
    is_over: bool,
}

/// The page, at one address, and the store of its files, at another.
pub struct Page {
    pub site: String,
    pub store: String,
    inner: Arc<Mutex<Inner>>,
}

impl Page {
    pub fn start() -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let listen = || {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
            let host = listener.local_addr().expect("an address").to_string();
            let inner = inner.clone();
            let listen = move || {
                for stream in listener.incoming().flatten() {
                    if inner.lock().expect("the page").is_over {
                        hangup::after_a_knock(stream);
                        break;
                    }
                    // It serves more than one request, as GitHub's do. Its thread ends when the
                    // client goes.
                    let inner = inner.clone();
                    let serve = move || {
                        let mut stream = BufReader::new(stream);
                        while matches!(serve(&mut stream, &inner), Ok(true)) {}
                    };
                    threads::start("double", serve).expect("a thread");
                }
            };
            threads::start("double", listen).expect("a thread");
            host
        };
        let (host, store) = (listen(), listen());
        let site = format!("http://{host}/hostmux/releases");
        Self { site, store, inner }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("the page")
    }

    /// Puts a release there, as the newest one.
    pub fn publish(&self, version: &str, files: BTreeMap<String, Vec<u8>>) {
        for (name, bytes) in files {
            let of_version = format!("/hostmux/releases/download/v{version}/{name}");
            let to = format!("http://{}/{version}/{name}?signed=yes", self.store);
            self.answer(
                &format!("/hostmux/releases/latest/download/{name}"),
                Answer::To(of_version.clone()),
            );
            self.answer(&of_version, Answer::To(to));
            self.answer(&format!("/{version}/{name}"), Answer::File(bytes));
        }
    }

    pub fn answer(&self, path: &str, answer: Answer) {
        self.inner().answers.insert(path.to_owned(), answer);
    }

    /// Every address there answers this.
    pub fn answer_all(&self, answer: &Answer) {
        let mut inner = self.inner();
        inner
            .answers
            .values_mut()
            .for_each(|it| *it = answer.clone());
    }

    /// The paths that were asked for.
    pub fn asked(&self) -> Vec<String> {
        self.inner().asked.clone()
    }
}

/// Nobody listens any more, or many tests would use up what a process may have open.
impl Drop for Page {
    fn drop(&mut self) {
        self.inner().is_over = true;
        let site = self.site.split('/').nth(2).unwrap_or_default();
        for host in [site, &self.store] {
            let _ = TcpStream::connect(host);
        }
    }
}

/// Answers one request, and says whether the connection stays.
fn serve(reader: &mut BufReader<TcpStream>, inner: &Mutex<Inner>) -> std::io::Result<bool> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        hangup::after_the_client(reader.get_mut());
        return Ok(false);
    }
    let mut header = String::new();
    while reader.read_line(&mut header)? > 2 {
        header.clear();
    }
    let path = line.split(' ').nth(1).unwrap_or_default();
    let path = path.split('?').next().unwrap_or_default().to_owned();
    let answer = {
        let mut inner = inner.lock().expect("the page");
        inner.asked.push(path.clone());
        inner.answers.get(&path).cloned()
    };
    let mut send = |status: u16, more: &str, length: u64, body: &[u8]| {
        let head = format!("HTTP/1.1 {status} It\r\nContent-Length: {length}\r\n{more}\r\n");
        // In one piece, or the system waits between the parts.
        let all = [head.as_bytes(), body].concat();
        reader.get_mut().write_all(&all)?;
        Ok(body.len() as u64 == length)
    };
    match answer.unwrap_or(Answer::Status(404)) {
        Answer::File(bytes) => send(200, "", bytes.len() as u64, &bytes),
        Answer::Status(status) => send(status, "", 0, b""),
        Answer::To(to) => send(302, &format!("Location: {to}\r\n"), 0, b""),
        Answer::CutOff(bytes) => send(200, "", bytes.len() as u64 + 10, &bytes),
        Answer::Claims(length) => send(200, "", length, b""),
        Answer::Nothing => Ok(false),
    }
}
