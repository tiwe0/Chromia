//! Layer 1: Native V8 / DOM / Geometry / Input / AXTree CDP engine.
//!
//! Safety & stealth invariants:
//! - Zero `v8::Global` strong roots: all JS object handles and isolated world
//!   overlays live inside per-page `v8::Private` `v8::Map` slots on `globalThis`
//!   traced naturally by V8's GC and cleared on navigation/reset.
//! - Zero leaked JS globals on main `window`: isolated worlds execute inside
//!   native `v8::script_compiler::compile_function` + `v8::Proxy` overlays
//!   targeting private `world_store` objects.
//! - Zero `.js` files, zero `unsafe`, zero bare `#[allow(`, zero artificial
//!   input sleeps.

pub mod ax_tree;
pub mod dom_geom;
mod dom_geom_extra;
pub mod input;
mod input_keys;
pub mod runtime;
mod runtime_hooks;
mod runtime_page;
mod runtime_props;
mod runtime_state;
mod runtime_worlds;
pub mod types;

pub use types::{
    AXNode, AXProperty, AXValue, BoxModel, CallArgument, CallFunctionOnParams, CdpEventOut,
    CdpFrameInfo, CdpFrameTree, CdpInitScript, CdpTabCmd, CdpTabResponse, EvaluateParams,
    EvaluateResult, ExceptionDetails, ExecutionContextDesc, GetPropertiesParams,
    GetPropertiesResult, KeyEventParams, LayoutMetrics, LayoutViewport, MouseEventParams, NodeDesc,
    PropertyDescriptor, RectMetric, RemoteObject, ViewportOverride, VisualViewport,
};

use tokio::sync::mpsc;

use crate::host::HostError;
use crate::page::Page;

impl Page {
    /// Attach or detach the asynchronous CDP event sink (`BindingCalled`,
    /// `ConsoleApiCalled`, `DocumentContentUpdated`) on this live `Page` and
    /// install native V8 CDP console/document hooks when attached.
    pub fn set_cdp_event_sink(&mut self, sink: Option<mpsc::UnboundedSender<CdpEventOut>>) {
        runtime::set_page_event_sink(self, sink);
    }

    /// Initialize or update this page's default CDP execution context ID
    /// (monotonically allocated per navigation by the host tab worker).
    pub fn init_cdp_default_context(&mut self, default_context_id: i64) {
        runtime::init_page_default_context(self, default_context_id);
    }

