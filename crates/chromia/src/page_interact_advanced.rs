//! Wave I advanced high-level interaction API (`hover`, `press`,
//! `select_option`) on [`Page`], backed by native Rust/V8 Σ-Λ drivers
//! (`stealth::humanize::actions_advanced`).

use crate::page::Page;
use crate::page_interact::{
    ACTION_DISPATCH_DEADLINE, InteractError, validate_selector, validate_timeout_ms,
};
use crate::page_spa::V8ActionGuard;
use crate::stealth::humanize::{actions, actions_advanced};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Maximum repeat count accepted by [`PressOptions::repeat`].
pub const MAX_PRESS_REPEAT: u8 = 20;

fn default_true() -> bool {
    true
}

fn default_repeat() -> u8 {
    1
}

/// Parameters for [`Page::hover`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HoverOptions {
    pub selector: String,
    #[serde(default = "default_true")]
    pub humanize: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl HoverOptions {
    pub fn new(selector: impl Into<String>) -> Self {
        Self {
            selector: selector.into(),
            humanize: true,
            timeout_ms: None,
        }
    }
}

/// Result returned by [`Page::hover`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HoverResult {
    pub hovered: bool,
    pub selector: String,
    pub x: f64,
    pub y: f64,
    pub tag_name: String,
    pub trajectory_points: usize,
    pub duration_ms: u64,
}

/// Keyboard modifier key for [`PressOptions`] / [`PressResult`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum KeyModifier {
    #[serde(alias = "ctrl", alias = "Control", alias = "Ctrl")]
    Control,
    #[serde(alias = "Shift")]
    Shift,
    #[serde(alias = "option", alias = "Alt", alias = "Option")]
    Alt,
    #[serde(
        alias = "cmd",
        alias = "command",
        alias = "Meta",
        alias = "Cmd",
        alias = "Command"
    )]
    Meta,
}

/// Parameters for [`Page::press`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PressOptions {
    pub key: String,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub modifiers: Vec<KeyModifier>,
    #[serde(default = "default_repeat")]
    pub repeat: u8,
    #[serde(default = "default_true")]
    pub humanize: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl PressOptions {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            selector: None,
            modifiers: Vec::new(),
            repeat: 1,
            humanize: true,
            timeout_ms: None,
        }
    }
}

/// Result returned by [`Page::press`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PressResult {
    pub key: String,
    pub code: String,
    pub modifiers: Vec<KeyModifier>,
    pub target_tag: String,
    pub repeat: u8,
    pub duration_ms: u64,
    pub submitted: bool,
}

/// Parameters for [`Page::select_option`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelectOptionOptions {
    pub selector: String,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub indices: Vec<usize>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl SelectOptionOptions {
    pub fn by_value(selector: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            selector: selector.into(),
            values: vec![value.into()],
            labels: Vec::new(),
            indices: Vec::new(),
            timeout_ms: None,
        }
    }

    pub fn by_label(selector: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            selector: selector.into(),
            values: Vec::new(),
            labels: vec![label.into()],
            indices: Vec::new(),
            timeout_ms: None,
        }
    }

    pub fn by_index(selector: impl Into<String>, index: usize) -> Self {
        Self {
            selector: selector.into(),
            values: Vec::new(),
            labels: Vec::new(),
            indices: vec![index],
            timeout_ms: None,
        }
    }
}

/// Result returned by [`Page::select_option`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelectOptionResult {
    pub selector: String,
    pub selected_values: Vec<String>,
    pub selected_labels: Vec<String>,
    pub selected_indices: Vec<usize>,
}

impl Page {
    /// Move the pointer onto the element matching `opts.selector` using native
    /// Rust Σ-Λ kinematics, firing trusted hover/leave/enter/move events and
    /// updating DOM/CSS `:hover` state.
    pub async fn hover(&mut self, opts: &HoverOptions) -> Result<HoverResult, InteractError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;

        let started = Instant::now();
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.pause_ambient_humanize();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        self.await_selector_if_requested(selector, timeout).await?;

