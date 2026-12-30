//! Threads that nobody waits for, none of which is detached.
//!
//! In glibc a thread that is detached while it ends can lose its stack to a new thread before
//! `pthread_detach` is done with it (BZ #19951), and then two threads write to one stack. To drop
//! a [`JoinHandle`] is to detach. So the handle of each thread is kept until the thread has ended,
//! and it is joined then, which waits for nothing.

use std::io;
use std::mem;
use std::sync::{Mutex, PoisonError};
use std::thread::{Builder, JoinHandle};

/// Those that go on, and those that ended since the last one was started. It is never dropped, so
/// the end of the program waits for none of them.
static KEPT: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// Starts a thread that goes on by itself. How many there may be is up to who starts them.
///
/// # Errors
///
/// Fails if the system gives no thread. Nothing of the work is done then.
pub fn start(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    join_ended();
    let thread = Builder::new().name(name.to_owned()).spawn(work)?;
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    kept.push(thread);
    Ok(())
}

fn join_ended() {
    let ended: Vec<_> = {
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        let (ended, going) = mem::take(&mut *kept)
            .into_iter()
            .partition(JoinHandle::is_finished);
        *kept = going;
        ended
    };
    for thread in ended {
        // One that panicked has said so.
        let _ = thread.join();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    use super::*;

    fn names() -> Vec<String> {
        let kept = KEPT.lock().expect("the threads");
        let names = kept.iter().filter_map(|one| one.thread().name());
        names.map(str::to_owned).collect()
    }

    /// One that hangs keeps nobody waiting, and those that ended do not pile up.
    #[test]
    fn what_ended_goes_and_what_hangs_stays() {
        let (go_on, waits) = channel::<()>();
        start("kept-hangs", move || waits.recv().expect("the test")).expect("a thread");
        let begin = Instant::now();
        for _ in 0..200 {
            let (tell, told) = channel();
            start("kept-ends", move || tell.send(()).expect("the test")).expect("a thread");
            told.recv().expect("it ran");
        }
        let count = |name: &str| names().iter().filter(|it| *it == name).count();
        // The last ones may not be quite over.
        while count("kept-ends") > 1 {
            assert!(begin.elapsed() < Duration::from_secs(60), "{:?}", names());
            std::thread::yield_now();
            join_ended();
        }
        assert_eq!(count("kept-hangs"), 1);
        go_on.send(()).expect("it waits");
        while count("kept-hangs") > 0 {
            assert!(begin.elapsed() < Duration::from_secs(60), "{:?}", names());
            std::thread::yield_now();
            join_ended();
        }
    }
}
