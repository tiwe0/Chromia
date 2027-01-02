//! Gives back memory while a page waits for its next command.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use crate::Page;
use crate::js_runtime::heap;

/// How long a page waits for a command until it is cleaned up. Agents think for
/// longer than two seconds between two steps, and scripts do not.
pub(super) fn patience() -> Duration {
    match heap::is_scarce() {
        true => Duration::ZERO,
        false => Duration::from_secs(2),
    }
}

/// Give back the memory that `page` does not need while nothing happens in it.
pub(super) fn clean_up(page: &mut Page) {
    page.event_loop().runtime_mut().clean_up();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    stack::give_back();
}

/// The next command for `page`, or `None` after the last one.
pub(super) fn next<T>(commands: &Receiver<T>, page: Option<&mut Page>) -> Option<T> {
    match commands.recv_timeout(patience()) {
        Err(RecvTimeoutError::Timeout) => {
            if let Some(page) = page {
                clean_up(page);
            }
            commands.recv().ok()
        }
        command => command.ok(),
    }
}

/// The stack of a thread keeps all memory that its deepest calls have used.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod stack {
    use libc::c_void;

    /// What may be in use below the address of a local variable.
    const MARGIN: usize = 16 << 10;

    #[cfg(target_os = "macos")]
    const NOT_NEEDED: libc::c_int = libc::MADV_FREE_REUSABLE;
    #[cfg(target_os = "linux")]
    const NOT_NEEDED: libc::c_int = libc::MADV_DONTNEED;

    /// Give back what is below the calls that are active now.
    pub(super) fn give_back() {
        let local = 0u8;
        let used = (&raw const local).addr();
        // SAFETY: reads a constant of the system.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let (Some(lowest), Ok(page)) = (lowest(), usize::try_from(page)) else {
            return;
        };
        let start = lowest.next_multiple_of(page);
        let end = used.saturating_sub(MARGIN) / page * page;
        if start < end {
            // SAFETY: this part of the stack belongs to this thread and is below
            // everything in use, so it is written before it is read again. The
            // call only changes what is in it.
            unsafe { libc::madvise(start as *mut c_void, end - start, NOT_NEEDED) };
        }
    }

    /// The lowest address of the stack of this thread.
    #[cfg(target_os = "macos")]
    fn lowest() -> Option<usize> {
        // SAFETY: both read what the system knows about this thread.
        let (highest, size) = unsafe {
            let thread = libc::pthread_self();
            (
                libc::pthread_get_stackaddr_np(thread),
                libc::pthread_get_stacksize_np(thread),
            )
        };
        highest.addr().checked_sub(size)
    }

    /// The lowest address of the stack of this thread.
    #[cfg(target_os = "linux")]
    fn lowest() -> Option<usize> {
        let mut attributes = std::mem::MaybeUninit::uninit();
        let mut address = std::ptr::null_mut();
        let mut size = 0;
        // SAFETY: the first call fills `attributes`, and they are not used if it
        // fails. The others read and free them.
        let result = unsafe {
            if libc::pthread_getattr_np(libc::pthread_self(), attributes.as_mut_ptr()) != 0 {
                return None;
            }
            let result = libc::pthread_attr_getstack(attributes.as_ptr(), &mut address, &mut size);
            libc::pthread_attr_destroy(attributes.as_mut_ptr());
            result
        };
        (result == 0).then(|| address.addr())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Use 1 MB of the stack at each level.
        fn deep(levels: usize) -> u8 {
            let mut block = [levels as u8; 1 << 20];
            std::hint::black_box(&mut block);
            match levels {
                0 => block[17],
                _ => deep(levels - 1).wrapping_add(block[levels]),
            }
        }

        #[test]
        fn a_stack_can_be_used_again() {
            let thread = std::thread::Builder::new().stack_size(64 << 20);
            let thread = thread.spawn(|| {
                let kept = [7u8; 4096];
                let first = deep(40);
                for _ in 0..3 {
                    give_back();
                    assert_eq!(deep(40), first);
                }
                assert_eq!(std::hint::black_box(kept), [7; 4096]);
                let here = (&raw const kept).addr();
                let size = here - lowest().expect("a stack");
                assert!((60 << 20..=64 << 20).contains(&size), "{size}");
            });
            thread.expect("a thread").join().expect("no crash");
        }
    }
}
