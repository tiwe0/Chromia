//! High-level interaction methods (`click`, `type_text`, `scroll`, `wait_for`,
//! `hover`, `press`, `select_option`, and per-tab `tab_*` variants) on
//! [`InstanceHandle`] and [`InstanceManager`].
//!
//! Kept in a dedicated submodule so `handle.rs` and `mod.rs` stay strictly
//! below the 800-line ceiling.

use crate::host::HostError;
use crate::host::manager::{InstanceHandle, InstanceManager};
use crate::page_interact::{
    ClickOptions, ClickResult, HoverOptions, HoverResult, PressOptions, PressResult, ScrollOptions,
    ScrollResult, SelectOptionOptions, SelectOptionResult, TypeOptions, TypeResult, WaitForOptions,
    WaitForResult,
};

impl InstanceHandle {
    /// Click an element matching `opts.selector` on this instance's active tab
    /// using the native Rust Σ-Λ humanize engine.
    pub async fn click(&self, opts: ClickOptions) -> Result<ClickResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.click(opts).await
    }

    /// Type text into an element matching `opts.selector` on this instance's
    /// active tab using native Rust Σ-Λ keystroke timings.
    pub async fn type_text(&self, opts: TypeOptions) -> Result<TypeResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.type_text(opts).await
    }

    /// Scroll the window or a target element on this instance's active tab.
    pub async fn scroll(&self, opts: ScrollOptions) -> Result<ScrollResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.scroll(opts).await
    }

    /// Wait for a selector, JS predicate, and/or network idle window on this
    /// instance's active tab without destroying the live page on timeout.
    pub async fn wait_for(&self, opts: WaitForOptions) -> Result<WaitForResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.wait_for(opts).await
    }

    /// Move the pointer onto an element matching `opts.selector` on this
    /// instance's active tab using native Rust Σ-Λ pointer kinematics.
    pub async fn hover(&self, opts: HoverOptions) -> Result<HoverResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.hover(opts).await
    }

    /// Dispatch a trusted keyboard key or modifier shortcut chord on this
    /// instance's active tab.
    pub async fn press(&self, opts: PressOptions) -> Result<PressResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.press(opts).await
    }

    /// Select one or more enabled `<option>` elements inside a `<select>`
    /// matching `opts.selector` on this instance's active tab.
    pub async fn select_option(
        &self,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.select_option(opts).await
    }

    /// Click an element matching `opts.selector` inside `tab_id`.
    pub async fn tab_click(
        &self,
        tab_id: &str,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.require_tab(tab_id)?.click(opts).await
    }

    /// Type text into an element matching `opts.selector` inside `tab_id`.
    pub async fn tab_type_text(
        &self,
        tab_id: &str,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        self.require_tab(tab_id)?.type_text(opts).await
    }

    /// Scroll the window or a target element inside `tab_id`.
    pub async fn tab_scroll(
        &self,
        tab_id: &str,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        self.require_tab(tab_id)?.scroll(opts).await
    }

    /// Wait for a selector, JS predicate, and/or network idle window inside
    /// `tab_id` without destroying the live page on timeout.
    pub async fn tab_wait_for(
        &self,
        tab_id: &str,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        self.require_tab(tab_id)?.wait_for(opts).await
    }

    /// Move the pointer onto an element matching `opts.selector` inside `tab_id`.
    pub async fn tab_hover(
        &self,
        tab_id: &str,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.require_tab(tab_id)?.hover(opts).await
    }

    /// Dispatch a trusted keyboard key or modifier shortcut chord inside `tab_id`.
    pub async fn tab_press(
        &self,
        tab_id: &str,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        self.require_tab(tab_id)?.press(opts).await
    }

    /// Select one or more enabled `<option>` elements inside a `<select>` in `tab_id`.
    pub async fn tab_select_option(
        &self,
        tab_id: &str,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        self.require_tab(tab_id)?.select_option(opts).await
    }
}

impl InstanceManager {
    /// Click an element matching `opts.selector` on `instance_id`'s active tab.
    pub async fn click(
        &self,
        instance_id: &str,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.require_instance(instance_id)?.click(opts).await
    }

    /// Type text into an element matching `opts.selector` on `instance_id`'s
    /// active tab.
    pub async fn type_text(
        &self,
        instance_id: &str,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        self.require_instance(instance_id)?.type_text(opts).await
    }

    /// Scroll the window or a target element on `instance_id`'s active tab.
    pub async fn scroll(
        &self,
        instance_id: &str,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        self.require_instance(instance_id)?.scroll(opts).await
    }

    /// Wait for a selector, JS predicate, and/or network idle window on
    /// `instance_id`'s active tab.
    pub async fn wait_for(
        &self,
        instance_id: &str,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        self.require_instance(instance_id)?.wait_for(opts).await
    }

    /// Move the pointer onto an element matching `opts.selector` on
    /// `instance_id`'s active tab.
    pub async fn hover(
        &self,
        instance_id: &str,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.require_instance(instance_id)?.hover(opts).await
    }

    /// Dispatch a trusted keyboard key or modifier shortcut chord on
    /// `instance_id`'s active tab.
    pub async fn press(
        &self,
        instance_id: &str,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        self.require_instance(instance_id)?.press(opts).await
    }

    /// Select one or more enabled `<option>` elements inside a `<select>` on
    /// `instance_id`'s active tab.
    pub async fn select_option(
        &self,
        instance_id: &str,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        self.require_instance(instance_id)?
            .select_option(opts)
            .await
    }

    /// Click an element matching `opts.selector` in `tab_id` inside `instance_id`.
    pub async fn tab_click(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.require_instance(instance_id)?
            .tab_click(tab_id, opts)
            .await
    }

    /// Type text into an element matching `opts.selector` in `tab_id` inside
    /// `instance_id`.
    pub async fn tab_type_text(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        self.require_instance(instance_id)?
            .tab_type_text(tab_id, opts)
            .await
    }

    /// Scroll the window or a target element in `tab_id` inside `instance_id`.
    pub async fn tab_scroll(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        self.require_instance(instance_id)?
            .tab_scroll(tab_id, opts)
            .await
    }

    /// Wait for a selector, JS predicate, and/or network idle window in `tab_id`
    /// inside `instance_id`.
    pub async fn tab_wait_for(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        self.require_instance(instance_id)?
            .tab_wait_for(tab_id, opts)
            .await
    }

    /// Move the pointer onto an element matching `opts.selector` in `tab_id`
    /// inside `instance_id`.
    pub async fn tab_hover(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.require_instance(instance_id)?
            .tab_hover(tab_id, opts)
            .await
    }

    /// Dispatch a trusted keyboard key or modifier shortcut chord in `tab_id`
    /// inside `instance_id`.
    pub async fn tab_press(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        self.require_instance(instance_id)?
            .tab_press(tab_id, opts)
            .await
    }

    /// Select one or more enabled `<option>` elements inside a `<select>` in
    /// `tab_id` inside `instance_id`.
    pub async fn tab_select_option(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        self.require_instance(instance_id)?
            .tab_select_option(tab_id, opts)
            .await
    }
}
