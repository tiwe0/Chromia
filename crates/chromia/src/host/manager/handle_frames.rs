//! Active-tab and tab-scoped (`tab_*`) iframe enumeration, evaluation, and
//! interaction methods on [`InstanceHandle`] and [`InstanceManager`].
//!
//! Kept in a dedicated submodule so `handle.rs` and `mod.rs` stay strictly
//! below the 800-line ceiling.

use std::sync::Arc;
use std::time::Duration;

use crate::host::HostError;
use crate::host::manager::tab_handle::TabHandle;
use crate::host::manager::{InstanceHandle, InstanceManager};
use crate::page_files::{SetInputFilesOptions, SetInputFilesResult};
use crate::page_frames::{FrameInfo, FrameTarget};
use crate::page_interact::{
    ClickOptions, ClickResult, HoverOptions, HoverResult, PressOptions, PressResult, ScrollOptions,
    ScrollResult, SelectOptionOptions, SelectOptionResult, TypeOptions, TypeResult, WaitForOptions,
    WaitForResult,
};

impl InstanceHandle {
    fn require_active_tab(&self) -> Result<Arc<TabHandle>, HostError> {
        self.active_tab().ok_or(HostError::NoPage)
    }

    /// Enumerate all active iframes on this instance's active tab.
    pub async fn list_frames(&self) -> Result<Vec<FrameInfo>, HostError> {
        self.require_active_tab()?.list_frames().await
    }

    /// Evaluate JavaScript inside a targeted iframe on this instance's active tab.
    pub async fn frame_evaluate(&self, target: FrameTarget, js: &str) -> Result<String, HostError> {
        self.require_active_tab()?.frame_evaluate(target, js).await
    }

    /// Evaluate JS inside a targeted iframe on the active tab with options.
    pub async fn frame_evaluate_with_options(
        &self,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        let tab = self.require_active_tab()?;
        tab.frame_evaluate_with_options(target, js, await_promise, timeout)
            .await
    }

    /// Query `selector` text content inside a targeted iframe on the active tab.
    pub async fn frame_query_text(
        &self,
        target: FrameTarget,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        self.require_active_tab()?
            .frame_query_text(target, selector)
            .await
    }

    /// Click an element inside a targeted iframe on the active tab.
    pub async fn frame_click(
        &self,
        target: FrameTarget,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.require_active_tab()?.frame_click(target, opts).await
    }

    /// Type text into an element inside a targeted iframe on the active tab.
    pub async fn frame_type_text(
        &self,
        target: FrameTarget,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        self.require_active_tab()?
            .frame_type_text(target, opts)
            .await
    }

    /// Scroll a targeted iframe's window or container on the active tab.
    pub async fn frame_scroll(
        &self,
        target: FrameTarget,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        self.require_active_tab()?.frame_scroll(target, opts).await
    }

    /// Wait for a selector, JS predicate, or network idle inside a targeted iframe.
    pub async fn frame_wait_for(
        &self,
        target: FrameTarget,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        self.require_active_tab()?
            .frame_wait_for(target, opts)
            .await
    }

    /// Hover an element inside a targeted iframe on the active tab.
    pub async fn frame_hover(
        &self,
        target: FrameTarget,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.require_active_tab()?.frame_hover(target, opts).await
    }

    /// Press a key or shortcut chord inside a targeted iframe on the active tab.
    pub async fn frame_press(
        &self,
        target: FrameTarget,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        self.require_active_tab()?.frame_press(target, opts).await
    }

    /// Select `<option>`(s) inside a `<select>` in a targeted iframe on the active tab.
    pub async fn frame_select_option(
        &self,
        target: FrameTarget,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        self.require_active_tab()?
            .frame_select_option(target, opts)
            .await
    }

    /// Inject native WebIDL `File` / `FileList` objects into an `<input type="file">`
    /// inside a targeted iframe on the active tab.
    pub async fn frame_set_input_files(
        &self,
        target: FrameTarget,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        self.require_active_tab()?
            .frame_set_input_files(target, opts)
            .await
    }

    /// Enumerate all active iframes inside `tab_id`.
    pub async fn tab_list_frames(&self, tab_id: &str) -> Result<Vec<FrameInfo>, HostError> {
        self.require_tab(tab_id)?.list_frames().await
    }

    /// Evaluate JavaScript inside a targeted iframe in `tab_id`.
    pub async fn tab_frame_evaluate(
        &self,
        tab_id: &str,
        target: FrameTarget,
        js: &str,
    ) -> Result<String, HostError> {
        self.require_tab(tab_id)?.frame_evaluate(target, js).await
    }

    /// Evaluate JS inside a targeted iframe in `tab_id` with options.
    pub async fn tab_frame_evaluate_with_options(
        &self,
        tab_id: &str,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        let tab = self.require_tab(tab_id)?;
        tab.frame_evaluate_with_options(target, js, await_promise, timeout)
            .await
    }

    /// Query text content of `selector` inside a targeted iframe in `tab_id`.
    pub async fn tab_frame_query_text(
        &self,
        tab_id: &str,
        target: FrameTarget,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        self.require_tab(tab_id)?
            .frame_query_text(target, selector)
            .await
    }

