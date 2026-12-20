//! Writes stdout from a thread of its own, through a queue of limited size, so that a slow
//! reader of stdout does not hold up the main loop (and with it the file given with `--tee`).
//! When the reader falls so far behind that the queue is full, new audio is skipped on stdout
//! instead of waiting. Silence takes no room in the queue, so it is never skipped.

use std::{
    collections::VecDeque,
    io::{self, Write},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

/// How many bytes the thread takes from the queue for one write.
const WRITE_LEN: usize = 64 * 1024;

/// A run of what to write, in order.
enum Segment {
    /// This many bytes from the front of `State::data`.
    Data(usize),
    /// This many zero bytes.
    Silence(u64),
}

#[derive(Default)]
struct State {
    segments: VecDeque<Segment>,
    data: VecDeque<u8>,
    /// No more bytes come: the thread writes what is left and ends.
    closing: bool,
    /// The write that failed; the thread has ended.
    error: Option<io::Error>,
}

struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    written: AtomicU64,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What became of bytes given to [`StdoutQueue::push`].
#[derive(Debug, PartialEq, Eq)]
pub enum Pushed {
    Queued,
    /// The queue is full; the bytes were dropped.
    Skipped,
}

pub struct StdoutQueue {
    shared: Arc<Shared>,
    limit: usize,
    thread: Option<JoinHandle<()>>,
}

impl StdoutQueue {
    /// Starts the thread writing to `out`, with room for `limit` bytes waiting.
    pub fn new(out: impl Write + Send + 'static, limit: usize) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            ready: Condvar::new(),
            written: AtomicU64::new(0),
        });
        let thread = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || write_loop(out, &shared))
        };
        Self {
            shared,
            limit,
            thread: Some(thread),
        }
    }

    /// Queues `bytes`, or skips them when they do not fit. Fails with the error of an earlier
    /// write, such as `BrokenPipe` when the reader went away.
    pub fn push(&mut self, bytes: &[u8]) -> io::Result<Pushed> {
        let mut state = self.shared.lock();
        if let Some(e) = state.error.take() {
            return Err(e);
        }
        if state.data.len() + bytes.len() > self.limit {
            return Ok(Pushed::Skipped);
        }
        state.data.extend(bytes);
        match state.segments.back_mut() {
            Some(Segment::Data(len)) => *len += bytes.len(),
            _ => state.segments.push_back(Segment::Data(bytes.len())),
        }
        drop(state);
        self.shared.ready.notify_one();
        Ok(Pushed::Queued)
    }

    /// Queues `len` zero bytes. They take no room, so they are never skipped.
    pub fn push_silence(&mut self, len: u64) -> io::Result<()> {
        let mut state = self.shared.lock();
        if let Some(e) = state.error.take() {
            return Err(e);
        }
        match state.segments.back_mut() {
            Some(Segment::Silence(n)) => *n += len,
            _ => state.segments.push_back(Segment::Silence(len)),
        }
        drop(state);
        self.shared.ready.notify_one();
        Ok(())
    }

    /// Bytes written to `out` so far.
    pub fn written(&self) -> u64 {
        self.shared.written.load(Ordering::Relaxed)
    }

    /// Waits until what is queued has been written, and ends the thread.
    pub fn finish(&mut self) -> io::Result<()> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        self.shared.lock().closing = true;
        self.shared.ready.notify_one();
        let _ = thread.join();
        match self.shared.lock().error.take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Drop for StdoutQueue {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn write_loop(mut out: impl Write, shared: &Shared) {
    let mut bytes = Vec::with_capacity(WRITE_LEN);
    loop {
        {
            let mut state = shared.lock();
            while state.segments.is_empty() && !state.closing {
                state = shared
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            bytes.clear();
            match state.segments.front_mut() {
                None => break,
                Some(Segment::Data(n)) => {
                    let len = (*n).min(WRITE_LEN);
                    *n -= len;
                    let done = *n == 0;
                    bytes.extend(state.data.drain(..len));
                    if done {
                        state.segments.pop_front();
                    }
                }
                Some(Segment::Silence(n)) => {
                    let len = (*n).min(WRITE_LEN as u64);
                    *n -= len;
                    if *n == 0 {
                        state.segments.pop_front();
                    }
                    bytes.resize(len as usize, 0);
                }
            }
        }
        if let Err(e) = out.write_all(&bytes).and_then(|()| out.flush()) {
            shared.lock().error = Some(e);
            return;
        }
        shared
            .written
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
    }
    if let Err(e) = out.flush() {
        shared.lock().error = Some(e);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// A writer that tells the test when a write starts, then holds it up until told to go on.
    struct Probe {
        started: mpsc::Sender<Vec<u8>>,
        go: mpsc::Receiver<()>,
    }

    impl Write for Probe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.started.send(buf.to_vec()).unwrap();
            self.go.recv().map_err(|_| io::ErrorKind::BrokenPipe)?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn bytes_arrive_in_order_and_finish_waits_for_them() {
        let out = Arc::new(Mutex::new(Vec::new()));
        struct Collect(Arc<Mutex<Vec<u8>>>);
        impl Write for Collect {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut queue = StdoutQueue::new(Collect(Arc::clone(&out)), 1024);
        assert_eq!(queue.push(&[1, 2]).unwrap(), Pushed::Queued);
        assert_eq!(queue.push(&[3]).unwrap(), Pushed::Queued);
        queue.finish().unwrap();
        assert_eq!(*out.lock().unwrap(), [1, 2, 3]);
        assert_eq!(queue.written(), 3);
    }

    #[test]
    fn a_full_queue_skips_instead_of_waiting() {
        let (started, writing) = mpsc::channel();
        let (go, wait) = mpsc::channel();
        let mut queue = StdoutQueue::new(Probe { started, go: wait }, 4);
        assert_eq!(queue.push(&[1, 2, 3]).unwrap(), Pushed::Queued);
        // The thread took the bytes out of the queue and is held up writing them.
        assert_eq!(writing.recv().unwrap(), [1, 2, 3]);
        assert_eq!(queue.push(&[4, 5, 6]).unwrap(), Pushed::Queued);
        assert_eq!(queue.push(&[7, 8]).unwrap(), Pushed::Skipped);
        assert_eq!(queue.push(&[9]).unwrap(), Pushed::Queued);
        go.send(()).unwrap();
        assert_eq!(writing.recv().unwrap(), [4, 5, 6, 9]);
        go.send(()).unwrap();
        queue.finish().unwrap();
        assert_eq!(queue.written(), 7);
    }

    #[test]
    fn silence_keeps_its_place_and_takes_no_room() {
        let (started, writing) = mpsc::channel();
        let (go, wait) = mpsc::channel();
        let mut queue = StdoutQueue::new(Probe { started, go: wait }, 4);
        queue.push(&[1, 2]).unwrap();
        assert_eq!(writing.recv().unwrap(), [1, 2]);
        queue.push_silence(3).unwrap();
        queue.push(&[3, 4, 5, 6]).unwrap();
        // The queue is full of data, but silence still goes in.
        queue.push_silence(2).unwrap();
        assert_eq!(queue.push(&[7]).unwrap(), Pushed::Skipped);
        for expected in [&[0, 0, 0][..], &[3, 4, 5, 6], &[0, 0]] {
            go.send(()).unwrap();
            assert_eq!(writing.recv().unwrap(), expected);
        }
        go.send(()).unwrap();
        queue.finish().unwrap();
        assert_eq!(queue.written(), 11);
    }

    #[test]
    fn a_failed_write_is_reported_on_the_next_push() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut queue = StdoutQueue::new(Closed, 1024);
        queue.push(&[1]).unwrap();
        let error = loop {
            match queue.push(&[]) {
                Ok(_) => thread::yield_now(),
                Err(e) => break e,
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(queue.finish().is_ok());
    }
}
