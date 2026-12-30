use std::net::TcpListener;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use super::*;

fn asks(names: Names, address: &str, limit: Duration) -> Result<(), String> {
    let config = Config::builder().timeout_global(Some(limit)).build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), names);
    let asked = agent.get(address).call();
    asked.map(drop).map_err(|error| error.to_string())
}

/// The client asks the way that is above, and not ureq's own.
#[test]
fn a_request_looks_its_name_up_here() {
    static FULL: AtomicUsize = AtomicUsize::new(MOST_LATE);
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
    listener.set_nonblocking(true).expect("no waiting");
    let port = listener.local_addr().expect("an address").port();
    let address = format!("http://localhost:{port}/");
    let long = Duration::from_secs(60);
    let begin = Instant::now();
    let refused = asks(Names { find, late: &FULL }, &address, long).expect_err("too many are late");
    assert!(refused.contains("have not ended"), "{refused}");
    assert!(begin.elapsed() < long / 2);
    assert!(listener.accept().is_err(), "nobody came");
    assert_eq!(FULL.load(Ordering::SeqCst), MOST_LATE);

    let agent = agent(&address).expect("a client");
    let shown = format!("{agent:?}");
    assert!(shown.contains("Names"), "{shown}");
}

/// A name server that hangs: each request ends in its time, the threads do not pile up, and
/// all is well again once it answers.
#[test]
fn lookups_that_hang_do_not_pile_up() {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    static HANGS: Mutex<()> = Mutex::new(());
    fn hangs(uri: &Uri, config: &Config) -> Result<ResolvedSocketAddrs, Error> {
        STARTED.fetch_add(1, Ordering::SeqCst);
        drop(HANGS.lock());
        find(uri, config)
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
    let port = listener.local_addr().expect("an address").port();
    let address = format!("http://127.0.0.1:{port}/");
    let short = Duration::from_millis(30);
    let ask = || {
        asks(
            Names {
                find: hangs,
                late: &COUNT,
            },
            &address,
            short,
        )
    };

    let hanging = HANGS.lock().expect("the name server");
    let begin = Instant::now();
    for at in 0..MOST_LATE * 3 {
        let error = ask().expect_err("no name");
        let is_full = error.contains("have not ended");
        assert_eq!(is_full, at >= MOST_LATE, "{at}: {error}");
    }
    assert!(begin.elapsed() < Duration::from_secs(30));
    assert_eq!(COUNT.load(Ordering::SeqCst), MOST_LATE);
    drop(hanging);
    while COUNT.load(Ordering::SeqCst) > 0 {
        assert!(begin.elapsed() < Duration::from_secs(60));
        thread::yield_now();
    }
    assert_eq!(STARTED.load(Ordering::SeqCst), MOST_LATE);
    // It is connected to, and that nothing answers there is another matter.
    let error = ask().expect_err("nothing answers");
    assert!(!error.contains("have not ended"), "{error}");
    assert_eq!(STARTED.load(Ordering::SeqCst), MOST_LATE + 1);
}

/// As with ureq's own way: the name of the error is what the host reads.
#[test]
fn a_name_that_is_not_there_is_said_to_be_so() {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let none: Find = |_, _| Err(Error::HostNotFound);
    let long = Duration::from_secs(60);
    let error = asks(
        Names {
            find: none,
            late: &COUNT,
        },
        "http://localhost/",
        long,
    );
    assert_eq!(error, Err(Error::HostNotFound.to_string()));
    assert_eq!(COUNT.load(Ordering::SeqCst), 0);
}