    /// Click an element inside a targeted iframe in `tab_id`.
    pub async fn tab_frame_click(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.require_tab(tab_id)?.frame_click(target, opts).await
    }

    /// Type text into an element inside a targeted iframe in `tab_id`.
    pub async fn tab_frame_type_text(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        self.require_tab(tab_id)?
            .frame_type_text(target, opts)
            .await
    }

    /// Scroll a targeted iframe's window or container in `tab_id`.
    pub async fn tab_frame_scroll(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        self.require_tab(tab_id)?.frame_scroll(target, opts).await
    }

    /// Wait for a selector, JS predicate, or network idle in `tab_id`'s iframe.
    pub async fn tab_frame_wait_for(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        self.require_tab(tab_id)?.frame_wait_for(target, opts).await
    }

    /// Hover an element inside a targeted iframe in `tab_id`.
    pub async fn tab_frame_hover(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.require_tab(tab_id)?.frame_hover(target, opts).await
    }

    /// Press a key or shortcut chord inside a targeted iframe in `tab_id`.
    pub async fn tab_frame_press(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        self.require_tab(tab_id)?.frame_press(target, opts).await
    }

    /// Select `<option>`(s) inside a `<select>` in `tab_id`'s iframe.
    pub async fn tab_frame_select_option(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        self.require_tab(tab_id)?
            .frame_select_option(target, opts)
            .await
    }

    /// Inject native WebIDL `File` / `FileList` objects into an `<input type="file">`
    /// inside `tab_id`'s iframe.
    pub async fn tab_frame_set_input_files(
        &self,
        tab_id: &str,
        target: FrameTarget,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        self.require_tab(tab_id)?
            .frame_set_input_files(target, opts)
            .await
    }
}

impl InstanceManager {
    /// Enumerate all active iframes on `instance_id`'s active tab.
    pub async fn list_frames(&self, instance_id: &str) -> Result<Vec<FrameInfo>, HostError> {
        self.require_instance(instance_id)?.list_frames().await
    }

    /// Evaluate JavaScript inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_evaluate_with_options(
        &self,
        instance_id: &str,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        self.require_instance(instance_id)?
            .frame_evaluate_with_options(target, js, await_promise, timeout)
            .await
    }

    /// Query text content of `selector` inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_query_text(
        &self,
        instance_id: &str,
        target: FrameTarget,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        self.require_instance(instance_id)?
            .frame_query_text(target, selector)
            .await
    }

    /// Click an element inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_click(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_click(target, opts).await
    }

    /// Type text into an element inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_type_text(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_type_text(target, opts).await
    }

    /// Scroll a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_scroll(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_scroll(target, opts).await
    }

    /// Wait for a condition inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_wait_for(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_wait_for(target, opts).await
    }

    /// Hover an element inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_hover(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_hover(target, opts).await
    }

    /// Press a key or shortcut chord inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_press(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_press(target, opts).await
    }

    /// Select `<option>`(s) inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_select_option(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_select_option(target, opts).await
    }

    /// Inject native WebIDL `File` / `FileList` objects into an `<input type="file">`
    /// inside a targeted iframe on `instance_id`'s active tab.
    pub async fn frame_set_input_files(
        &self,
        instance_id: &str,
        target: FrameTarget,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.frame_set_input_files(target, opts).await
    }

    /// Enumerate all active iframes inside `tab_id` in `instance_id`.
    pub async fn tab_list_frames(
        &self,
        instance_id: &str,
        tab_id: &str,
    ) -> Result<Vec<FrameInfo>, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_list_frames(tab_id).await
    }

    /// Evaluate JavaScript inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_evaluate_with_options(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_evaluate_with_options(tab_id, target, js, await_promise, timeout)
            .await
    }

    /// Query text content of `selector` inside a targeted iframe in `tab_id`.
    pub async fn tab_frame_query_text(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_query_text(tab_id, target, selector).await
    }

    /// Click an element inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_click(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_click(tab_id, target, opts).await
    }

    /// Type text into an element inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_type_text(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_type_text(tab_id, target, opts).await
    }

    /// Scroll a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_scroll(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_scroll(tab_id, target, opts).await
    }

    /// Wait for a condition inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_wait_for(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_wait_for(tab_id, target, opts).await
    }

    /// Hover an element inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_hover(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_hover(tab_id, target, opts).await
    }

    /// Press a key or shortcut chord inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_press(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_press(tab_id, target, opts).await
    }

    /// Select `<option>`(s) inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_select_option(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_select_option(tab_id, target, opts).await
    }

    /// Inject native WebIDL `File` / `FileList` objects into an `<input type="file">`
    /// inside a targeted iframe in `tab_id` inside `instance_id`.
    pub async fn tab_frame_set_input_files(
        &self,
        instance_id: &str,
        tab_id: &str,
        target: FrameTarget,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        let inst = self.require_instance(instance_id)?;
        inst.tab_frame_set_input_files(tab_id, target, opts).await
    }
}
