//! Native Rust Σ-Λ interaction actions (`frame_click`, `frame_type_text`,
//! `frame_scroll`, `frame_wait_for`) targeting a resolved same-origin or
//! cross-origin `<iframe>` via [`crate::page_frames::ResolvedFrame`].
//!
//! Designed with a modular dispatch hook (`resolve_frame_async` +
//! `with_frame_scope` + `V8ActionGuard`) so future Wave I/III actions
//! (`frame_hover`, `frame_press`, `frame_select_option`,
//! `frame_set_input_files`) wire in with ~20 lines each.

use std::time::{Duration, Instant};

use crate::page::Page;
use crate::page_frames::{FrameError, FrameTarget, ResolvedFrame};
use crate::page_interact::{
    ClickOptions, ClickResult, MAX_INTERACT_TIMEOUT_MS, MAX_TYPE_TEXT_LEN, MouseButton,
    ScrollOptions, ScrollResult, TypeOptions, TypeResult, WaitForOptions, WaitForResult,
};
use crate::page_spa::V8ActionGuard;
use crate::stealth::humanize::actions;

const CHAR_BY_CHAR_LIMIT: usize = 512;
const BULK_TYPE_CHUNK_CHARS: usize = 1_024;
pub(crate) const ACTION_DISPATCH_DEADLINE: Duration = Duration::from_secs(10);

fn button_dom_code(button: MouseButton) -> i32 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

pub(crate) fn validate_selector(selector: &str) -> Result<&str, FrameError> {
    let s = selector.trim();
    if s.is_empty() {
        return Err(FrameError::InvalidOptions(
            "selector must be non-empty".to_string(),
        ));
    }
    Ok(s)
}

pub(crate) fn validate_timeout_ms(timeout_ms: Option<u64>) -> Result<Option<Duration>, FrameError> {
    match timeout_ms {
        None => Ok(None),
        Some(0) => Err(FrameError::InvalidOptions(
            "timeout_ms must be greater than 0".to_string(),
        )),
        Some(ms) if ms > MAX_INTERACT_TIMEOUT_MS => Err(FrameError::InvalidOptions(format!(
            "timeout_ms must not exceed {MAX_INTERACT_TIMEOUT_MS}"
        ))),
        Some(ms) => Ok(Some(Duration::from_millis(ms))),
    }
}