    /// Execute a single Layer 1 [`CdpTabCmd`] directly against this live
    /// [`Page`] (also used by `tab_worker_cdp` and offline engine tests).
    pub async fn execute_cdp_cmd(&mut self, cmd: CdpTabCmd) -> Result<CdpTabResponse, HostError> {
        match cmd {
            CdpTabCmd::RuntimeEvaluate(params) => runtime::evaluate(self, &params)
                .await
                .map(CdpTabResponse::Evaluate),
            CdpTabCmd::RuntimeCallFunctionOn(params) => runtime::call_function_on(self, &params)
                .await
                .map(CdpTabResponse::Evaluate),
            CdpTabCmd::RuntimeGetProperties(params) => {
                runtime::get_properties(self, &params).map(CdpTabResponse::Properties)
            }
            CdpTabCmd::RuntimeReleaseObject { object_id } => {
                runtime::release_object(self, &object_id);
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::RuntimeReleaseObjectGroup { object_group } => {
                runtime::release_object_group(self, &object_group);
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::RuntimeAddBinding {
                name,
                execution_context_id,
                execution_context_name,
            } => {
                runtime::add_binding(
                    self,
                    &name,
                    execution_context_id,
                    execution_context_name.as_deref(),
                )?;
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::RuntimeRemoveBinding { name } => {
                runtime::remove_binding(self, &name);
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::GetExecutionContexts => Ok(CdpTabResponse::ExecutionContexts(
                runtime::list_execution_contexts(self),
            )),
            CdpTabCmd::CreateIsolatedWorld {
                frame_id: _,
                world_name,
                grant_universal_access: _,
            } => {
                let (execution_context_id, context, created) =
                    runtime::create_isolated_world(self, world_name.as_deref(), None)?;
                Ok(CdpTabResponse::IsolatedWorld {
                    execution_context_id,
                    context,
                    created,
                })
            }
            CdpTabCmd::GetLayoutMetrics => Ok(CdpTabResponse::LayoutMetrics(
                dom_geom::get_layout_metrics(self),
            )),
            CdpTabCmd::GetFrameTree => {
                Ok(CdpTabResponse::FrameTree(dom_geom::get_frame_tree(self)))
            }
            CdpTabCmd::CaptureScreenshot { format, quality } => {
                let data_base64 =
                    runtime::capture_screenshot_base64(self, format.as_deref(), quality);
                Ok(CdpTabResponse::Screenshot { data_base64 })
            }
            CdpTabCmd::SetDeviceMetricsOverride(vp) => {
                runtime::apply_viewport_override(self, Some(vp));
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::ClearDeviceMetricsOverride => {
                runtime::apply_viewport_override(self, None);
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::SetUserAgentOverride {
                user_agent,
                accept_language,
                platform,
            } => {
                runtime::apply_user_agent_override(
                    self,
                    &user_agent,
                    accept_language.as_deref(),
                    platform.as_deref(),
                );
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::DomGetDocument { depth, pierce } => {
                dom_geom::get_document(self, depth, pierce).map(CdpTabResponse::Node)
            }
            CdpTabCmd::DomDescribeNode {
                node_id,
                backend_node_id,
                object_id,
                depth,
                pierce,
            } => dom_geom::describe_node(
                self,
                node_id,
                backend_node_id,
                object_id.as_deref(),
                depth,
                pierce,
            )
            .map(CdpTabResponse::Node),
            CdpTabCmd::DomResolveNode {
                node_id,
                backend_node_id,
                object_group,
                execution_context_id,
            } => dom_geom::resolve_node(
                self,
                node_id,
                backend_node_id,
                object_group.as_deref(),
                execution_context_id,
            )
            .map(CdpTabResponse::RemoteObject),
            CdpTabCmd::DomRequestNode { object_id } => dom_geom::request_node(self, &object_id)
                .map(|node_id| CdpTabResponse::NodeId { node_id }),
            CdpTabCmd::DomQuerySelector { node_id, selector } => {
                dom_geom::query_selector(self, node_id, &selector)
                    .map(|node_id| CdpTabResponse::NodeId { node_id })
            }
            CdpTabCmd::DomQuerySelectorAll { node_id, selector } => {
                dom_geom::query_selector_all(self, node_id, &selector)
                    .map(|node_ids| CdpTabResponse::NodeIds { node_ids })
            }
            CdpTabCmd::DomGetOuterHtml {
                node_id,
                backend_node_id,
                object_id,
            } => dom_geom::get_outer_html(self, node_id, backend_node_id, object_id.as_deref())
                .map(|outer_html| CdpTabResponse::OuterHtml { outer_html }),
            CdpTabCmd::DomGetAttributes { node_id } => dom_geom::get_attributes(self, node_id)
                .map(|attributes| CdpTabResponse::Attributes { attributes }),
            CdpTabCmd::DomFocus {
                node_id,
                backend_node_id,
                object_id,
            } => {
                dom_geom::focus_node(self, node_id, backend_node_id, object_id.as_deref())?;
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::DomGetFrameOwner { frame_id } => {
                let (backend_node_id, node_id) = dom_geom::get_frame_owner(self, &frame_id)?;
                Ok(CdpTabResponse::FrameOwner {
                    backend_node_id,
                    node_id,
                })
            }
            CdpTabCmd::DomGetContentQuads {
                node_id,
                backend_node_id,
                object_id,
            } => dom_geom::get_content_quads(self, node_id, backend_node_id, object_id.as_deref())
                .map(|quads| CdpTabResponse::ContentQuads { quads }),
            CdpTabCmd::DomGetBoxModel {
                node_id,
                backend_node_id,
                object_id,
            } => dom_geom::get_box_model(self, node_id, backend_node_id, object_id.as_deref())
                .map(CdpTabResponse::BoxModel),
            CdpTabCmd::DomScrollIntoViewIfNeeded {
                node_id,
                backend_node_id,
                object_id,
            } => {
                dom_geom::scroll_into_view_if_needed(
                    self,
                    node_id,
                    backend_node_id,
                    object_id.as_deref(),
                )?;
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::DomSetFileInputFiles {
                files,
                node_id,
                backend_node_id,
                object_id,
            } => {
                dom_geom::set_file_input_files(
                    self,
                    &files,
                    node_id,
                    backend_node_id,
                    object_id.as_deref(),
                )?;
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::AxGetFullTree { depth, max_depth } => {
                let nodes = ax_tree::get_full_ax_tree(self, max_depth.or(depth));
                Ok(CdpTabResponse::AxNodes { nodes })
            }
            CdpTabCmd::AxQueryTree {
                node_id,
                backend_node_id,
                object_id,
                accessible_name,
                role,
            } => {
                let nodes = ax_tree::query_ax_tree(
                    self,
                    node_id,
                    backend_node_id,
                    object_id.as_deref(),
                    accessible_name.as_deref(),
                    role.as_deref(),
                )?;
                Ok(CdpTabResponse::AxNodes { nodes })
            }
            CdpTabCmd::InputDispatchMouseEvent(params) => {
                input::dispatch_mouse_event(self, &params)?;
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::InputDispatchKeyEvent(params) => {
                input::dispatch_key_event(self, &params)?;
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::InputInsertText { text } => {
                input::insert_text(self, &text)?;
                Ok(CdpTabResponse::Empty)
            }
            CdpTabCmd::AddScriptToEvaluateOnNewDocument { .. }
            | CdpTabCmd::RemoveScriptToEvaluateOnNewDocument { .. }
            | CdpTabCmd::SetDocumentContent { .. } => Err(HostError::InvalidConfig(
                "tab-lifecycle CDP command must be dispatched through TabHandle::cdp_call"
                    .to_string(),
            )),
        }
    }
}
