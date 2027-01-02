//! The way of the messages from a worker to its creator.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// How many bytes of messages may wait for a page, which stands still between the
/// commands of its host. Then the worker stands still too.
const MAX_WAITING: usize = 16 << 20;

/// Where the messages wait.
#[derive(Default)]
pub(super) struct Mailbox {
    content: Mutex<Content>,
    changed: Condvar,
}

#[derive(Default)]
struct Content {
    bytes: usize,
    /// Nobody wants the messages any more.
    is_closed: bool,
}

impl Mailbox {
    fn lock(&self) -> MutexGuard<'_, Content> {
        self.content.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait until there is room. `false` once the mailbox is closed.
    fn wait_for_room(&self) -> bool {
        let is_full = |content: &mut Content| content.bytes > MAX_WAITING && !content.is_closed;
        let content = self.changed.wait_while(self.lock(), is_full);
        !content.unwrap_or_else(PoisonError::into_inner).is_closed
    }

    /// A worker that waits for room goes on, and its messages are lost.
    pub(super) fn close(&self) {
        self.lock().is_closed = true;
        self.changed.notify_all();
    }
}

/// A message, which takes its room until it is dropped.
pub(crate) struct Letter {
    pub(crate) text: String,
    mailbox: Arc<Mailbox>,
}

impl Letter {
    fn size(&self) -> usize {
        size_of::<Self>() + self.text.len()
    }
}

impl Drop for Letter {
    fn drop(&mut self) {
        self.mailbox.lock().bytes -= self.size();
        self.mailbox.changed.notify_all();
    }
}

/// What a worker has.
pub(super) struct Sender {
    letters: UnboundedSender<Letter>,
    mailbox: Arc<Mailbox>,
}

impl Sender {
    /// Post `text`. Keeps the worker from going on while too much is waiting.
    pub(super) fn send(&self, text: String) {
        if self.mailbox.wait_for_room() {
            let mailbox = Arc::clone(&self.mailbox);
            let letter = Letter { text, mailbox };
            self.mailbox.lock().bytes += letter.size();
            let _ = self.letters.send(letter);
        }
    }
}

/// A way for the messages of one worker.
pub(super) fn open() -> (Sender, UnboundedReceiver<Letter>, Arc<Mailbox>) {
    let mailbox = Arc::new(Mailbox::default());
    let (letters, receiver) = unbounded_channel();
    let sender = Sender {
        letters,
        mailbox: Arc::clone(&mailbox),
    };
    (sender, receiver, mailbox)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread::{sleep, spawn};
    use std::time::Duration;

    const LARGE: usize = MAX_WAITING / 4;

    /// A thread that sends ten large messages, and how many it has sent.
    fn start(sender: Sender) -> (std::thread::JoinHandle<()>, Arc<AtomicUsize>) {
        let sent = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&sent);
        let thread = spawn(move || {
            for _ in 0..10 {
                sender.send("x".repeat(LARGE));
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        sleep(Duration::from_millis(200));
        (thread, sent)
    }

    #[test]
    fn a_worker_waits_until_its_messages_are_read() {
        let (sender, mut receiver, _mailbox) = open();
        let (thread, sent) = start(sender);
        let waiting = sent.load(Ordering::SeqCst);
        assert!((4..=5).contains(&waiting), "{waiting}");

        for _ in 0..10 {
            assert_eq!(receiver.blocking_recv().unwrap().text.len(), LARGE);
        }
        assert!(receiver.blocking_recv().is_none());
        thread.join().unwrap();
    }

    #[test]
    fn nobody_waits_for_a_closed_mailbox() {
        let (sender, receiver, mailbox) = open();
        let (thread, sent) = start(sender);
        mailbox.close();
        thread.join().unwrap();
        assert_eq!(sent.load(Ordering::SeqCst), 10);
        drop(receiver);

        // The same without anybody who could read.
        let (sender, receiver, mailbox) = open();
        drop(receiver);
        let (thread, _) = start(sender);
        thread.join().unwrap();
        assert_eq!(mailbox.lock().bytes, 0);
    }
}
