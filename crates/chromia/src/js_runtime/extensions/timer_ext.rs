//! The op that wakes the event loop when a timer is due.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::{OpState, op2};

use crate::js_runtime::webidl::timers;

/// Runs as long as the isolate, see [`timers::run_clock`].
#[op2]
pub async fn op_timer_sleep(state: Rc<RefCell<OpState>>) {
    timers::run_clock(state).await;
}

deno_core::extension!(timer_extension, ops = [op_timer_sleep],);
