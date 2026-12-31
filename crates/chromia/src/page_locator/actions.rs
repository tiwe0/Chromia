//! Native Rust/V8 Σ-Λ interaction actions (`locator_click`, `locator_hover`,
//! `locator_type`, `locator_press`, `locator_select_option`,
//! `locator_wait_for`, `handle_click`, `handle_hover`) on [`Page`].
//!
//! Reuses 100% of `stealth::humanize::{actions, actions_advanced}` with zero
//! JS `eval`, zero `unsafe`, and full main-frame + same-origin + cross-origin
//! iframe dispatch via [`crate::page_frames_locator::LocatorRealm`].

use std::time::{Duration, Instant};

use deno_core::v8;

use crate::page::Page;
use crate::page_frames_locator::LocatorRealm;
use crate::page_interact::{
    ACTION_DISPATCH_DEADLINE, ClickResult, DEFAULT_WAIT_FOR_TIMEOUT_MS, MAX_INTERACT_TIMEOUT_MS,
    MAX_TYPE_TEXT_LEN, MouseButton, TypeResult, WaitForResult,
};
use crate::page_interact_advanced::{
    HoverResult, MAX_PRESS_REPEAT, PressResult, SelectOptionOptions, SelectOptionResult,
};
use crate::page_locator::{
    ElementHandle, LocatorClickOptions, LocatorError, LocatorHoverOptions, LocatorPressOptions,
    LocatorQuery, LocatorSelectOptions, LocatorTypeOptions, LocatorWaitOptions, LocatorWaitState,
};
use crate::page_locator::{handle, resolve};
use crate::page_spa::V8ActionGuard;
use crate::stealth::humanize::actions::{self, ActionError};
use crate::stealth::humanize::actions_advanced;

const CHAR_BY_CHAR_LIMIT: usize = 512;
const BULK_TYPE_CHUNK_CHARS: usize = 1_024;

fn button_dom_code(button: MouseButton) -> i32 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

fn validate_timeout_ms(timeout_ms: Option<u64>) -> Result<Option<Duration>, LocatorError> {
    match timeout_ms {
        None => Ok(None),
        Some(0) => Err(LocatorError::InvalidOptions(
            "timeout_ms must be greater than 0".to_string(),
        )),
        Some(ms) if ms > MAX_INTERACT_TIMEOUT_MS => Err(LocatorError::InvalidOptions(format!(
            "timeout_ms must not exceed {MAX_INTERACT_TIMEOUT_MS}"
        ))),
        Some(ms) => Ok(Some(Duration::from_millis(ms))),
    }
}

