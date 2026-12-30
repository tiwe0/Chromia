//! Wave I advanced interaction actions (`frame_hover`, `frame_press`,
//! `frame_select_option`) targeting a resolved same-origin or cross-origin
//! `<iframe>` via [`crate::page_frames::ResolvedFrame`].

use std::time::{Duration, Instant};

use crate::page::Page;
use crate::page_files::{SetInputFilesOptions, SetInputFilesResult, inject_files_in_scope};
use crate::page_frames::{FrameError, FrameTarget};
use crate::page_frames_actions::{
    ACTION_DISPATCH_DEADLINE, validate_selector, validate_timeout_ms,
};
use crate::page_interact::{
    HoverOptions, HoverResult, MAX_PRESS_REPEAT, PressOptions, PressResult, SelectOptionOptions,
    SelectOptionResult,
};
use crate::page_spa::V8ActionGuard;
use crate::stealth::humanize::{actions, actions_advanced};

impl Page {
    /// Move the pointer onto the element matching `opts.selector` inside the
    /// target `<iframe>` using native Σ-Λ kinematics, firing trusted pointer/
    /// mouse transitions, updating CSS `:hover`, and returning viewport
    /// coordinates offset by the iframe's bounding rect.
    pub async fn frame_hover(
        &mut self,
        target: &FrameTarget,
        opts: &HoverOptions,
    ) -> Result<HoverResult, FrameError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;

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

        let tag_name = if guard.was_fired() {
            String::new()
        } else {
            self.with_frame_scope(&resolved, |scope| {
                actions_advanced::dispatch_hover_sequence(scope, selector, geom.x, geom.y)
            })??
        };