        let dispatch_budget = if opts.humanize {
            timeout
                .unwrap_or(ACTION_DISPATCH_DEADLINE)
                .max(Duration::from_secs(2))
        } else {
            timeout.unwrap_or(ACTION_DISPATCH_DEADLINE)
        };
        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            dispatch_budget,
        );

        let geom = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::resolve_target_geometry(scope, selector, opts.humanize))?;

        let trajectory_points = if opts.humanize && !guard.was_fired() {
            self.run_mouse_stroke(geom.x, geom.y, geom.width).await
        } else {
            0
        };

        let tag_name = if guard.was_fired() {
            String::new()
        } else {
            self.event_loop.runtime_mut().with_scope(|scope| {
                actions_advanced::dispatch_hover_sequence(scope, selector, geom.x, geom.y)
            })?
        };

        if !guard.was_fired() {
            let _ = self
                .event_loop
                .run_until_idle(Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if timed_out {
            return Err(InteractError::WaitTimeout(format!(
                "hover event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(HoverResult {
            hovered: true,
            selector: selector.to_string(),
            x: geom.x,
            y: geom.y,
            tag_name,
            trajectory_points,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Press a key or shortcut chord (e.g. `"Control+A"`, `"Enter"`, `"Tab"`,
    /// `"Escape"`) with trusted `KeyboardEvent`s and native browser default actions.
    pub async fn press(&mut self, opts: &PressOptions) -> Result<PressResult, InteractError> {
        if opts.repeat == 0 || opts.repeat > MAX_PRESS_REPEAT {
            return Err(InteractError::InvalidOptions(format!(
                "repeat must be between 1 and {MAX_PRESS_REPEAT}"
            )));
        }
        let chord = actions_advanced::parse_key_chord(&opts.key, &opts.modifiers)
            .map_err(InteractError::InvalidOptions)?;
        let selector = match opts.selector.as_deref() {
            Some(s) => Some(validate_selector(s)?),
            None => None,
        };
        let timeout = validate_timeout_ms(opts.timeout_ms)?;

        let started = Instant::now();
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.pause_ambient_humanize();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if let Some(sel) = selector {
            self.await_selector_if_requested(sel, timeout).await?;
        }

        let dispatch_budget = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            dispatch_budget,
        );

        let mut target_tag = if guard.was_fired() {
            String::new()
        } else {
            self.event_loop
                .runtime_mut()
                .with_scope(|scope| actions_advanced::prepare_press_target(scope, selector))?
        };

        if !guard.was_fired() {
            self.event_loop.runtime_mut().with_scope(|scope| {
                actions_advanced::dispatch_modifiers_down(scope, selector, &chord.modifiers)
            })?;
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
            let (step_sub, tag) = self.event_loop.runtime_mut().with_scope(|scope| {
                actions_advanced::dispatch_press_step(scope, step_sel, &chord, idx > 0)
            })?;
            submitted |= step_sub;
            if !tag.is_empty() {
                target_tag = tag;
            }
        }

        if !guard.was_fired() {
            let up_sel = if follow_active { None } else { selector };
            let _ = self.event_loop.runtime_mut().with_scope(|scope| {
                actions_advanced::dispatch_modifiers_up(scope, up_sel, &chord.modifiers)
            });
            let _ = self
                .event_loop
                .run_until_idle(Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if timed_out {
            return Err(InteractError::WaitTimeout(format!(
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

    /// Select one or more `<option>` elements inside a `<select>` matching
    /// `opts.selector` by value, label, and/or index, firing trusted `input`
    /// and `change` events.
    pub async fn select_option(
        &mut self,
        opts: &SelectOptionOptions,
    ) -> Result<SelectOptionResult, InteractError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        if opts.values.is_empty() && opts.labels.is_empty() && opts.indices.is_empty() {
            return Err(InteractError::InvalidOptions(
                "at least one of values, labels, or indices must be provided".to_string(),
            ));
        }

        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.pause_ambient_humanize();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        self.await_selector_if_requested(selector, timeout).await?;

        let dispatch_budget = timeout.unwrap_or(ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            dispatch_budget,
        );

        let res = if guard.was_fired() {
            SelectOptionResult {
                selector: selector.to_string(),
                selected_values: Vec::new(),
                selected_labels: Vec::new(),
                selected_indices: Vec::new(),
            }
        } else {
            self.event_loop.runtime_mut().with_scope(|scope| {
                actions_advanced::dispatch_select_option(scope, selector, opts)
            })?
        };

        if !guard.was_fired() {
            let _ = self
                .event_loop
                .run_until_idle(Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if timed_out {
            return Err(InteractError::WaitTimeout(format!(
                "select_option event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(res)
    }
}

#[cfg(test)]
#[path = "page_interact_advanced_tests.rs"]
mod tests;