fn map_action_err(err: ActionError) -> LocatorError {
    match err {
        ActionError::InvalidSelector(msg) => LocatorError::InvalidOptions(msg),
        ActionError::NotFound(msg) => LocatorError::NotFound(msg),
        ActionError::Engine(msg) => LocatorError::Engine(msg),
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

fn check_locator_wait_state(
    scope: &mut v8::PinScope,
    query: &LocatorQuery,
    state: LocatorWaitState,
) -> Result<bool, LocatorError> {
    let matches = resolve::resolve_locator_all(scope, query)?;
    let check_strict = |len: usize| -> Result<(), LocatorError> {
        if query.strict && len > 1 {
            return Err(LocatorError::StrictModeViolation {
                count: len,
                selector: query.describe(),
            });
        }
        Ok(())
    };
    match state {
        LocatorWaitState::Attached => {
            if matches.is_empty() {
                return Ok(false);
            }
            check_strict(matches.len())?;
            Ok(true)
        }
        LocatorWaitState::Detached => Ok(matches.is_empty()),
        LocatorWaitState::Visible => {
            if matches.is_empty() {
                return Ok(false);
            }
            check_strict(matches.len())?;
            Ok(resolve::is_element_visible(scope, matches[0]))
        }
        LocatorWaitState::Hidden => {
            if matches.is_empty() {
                return Ok(true);
            }
            check_strict(matches.len())?;
            Ok(!resolve::is_element_visible(scope, matches[0]))
        }
    }
}

fn dispatch_budget_for(timeout: Option<Duration>, humanize: bool, floor_secs: u64) -> Duration {
    let base = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
    if humanize {
        base.max(Duration::from_secs(floor_secs))
    } else {
        base
    }
}

impl Page {
    async fn await_locator_state_in_realm(
        &mut self,
        realm: &LocatorRealm,
        query: &LocatorQuery,
        state: LocatorWaitState,
        timeout: Duration,
        not_found_err: bool,
    ) -> Result<u64, LocatorError> {
        let t0 = Instant::now();
        let mut guard = (!timeout.is_zero())
            .then(|| V8ActionGuard::new(self.locator_isolate_handle(realm), timeout));
        loop {
            if self.try_in_locator_scope(realm, |s| check_locator_wait_state(s, query, state))? {
                let _ = guard.take().is_some_and(V8ActionGuard::finish);
                self.cancel_locator_terminate(realm);
                return Ok(t0.elapsed().as_millis() as u64);
            }
            let rem = timeout.saturating_sub(t0.elapsed());
            if rem.is_zero() || guard.as_ref().is_some_and(V8ActionGuard::was_fired) {
                let _ = guard.take().is_some_and(V8ActionGuard::finish);
                self.cancel_locator_terminate(realm);
                if self
                    .try_in_locator_scope(realm, |s| check_locator_wait_state(s, query, state))?
                {
                    return Ok(t0.elapsed().as_millis() as u64);
                }
                return if not_found_err {
                    Err(LocatorError::NotFound(format!(
                        "locator '{}' matched 0 elements within {}ms",
                        query.describe(),
                        timeout.as_millis()
                    )))
                } else {
                    Err(LocatorError::WaitTimeout(format!(
                        "locator '{}' did not reach {:?} within {}ms",
                        query.describe(),
                        state,
                        timeout.as_millis()
                    )))
                };
            }
            let tick_t0 = Instant::now();
            self.pump_locator_event_loop(realm, Duration::from_millis(50).min(rem))
                .await;
            let elapsed = tick_t0.elapsed();
            let rem_after = timeout.saturating_sub(t0.elapsed());
            if elapsed < Duration::from_millis(20) && !rem_after.is_zero() {
                tokio::time::sleep(
                    Duration::from_millis(20)
                        .saturating_sub(elapsed)
                        .min(rem_after),
                )
                .await;
            } else {
                tokio::task::yield_now().await;
            }
        }
    }

    async fn await_locator_if_requested(
        &mut self,
        realm: &LocatorRealm,
        query: &LocatorQuery,
        timeout: Option<Duration>,
    ) -> Result<(), LocatorError> {
        if let Some(budget) = timeout {
            self.await_locator_state_in_realm(
                realm,
                query,
                LocatorWaitState::Attached,
                budget,
                true,
            )
            .await?;
        }
        Ok(())
    }

    async fn run_handle_click(
        &mut self,
        realm: &LocatorRealm,
        target: &ElementHandle,
        label: String,
        opts: &LocatorClickOptions,
        timeout: Option<Duration>,
    ) -> Result<ClickResult, LocatorError> {
        let started = Instant::now();
        let (offset_x, offset_y) = realm.viewport_offset();
        let dispatch_budget = dispatch_budget_for(timeout, opts.humanize, 2);
        let guard = V8ActionGuard::new(self.locator_isolate_handle(realm), dispatch_budget);

        let geom = self.try_in_locator_scope(realm, |scope| {
            let el = handle::validate_element_handle(scope, target)?;
            Ok(actions::resolve_target_geometry_on_element(
                scope,
                el,
                opts.humanize,
            ))
        })?;
        let trajectory_points = if opts.humanize && !guard.was_fired() {
            self.run_locator_mouse_stroke(realm, geom.x, geom.y, geom.width)
                .await?
        } else {
            0
        };

        let prev_nav = self.take_locator_pending_nav(realm);
        let tag_name = if guard.was_fired() {
            String::new()
        } else {
            self.try_in_locator_scope(realm, |scope| {
                let el = handle::validate_element_handle(scope, target)?;
                Ok(actions::dispatch_click_sequence_on_element(
                    scope,
                    el,
                    geom.x,
                    geom.y,
                    button_dom_code(opts.button),
                    opts.click_count,
                ))
            })?
        };

        if !guard.was_fired() {
            self.pump_locator_event_loop(realm, Duration::from_millis(60))
                .await;
        }
        if guard.finish() {
            if let Some(old) = prev_nav
                && !self.locator_nav_pending(realm)
            {
                self.set_locator_pending_nav(realm, old);
            }
            return Err(LocatorError::WaitTimeout(format!(
                "click event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }
        let navigated = self.locator_nav_pending(realm);
        if !navigated && let Some(old) = prev_nav {
            self.set_locator_pending_nav(realm, old);
        }

        Ok(ClickResult {
            clicked: true,
            selector: label,
            x: offset_x + geom.x,
            y: offset_y + geom.y,
            tag_name,
            trajectory_points,
            duration_ms: started.elapsed().as_millis() as u64,
            navigated,
        })
    }

    async fn run_handle_hover(
        &mut self,
        realm: &LocatorRealm,
        target: &ElementHandle,
        label: String,
        opts: &LocatorHoverOptions,
        timeout: Option<Duration>,
    ) -> Result<HoverResult, LocatorError> {
        let started = Instant::now();
        let (offset_x, offset_y) = realm.viewport_offset();
        let dispatch_budget = dispatch_budget_for(timeout, opts.humanize, 2);
        let guard = V8ActionGuard::new(self.locator_isolate_handle(realm), dispatch_budget);

        let geom = self.try_in_locator_scope(realm, |scope| {
            let el = handle::validate_element_handle(scope, target)?;
            Ok(actions::resolve_target_geometry_on_element(
                scope,
                el,
                opts.humanize,
            ))
        })?;
        let trajectory_points = if opts.humanize && !guard.was_fired() {
            self.run_locator_mouse_stroke(realm, geom.x, geom.y, geom.width)
                .await?
        } else {
            0
        };
        let tag_name = if guard.was_fired() {
            String::new()
        } else {
            self.try_in_locator_scope(realm, |scope| {
                let el = handle::validate_element_handle(scope, target)?;
                Ok(actions_advanced::dispatch_hover_sequence_on_element(
                    scope, el, geom.x, geom.y,
                ))
            })?
        };
        if !guard.was_fired() {
            self.pump_locator_event_loop(realm, Duration::from_millis(60))
                .await;
        }
        if guard.finish() {
            return Err(LocatorError::WaitTimeout(format!(
                "hover event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }
        Ok(HoverResult {
            hovered: true,
            selector: label,
            x: offset_x + geom.x,
            y: offset_y + geom.y,
            tag_name,
            trajectory_points,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Click the element matching `query` via native Σ-Λ mouse kinematics.
    pub async fn locator_click(
        &mut self,
        query: &LocatorQuery,
        opts: &LocatorClickOptions,
    ) -> Result<ClickResult, LocatorError> {
        query.validate()?;
        if opts.click_count == 0 || opts.click_count > 3 {
            return Err(LocatorError::InvalidOptions(
                "click_count must be between 1 and 3".to_string(),
            ));
        }
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.pause_locator_ambient_humanize(&realm);
        self.await_locator_if_requested(&realm, query, timeout)
            .await?;

        // Pin the resolved element once so multi-step mouse strokes never lose
        // a `has_text` / `visible_only` target if hover listeners mutate it.
        let target = self.try_in_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            handle::mint_element_handle(scope, el, query.frame.clone())
        })?;
        self.run_handle_click(&realm, &target, query.describe(), opts, timeout)
            .await
    }

    /// Click a validated live [`ElementHandle`] via native Σ-Λ mouse kinematics.
    pub async fn handle_click(
        &mut self,
        target: &ElementHandle,
        opts: &LocatorClickOptions,
    ) -> Result<ClickResult, LocatorError> {
        if opts.click_count == 0 || opts.click_count > 3 {
            return Err(LocatorError::InvalidOptions(
                "click_count must be between 1 and 3".to_string(),
            ));
        }
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        let realm = self.resolve_locator_realm(target.frame.as_ref()).await?;
        self.pause_locator_ambient_humanize(&realm);

        self.run_handle_click(
            &realm,
            target,
            format!("handle#{}", target.id),
            opts,
            timeout,
        )
        .await
    }

    /// Move the pointer onto the element matching `query` via native Σ-Λ
    /// kinematics, firing trusted hover/enter/move events and updating `:hover`.
    pub async fn locator_hover(
        &mut self,
        query: &LocatorQuery,
        opts: &LocatorHoverOptions,
    ) -> Result<HoverResult, LocatorError> {
        query.validate()?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.pause_locator_ambient_humanize(&realm);
        self.await_locator_if_requested(&realm, query, timeout)
            .await?;

        let target = self.try_in_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            handle::mint_element_handle(scope, el, query.frame.clone())
        })?;
        self.run_handle_hover(&realm, &target, query.describe(), opts, timeout)
            .await
    }

    /// Move the pointer onto a validated live [`ElementHandle`] via native Σ-Λ
    /// kinematics.
    pub async fn handle_hover(
        &mut self,
        target: &ElementHandle,
        opts: &LocatorHoverOptions,
    ) -> Result<HoverResult, LocatorError> {
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        let realm = self.resolve_locator_realm(target.frame.as_ref()).await?;
        self.pause_locator_ambient_humanize(&realm);

        self.run_handle_hover(
            &realm,
            target,
            format!("handle#{}", target.id),
            opts,
            timeout,
        )
        .await
    }

    /// Type `opts.text` into the editable element matching `query` via native
    /// Σ-Λ keystroke pacing and React controlled-input compatibility.
    pub async fn locator_type(
        &mut self,
        query: &LocatorQuery,
        opts: &LocatorTypeOptions,
    ) -> Result<TypeResult, LocatorError> {
        query.validate()?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        if opts.text.len() > MAX_TYPE_TEXT_LEN {
            return Err(LocatorError::InvalidOptions(format!(
                "text length must not exceed {MAX_TYPE_TEXT_LEN} bytes"
            )));
        }
        if let Some(wpm) = opts.wpm
            && (!wpm.is_finite() || wpm <= 0.0)
        {
            return Err(LocatorError::InvalidOptions(
                "wpm must be a finite positive number".to_string(),
            ));
        }

        let started = Instant::now();
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.pause_locator_ambient_humanize(&realm);
        self.await_locator_if_requested(&realm, query, timeout)
            .await?;

        let dispatch_budget = dispatch_budget_for(timeout, opts.humanize, 3);
        let guard = V8ActionGuard::new(self.locator_isolate_handle(&realm), dispatch_budget);

        // Resolve & pin the target element ONCE before `clear` and per-char
        // typing so mutating a `has_text` element (e.g. contenteditable) never
        // causes subsequent keystrokes to fail with NotFound.
        let (target, geom) = self.try_in_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            let h = handle::mint_element_handle(scope, el, query.frame.clone())?;
            let g = actions::resolve_target_geometry_on_element(scope, el, opts.humanize);
            Ok((h, g))
        })?;

        if opts.humanize && !geom.already_focused && !guard.was_fired() {
            let _ = self
                .run_locator_mouse_stroke(&realm, geom.x, geom.y, geom.width)
                .await?;
            if !guard.was_fired() {
                let _ = self.try_in_locator_scope(&realm, |scope| {
                    let el = handle::validate_element_handle(scope, &target)?;
                    Ok(actions::dispatch_click_sequence_on_element(
                        scope, el, geom.x, geom.y, 0, 1,
                    ))
                })?;
            }
        }

        let mut value_length = if guard.was_fired() {
            0
        } else {
            self.try_in_locator_scope(&realm, |scope| {
                let el = handle::validate_element_handle(scope, &target)?;
                Ok(actions::prepare_type_target_on_element(
                    scope, el, opts.clear,
                ))
            })?
        };

        let typed_chars = opts.text.chars().count();
        if !guard.was_fired() && typed_chars <= CHAR_BY_CHAR_LIMIT {
            let key_steps = self.with_locator_scope(&realm, |scope| {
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
                value_length = self.try_in_locator_scope(&realm, |scope| {
                    let el = handle::validate_element_handle(scope, &target)?;
                    Ok(actions::dispatch_type_char_on_element(scope, el, ch))
                })?;
            }
        } else if !guard.was_fired() {
            for chunk in chunk_str_by_chars(&opts.text, BULK_TYPE_CHUNK_CHARS) {
                if guard.was_fired() {
                    break;
                }
                value_length = self.try_in_locator_scope(&realm, |scope| {
                    let el = handle::validate_element_handle(scope, &target)?;
                    Ok(actions::dispatch_type_chunk_on_element(scope, el, chunk))
                })?;
                tokio::task::yield_now().await;
            }
        }

        let submitted = if opts.press_enter && !guard.was_fired() {
            self.try_in_locator_scope(&realm, |scope| {
                let el = handle::validate_element_handle(scope, &target)?;
                Ok(actions::dispatch_enter_and_submit_on_element(scope, el))
            })?
        } else {
            false
        };

        if !guard.was_fired() {
            self.pump_locator_event_loop(&realm, Duration::from_millis(60))
                .await;
        }
        if guard.finish() {
            return Err(LocatorError::WaitTimeout(format!(
                "type event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(TypeResult {
            typed_chars,
            selector: query.describe(),
            value_length,
            duration_ms: started.elapsed().as_millis() as u64,
            submitted,
        })
    }

    /// Press a key or shortcut chord (e.g. `"Control+A"`, `"Enter"`, `"Tab"`)
    /// targeting the element matching `query`.
    pub async fn locator_press(
        &mut self,
        query: &LocatorQuery,
        opts: &LocatorPressOptions,
    ) -> Result<PressResult, LocatorError> {
        query.validate()?;
        if opts.repeat == 0 || opts.repeat > MAX_PRESS_REPEAT {
            return Err(LocatorError::InvalidOptions(format!(
                "repeat must be between 1 and {MAX_PRESS_REPEAT}"
            )));
        }
        let chord = actions_advanced::parse_key_chord(&opts.key, &opts.modifiers)
            .map_err(LocatorError::InvalidOptions)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;

        let started = Instant::now();
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.pause_locator_ambient_humanize(&realm);
        self.await_locator_if_requested(&realm, query, timeout)
            .await?;

        let dispatch_budget = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(self.locator_isolate_handle(&realm), dispatch_budget);

        // Pin target once before focus & key repeats so mutating a `has_text`
        // element (e.g. repeated Backspace on contenteditable) stays bound.
        let (target, mut target_tag) = if guard.was_fired() {
            (None, String::new())
        } else {
            let (h, tag) = self.try_in_locator_scope(&realm, |scope| {
                let el = resolve::resolve_locator_one(scope, query)?;
                let h = handle::mint_element_handle(scope, el, query.frame.clone())?;
                let tag = actions_advanced::prepare_press_target_on_element(scope, el);
                Ok((h, tag))
            })?;
            (Some(h), tag)
        };

        let follow_active = chord.main.key == "Tab";
        if !guard.was_fired()
            && !chord.modifiers.is_empty()
            && let Some(ref h) = target
        {
            self.try_in_locator_scope(&realm, |scope| {
                let el = handle::validate_element_handle(scope, h)?;
                actions_advanced::with_press_target_active(scope, el, follow_active, |s| {
                    actions_advanced::dispatch_modifiers_down(s, None, &chord.modifiers)
                        .map_err(map_action_err)
                })
            })?;
        }

        let mut submitted = false;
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
            let (step_sub, tag) = self.try_in_locator_scope(&realm, |scope| {
                if follow_active && idx > 0 {
                    actions_advanced::dispatch_press_step(scope, None, &chord, true)
                        .map_err(map_action_err)
                } else if let Some(ref h) = target {
                    let el = handle::validate_element_handle(scope, h)?;
                    actions_advanced::with_press_target_active(scope, el, follow_active, |s| {
                        actions_advanced::dispatch_press_step(s, None, &chord, idx > 0)
                            .map_err(map_action_err)
                    })
                } else {
                    actions_advanced::dispatch_press_step(scope, None, &chord, idx > 0)
                        .map_err(map_action_err)
                }
            })?;
            submitted |= step_sub;
            if !tag.is_empty() {
                target_tag = tag;
            }
        }

        if !guard.was_fired() && !chord.modifiers.is_empty() {
            let _ = self.with_locator_scope(&realm, |scope| {
                actions_advanced::dispatch_modifiers_up(scope, None, &chord.modifiers)
            });
        }
        if !guard.was_fired() {
            self.pump_locator_event_loop(&realm, Duration::from_millis(60))
                .await;
        }
        if guard.finish() {
            return Err(LocatorError::WaitTimeout(format!(
                "press event handler timed out after {}ms",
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

    /// Select `<option>`(s) inside the `<select>` element matching `query`.
    pub async fn locator_select_option(
        &mut self,
        query: &LocatorQuery,
        opts: &LocatorSelectOptions,
    ) -> Result<SelectOptionResult, LocatorError> {
        query.validate()?;
        if opts.values.is_empty() && opts.labels.is_empty() && opts.indices.is_empty() {
            return Err(LocatorError::InvalidOptions(
                "select_option requires at least one of values, labels, or indices".to_string(),
            ));
        }
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.pause_locator_ambient_humanize(&realm);
        self.await_locator_if_requested(&realm, query, timeout)
            .await?;

        let dispatch_budget = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(self.locator_isolate_handle(&realm), dispatch_budget);

        let label = query.describe();
        let raw_opts = SelectOptionOptions {
            selector: label.clone(),
            values: opts.values.clone(),
            labels: opts.labels.clone(),
            indices: opts.indices.clone(),
            timeout_ms: opts.timeout_ms,
        };
        let res = self.try_in_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            actions_advanced::dispatch_select_option_on_element(scope, el, &label, &raw_opts)
                .map_err(map_action_err)
        })?;

        if !guard.was_fired() {
            self.pump_locator_event_loop(&realm, Duration::from_millis(60))
                .await;
        }
        if guard.finish() {
            return Err(LocatorError::WaitTimeout(format!(
                "select_option event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(res)
    }

    /// Wait until `query` reaches `opts.state` (`Attached`, `Detached`,
    /// `Visible`, or `Hidden`) within `opts.timeout_ms` (default 15 s).
    pub async fn locator_wait_for(
        &mut self,
        query: &LocatorQuery,
        opts: &LocatorWaitOptions,
    ) -> Result<WaitForResult, LocatorError> {
        query.validate()?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?
            .unwrap_or(Duration::from_millis(DEFAULT_WAIT_FOR_TIMEOUT_MS));
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        let elapsed_ms = self
            .await_locator_state_in_realm(&realm, query, opts.state, timeout, false)
            .await?;
        Ok(WaitForResult {
            matched: true,
            elapsed_ms,
            reason: format!("locator {:?} satisfied", opts.state),
        })
    }
}
