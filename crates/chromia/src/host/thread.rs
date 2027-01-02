//! The thread that a page and its scripts run on.

use std::io;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

use crate::host::manager::V8_THREAD_STACK_SIZE;
use crate::v8_deadline::end_scripts_of;

/// How long the scripts of a page that is closed may still run.
const LAST_SCRIPTS: Duration = Duration::from_millis(500);

pub(super) struct PageThread {
    handle: JoinHandle<()>,
    /// Closed when the thread has ended.
    ended: Receiver<()>,
}

impl PageThread {
    pub(super) fn spawn(name: String, run: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        let (running, ended) = channel();
        let thread = Builder::new().name(name).stack_size(V8_THREAD_STACK_SIZE);
        let handle = thread.spawn(move || {
            let _running: Sender<()> = running;
            run();
        })?;
        Ok(Self { handle, ended })
    }

    /// Like [`Self::join`], but without keeping a thread of Tokio from its other
    /// tasks, of which all users of a server need some.
    pub(super) fn join_in_background(self) {
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(|| self.join())),
            Err(_) => self.join(),
        }
    }

    /// Wait until the thread has ended, which it has been told before. It cannot
    /// do so while a script runs, and one that never ends is stopped here. Does
    /// nothing on the thread itself.
    pub(super) fn join(self) {
        let thread = self.handle.thread().id();
        if thread == std::thread::current().id() {
            return;
        }
        while self.ended.recv_timeout(LAST_SCRIPTS) == Err(RecvTimeoutError::Timeout) {
            end_scripts_of(thread);
        }
        let _ = self.handle.join();
    }
}