fn chunk_str_by_chars(s: &str, max_chars: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars_in_chunk = 0usize;
    for (byte_idx, _) in s.char_indices() {
        if chars_in_chunk == max_chars {
            out.push(&s[start..byte_idx]);
            start = byte_idx;
            chars_in_chunk = 0;
        }
        chars_in_chunk += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

impl Page {
    pub(crate) fn pause_frame_ambient_humanize(&mut self, resolved: &ResolvedFrame) {
        let _ = self.with_frame_scope(resolved, crate::stealth::humanize::pause_ambient_cycle);
    }

    pub(crate) async fn run_frame_mouse_stroke(
        &mut self,
        resolved: &ResolvedFrame,
        x: f64,
        y: f64,
        width: f64,
    ) -> Result<usize, FrameError> {
        let steps = self.with_frame_scope(resolved, |scope| {
            actions::plan_mouse_stroke(scope, x, y, width)
        })?;
        let count = steps.len();
        for (px, py, mx, my, delay_ms) in steps {
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            self.with_frame_scope(resolved, |scope| {
                actions::dispatch_move_step(scope, px, py, mx, my);
            })?;
        }
        Ok(count)
    }

    pub(crate) async fn await_frame_selector_if_requested(
        &mut self,
        resolved: &ResolvedFrame,
        selector: &str,
        timeout: Option<Duration>,
    ) -> Result<(), FrameError> {
        match timeout {
            Some(limit) => self.wait_for_element(Some(resolved), selector, limit).await,
            None => Ok(()),
        }
    }

    /// Click an element matching `opts.selector` inside the target `<iframe>`
    /// using native Rust Σ-Λ mouse kinematics and trusted (`isTrusted === true`)
    /// events, returning viewport coordinates offset by the iframe's bounding rect.
    pub async fn frame_click(
        &mut self,
        target: &FrameTarget,
        opts: &ClickOptions,
    ) -> Result<ClickResult, FrameError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        if opts.click_count == 0 || opts.click_count > 3 {
            return Err(FrameError::InvalidOptions(
                "click_count must be between 1 and 3".to_string(),
            ));
        }

        let started = Instant::now();
        let resolved = self.resolve_frame_async(target).await?;
        let (offset_x, offset_y) = resolved.viewport_offset();
        self.pause_frame_ambient_humanize(&resolved);
        self.await_frame_selector_if_requested(&resolved, selector, timeout)
            .await?;

        let dispatch_budget = if opts.humanize {
            timeout
                .unwrap_or(ACTION_DISPATCH_DEADLINE)
                .max(Duration::from_secs(2))
        } else {
            timeout.unwrap_or(ACTION_DISPATCH_DEADLINE)
        };
        let guard = V8ActionGuard::new(self.frame_isolate_handle(&resolved), dispatch_budget);

        let geom = self.with_frame_scope(&resolved, |scope| {
            actions::resolve_target_geometry(scope, selector, opts.humanize)
        })??;

        let trajectory_points = if opts.humanize && !guard.was_fired() {
            self.run_frame_mouse_stroke(&resolved, geom.x, geom.y, geom.width)
                .await?
        } else {
            0
        };

        let prev_nav = self.take_frame_pending_nav(&resolved);
        let tag_name = if guard.was_fired() {
            String::new()
        } else {
            self.with_frame_scope(&resolved, |scope| {
                actions::dispatch_click_sequence(
                    scope,
                    selector,
                    geom.x,
                    geom.y,
                    button_dom_code(opts.button),
                    opts.click_count,
                )
            })??
        };

        if !guard.was_fired() {
            self.pump_frame_event_loop(&resolved, Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        if timed_out {
            if let Some(old) = prev_nav
                && !self.frame_nav_pending(&resolved)
            {
                self.set_frame_pending_nav(&resolved, old);
            }
            return Err(FrameError::WaitTimeout(format!(
                "frame click event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }
        let navigated = self.frame_nav_pending(&resolved);
        if !navigated && let Some(old) = prev_nav {
            self.set_frame_pending_nav(&resolved, old);
        }

        Ok(ClickResult {
            clicked: true,
            selector: selector.to_string(),
            x: offset_x + geom.x,
            y: offset_y + geom.y,
            tag_name,
            trajectory_points,
            duration_ms: started.elapsed().as_millis() as u64,
            navigated,
        })
    }

    /// Type `opts.text` into an editable element matching `opts.selector` inside
    /// the target `<iframe>` with native Σ-Λ keystroke timings and React
    /// controlled-input compatibility.
    pub async fn frame_type_text(
        &mut self,
        target: &FrameTarget,
        opts: &TypeOptions,
    ) -> Result<TypeResult, FrameError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        if opts.text.len() > MAX_TYPE_TEXT_LEN {
            return Err(FrameError::InvalidOptions(format!(
                "text length must not exceed {MAX_TYPE_TEXT_LEN} bytes"
            )));
        }
        if let Some(wpm) = opts.wpm
            && (!wpm.is_finite() || wpm <= 0.0)
        {
            return Err(FrameError::InvalidOptions(
                "wpm must be a finite positive number".to_string(),
            ));
        }

        let started = Instant::now();
        let resolved = self.resolve_frame_async(target).await?;
        self.pause_frame_ambient_humanize(&resolved);
        self.await_frame_selector_if_requested(&resolved, selector, timeout)
            .await?;

        let dispatch_budget = if opts.humanize {
            timeout
                .unwrap_or(ACTION_DISPATCH_DEADLINE)
                .max(Duration::from_secs(3))
        } else {
            timeout.unwrap_or(ACTION_DISPATCH_DEADLINE)
        };
        let guard = V8ActionGuard::new(self.frame_isolate_handle(&resolved), dispatch_budget);

        let geom = self.with_frame_scope(&resolved, |scope| {
            actions::resolve_target_geometry(scope, selector, opts.humanize)
        })??;

        if opts.humanize && !geom.already_focused && !guard.was_fired() {
            let _ = self
                .run_frame_mouse_stroke(&resolved, geom.x, geom.y, geom.width)
                .await?;
            if !guard.was_fired() {
                let _ = self.with_frame_scope(&resolved, |scope| {
                    actions::dispatch_click_sequence(scope, selector, geom.x, geom.y, 0, 1)
                })??;
            }
        }

        let mut value_length = if guard.was_fired() {
            0
        } else {
            self.with_frame_scope(&resolved, |scope| {
                actions::prepare_type_target(scope, selector, opts.clear)
            })??
        };

        let typed_chars = opts.text.chars().count();
        if !guard.was_fired() && typed_chars <= CHAR_BY_CHAR_LIMIT {
            let key_steps = self.with_frame_scope(&resolved, |scope| {
                actions::plan_keystrokes(scope, &opts.text, opts.wpm, opts.humanize)
            })?;
            for (idx, (ch, pre_ms, hold_ms)) in key_steps.into_iter().enumerate() {
                if guard.was_fired() {
                    break;
                }
                let wait_ms = pre_ms.saturating_add(hold_ms);
                if wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                } else if idx > 0 && idx % 16 == 0 {
                    tokio::task::yield_now().await;
                }
                if guard.was_fired() {
                    break;
                }
                value_length = self.with_frame_scope(&resolved, |scope| {
                    actions::dispatch_type_char(scope, selector, ch)
                })??;
            }
        } else if !guard.was_fired() {
            for chunk in chunk_str_by_chars(&opts.text, BULK_TYPE_CHUNK_CHARS) {
                if guard.was_fired() {
                    break;
                }
                value_length = self.with_frame_scope(&resolved, |scope| {
                    actions::dispatch_type_chunk(scope, selector, chunk)
                })??;
                tokio::task::yield_now().await;
            }
        }

        let submitted = if opts.press_enter && !guard.was_fired() {
            self.with_frame_scope(&resolved, |scope| {
                actions::dispatch_enter_and_submit(scope, selector)
            })??
        } else {
            false
        };

        if !guard.was_fired() {
            self.pump_frame_event_loop(&resolved, Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        if timed_out {
            return Err(FrameError::WaitTimeout(format!(
                "frame type_text event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(TypeResult {
            typed_chars,
            selector: selector.to_string(),
            value_length,
            duration_ms: started.elapsed().as_millis() as u64,
            submitted,
        })
    }

    /// Scroll the target `<iframe>`'s window or a scrollable container inside it
    /// with inertia-curved trusted `wheel` and `scroll` events.
    pub async fn frame_scroll(
        &mut self,
        target: &FrameTarget,
        opts: &ScrollOptions,
    ) -> Result<ScrollResult, FrameError> {
        if !opts.delta_x.is_finite() || !opts.delta_y.is_finite() {
            return Err(FrameError::InvalidOptions(
                "delta_x and delta_y must be finite numbers".to_string(),
            ));
        }
        if opts.to_top && opts.to_bottom {
            return Err(FrameError::InvalidOptions(
                "to_top and to_bottom cannot both be true".to_string(),
            ));
        }
        let selector = match opts.selector.as_deref() {
            Some(s) => Some(validate_selector(s)?),
            None => None,
        };

        let started = Instant::now();
        let resolved = self.resolve_frame_async(target).await?;
        self.pause_frame_ambient_humanize(&resolved);

        let initial = self.with_frame_scope(&resolved, |scope| {
            actions::read_scroll_metrics(scope, selector)
        })??;

        let target_dx = opts.delta_x;
        let target_dy = if opts.to_top {
            -initial.scroll_y
        } else if opts.to_bottom {
            initial.max_scroll_y - initial.scroll_y
        } else {
            opts.delta_y
        };

        let steps = self.with_frame_scope(&resolved, |scope| {
            actions::plan_scroll_steps(scope, target_dx, target_dy, opts.humanize)
        })?;
        let step_count = steps.len();

        let guard = V8ActionGuard::new(
            self.frame_isolate_handle(&resolved),
            ACTION_DISPATCH_DEADLINE,
        );
        for (dx, dy, sleep_ms) in steps {
            if guard.was_fired() {
                break;
            }
            if sleep_ms > 0 {
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            }
            if guard.was_fired() {
                break;
            }
            self.with_frame_scope(&resolved, |scope| {
                actions::dispatch_scroll_step(scope, selector, dx, dy)
            })??;
            if !guard.was_fired() {
                self.pump_frame_event_loop(&resolved, Duration::from_millis(15))
                    .await;
            }
        }
        let timed_out = guard.finish();
        if timed_out {
            return Err(FrameError::WaitTimeout(format!(
                "frame scroll event handler timed out after {}ms",
                ACTION_DISPATCH_DEADLINE.as_millis()
            )));
        }

        let final_metrics = self.with_frame_scope(&resolved, |scope| {
            actions::read_scroll_metrics(scope, selector)
        })??;

        Ok(ScrollResult {
            scroll_x: final_metrics.scroll_x,
            scroll_y: final_metrics.scroll_y,
            max_scroll_y: final_metrics.max_scroll_y,
            steps: step_count,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Wait until a CSS `selector`, JS `function`, and/or `network_idle_ms`
    /// predicate is satisfied inside the target `<iframe>`, preserving both the
    /// parent page and target frame cleanly on timeout.
    pub async fn frame_wait_for(
        &mut self,
        target: &FrameTarget,
        opts: &WaitForOptions,
    ) -> Result<WaitForResult, FrameError> {
        let frame = self.resolve_frame_async(target).await?;
        self.wait_for_conditions(Some(&frame), opts).await
    }
}