        if !guard.was_fired() {
            self.pump_frame_event_loop(&resolved, Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        if timed_out {
            return Err(FrameError::WaitTimeout(format!(
                "frame hover event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(HoverResult {
            hovered: true,
            selector: selector.to_string(),
            x: offset_x + geom.x,
            y: offset_y + geom.y,
            tag_name,
            trajectory_points,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Press a key or shortcut chord (e.g. `"Control+A"`, `"Enter"`, `"Tab"`,
    /// `" "`, `"Escape"`) inside the target `<iframe>` with trusted
    /// `KeyboardEvent`s and native browser default actions.
    pub async fn frame_press(
        &mut self,
        target: &FrameTarget,
        opts: &PressOptions,
    ) -> Result<PressResult, FrameError> {
        if opts.repeat == 0 || opts.repeat > MAX_PRESS_REPEAT {
            return Err(FrameError::InvalidOptions(format!(
                "repeat must be between 1 and {MAX_PRESS_REPEAT}"
            )));
        }
        let chord = actions_advanced::parse_key_chord(&opts.key, &opts.modifiers)
            .map_err(FrameError::InvalidOptions)?;
        let selector = match opts.selector.as_deref() {
            Some(s) => Some(validate_selector(s)?),
            None => None,
        };
        let timeout = validate_timeout_ms(opts.timeout_ms)?;

        let started = Instant::now();
        let resolved = self.resolve_frame_async(target).await?;
        self.pause_frame_ambient_humanize(&resolved);
        if let Some(sel) = selector {
            self.await_frame_selector_if_requested(&resolved, sel, timeout)
                .await?;
        }

        let dispatch_budget = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(self.frame_isolate_handle(&resolved), dispatch_budget);

        let mut target_tag = if guard.was_fired() {
            String::new()
        } else {
            self.with_frame_scope(&resolved, |scope| {
                actions_advanced::prepare_press_target(scope, selector)
            })??
        };

        if !guard.was_fired() {
            self.with_frame_scope(&resolved, |scope| {
                actions_advanced::dispatch_modifiers_down(scope, selector, &chord.modifiers)
            })??;
        }

        let mut submitted = false;
        let follow_active = chord.main.key == "Tab";
        let step_delay_ms = if opts.humanize && opts.repeat > 1 {
            (400 / u64::from(opts.repeat)).clamp(15, 45)
        } else {
            0
        };
        for idx in 0..opts.repeat {
            if guard.was_fired() {
                break;
            }
            if idx > 0 && step_delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(step_delay_ms)).await;
            }
            if guard.was_fired() {
                break;
            }
            let step_sel = if follow_active && idx > 0 {
                None
            } else {
                selector
            };
            let (step_sub, tag) = self.with_frame_scope(&resolved, |scope| {
                actions_advanced::dispatch_press_step(scope, step_sel, &chord, idx > 0)
            })??;
            submitted |= step_sub;
            if !tag.is_empty() {
                target_tag = tag;
            }
        }

        if !guard.was_fired() {
            let up_sel = if follow_active { None } else { selector };
            let _ = self.with_frame_scope(&resolved, |scope| {
                actions_advanced::dispatch_modifiers_up(scope, up_sel, &chord.modifiers)
            });
            self.pump_frame_event_loop(&resolved, Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        if timed_out {
            return Err(FrameError::WaitTimeout(format!(
                "frame press event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(PressResult {
            key: chord.main.key,
            code: chord.main.code,
            modifiers: chord.modifiers,
            target_tag,
            repeat: opts.repeat,
            duration_ms: started.elapsed().as_millis() as u64,
            submitted,
        })
    }

    /// Select one or more `<option>` elements inside a `<select>` matching
    /// `opts.selector` inside the target `<iframe>` by value, label, and/or
    /// index, firing trusted `input` and `change` events.
    pub async fn frame_select_option(
        &mut self,
        target: &FrameTarget,
        opts: &SelectOptionOptions,
    ) -> Result<SelectOptionResult, FrameError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        if opts.values.is_empty() && opts.labels.is_empty() && opts.indices.is_empty() {
            return Err(FrameError::InvalidOptions(
                "at least one of values, labels, or indices must be provided".to_string(),
            ));
        }

        let resolved = self.resolve_frame_async(target).await?;
        self.pause_frame_ambient_humanize(&resolved);
        self.await_frame_selector_if_requested(&resolved, selector, timeout)
            .await?;

        let dispatch_budget = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(self.frame_isolate_handle(&resolved), dispatch_budget);

        let res = if guard.was_fired() {
            SelectOptionResult {
                selector: selector.to_string(),
                selected_values: Vec::new(),
                selected_labels: Vec::new(),
                selected_indices: Vec::new(),
            }
        } else {
            self.with_frame_scope(&resolved, |scope| {
                actions_advanced::dispatch_select_option(scope, selector, opts)
            })??
        };

        if !guard.was_fired() {
            self.pump_frame_event_loop(&resolved, Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        if timed_out {
            return Err(FrameError::WaitTimeout(format!(
                "frame select_option event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(res)
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `opts.selector` inside the target
    /// `<iframe>` (or clear it when `opts.files` is empty), updating
    /// `input.value` to `C:\fakepath\<first_basename>` and firing trusted
    /// `input` and `change` events guarded by `V8ActionGuard`.
    pub async fn frame_set_input_files(
        &mut self,
        target: &FrameTarget,
        opts: &SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, FrameError> {
        let (selector, decoded, timeout, total_bytes) =
            opts.validate_and_decode().map_err(FrameError::from)?;
        let file_count = decoded.len();
        let file_names: Vec<String> = decoded.iter().map(|f| f.name.clone()).collect();

        let resolved = self.resolve_frame_async(target).await?;
        self.pause_frame_ambient_humanize(&resolved);
        self.await_frame_selector_if_requested(&resolved, &selector, timeout)
            .await?;

        let dispatch_budget = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(self.frame_isolate_handle(&resolved), dispatch_budget);

        let inject_res = if guard.was_fired() {
            Ok(())
        } else {
            self.with_frame_scope(&resolved, |scope| {
                inject_files_in_scope(scope, &selector, decoded)
            })?
            .map_err(FrameError::from)
        };

        if let Err(err) = inject_res {
            let timed_out = guard.finish();
            if timed_out {
                return Err(FrameError::WaitTimeout(format!(
                    "frame set_input_files event handler timed out after {}ms",
                    dispatch_budget.as_millis()
                )));
            }
            return Err(err);
        }

        if !guard.was_fired() {
            self.pump_frame_event_loop(&resolved, Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        if timed_out {
            return Err(FrameError::WaitTimeout(format!(
                "frame set_input_files event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(SetInputFilesResult {
            selector,
            file_count,
            file_names,
            total_bytes,
        })
    }
}
