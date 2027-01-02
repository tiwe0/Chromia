//! Public wire-compatible Rust types for Chromia's native Layer 1 CDP engine.
//!
//! All types are `Send + Sync` pure-Rust POD data structures (zero V8 handles)
//! shared cleanly across the `TabHandle` channel boundary between
//! `crates/chromia/src/cdp/` and `crates/chromia_manager/src/cdp/`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Script registered via `Page.addScriptToEvaluateOnNewDocument` (or bulk
/// `TabHandle::set_init_scripts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpInitScript {
    pub identifier: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_name: Option<String>,
}

/// Execution context metadata emitted in `Runtime.executionContextCreated` and
/// returned by `GetExecutionContexts` / `CreateIsolatedWorld`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextDesc {
    pub id: i64,
    pub origin: String,
    pub name: String,
    pub unique_id: String,
    pub is_default: bool,
    /// `"main"` for the top-level document, or `"frame-<nid>"` for child iframes.
    pub frame_id: String,
}

/// CDP `Runtime.RemoteObject`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteObject {
    #[serde(rename = "type")]
    pub r#type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unserializable_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_id: Option<String>,
}

impl RemoteObject {
    /// Construct a `RemoteObject` representing JS `undefined`.
    pub fn undefined() -> Self {
        Self {
            r#type: "undefined".to_string(),
            subtype: None,
            class_name: None,
            value: None,
            unserializable_value: None,
            description: None,
            object_id: None,
        }
    }

    /// Construct a `RemoteObject` representing JS `null`.
    pub fn null() -> Self {
        Self {
            r#type: "object".to_string(),
            subtype: Some("null".to_string()),
            class_name: None,
            value: Some(Value::Null),
            unserializable_value: None,
            description: None,
            object_id: None,
        }
    }

    /// Construct a `RemoteObject` representing a JS string primitive.
    pub fn string(s: impl Into<String>) -> Self {
        Self {
            r#type: "string".to_string(),
            subtype: None,
            class_name: None,
            value: Some(Value::String(s.into())),
            unserializable_value: None,
            description: None,
            object_id: None,
        }
    }
}

/// CDP `Runtime.ExceptionDetails`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionDetails {
    pub exception_id: i64,
    pub text: String,
    pub line_number: i64,
    pub column_number: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception: Option<RemoteObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_context_id: Option<i64>,
}

/// Parameters for `Runtime.evaluate`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateParams {
    pub expression: String,
    #[serde(default)]
    pub context_id: Option<i64>,
    #[serde(default)]
    pub object_group: Option<String>,
    #[serde(default)]
    pub return_by_value: bool,
    #[serde(default)]
    pub await_promise: bool,
    #[serde(default)]
    pub silent: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Response payload for `Runtime.evaluate` and `Runtime.callFunctionOn`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluateResult {
    pub result: RemoteObject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_details: Option<ExceptionDetails>,
}

/// CDP `Runtime.CallArgument`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallArgument {
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub unserializable_value: Option<String>,
    #[serde(default)]
    pub object_id: Option<String>,
}

/// Parameters for `Runtime.callFunctionOn`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallFunctionOnParams {
    pub function_declaration: String,
    #[serde(default)]
    pub object_id: Option<String>,
    #[serde(default)]
    pub execution_context_id: Option<i64>,
    #[serde(default)]
    pub arguments: Vec<CallArgument>,
    #[serde(default)]
    pub return_by_value: bool,
    #[serde(default)]
    pub await_promise: bool,
    #[serde(default)]
    pub silent: bool,
    #[serde(default)]
    pub object_group: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Parameters for `Runtime.getProperties`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetPropertiesParams {
    pub object_id: String,
    #[serde(default)]
    pub own_properties: bool,
    #[serde(default)]
    pub accessor_properties_only: bool,
}

/// CDP `Runtime.PropertyDescriptor`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyDescriptor {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<RemoteObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get: Option<RemoteObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<RemoteObject>,
    pub configurable: bool,
    pub enumerable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was_thrown: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_own: Option<bool>,
}

/// Result payload for `Runtime.getProperties`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetPropertiesResult {
    pub result: Vec<PropertyDescriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_details: Option<ExceptionDetails>,
}

/// CDP `DOM.Node` description (`node_id` and `backend_node_id` are strictly 1-based).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeDesc {
    pub node_id: i64,
    pub backend_node_id: i64,
    pub node_type: i64,
    pub node_name: String,
    pub local_name: String,
    pub node_value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_node_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<NodeDesc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_document: Option<Box<NodeDesc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_roots: Option<Vec<NodeDesc>>,
    /// `open` or `closed`, for a shadow root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_root_type: Option<String>,
    /// What is in a `<template>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_content: Option<Box<NodeDesc>>,
}

/// CDP `DOM.BoxModel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxModel {
    pub content: [f64; 8],
    pub padding: [f64; 8],
    pub border: [f64; 8],
    pub margin: [f64; 8],
    pub width: i64,
    pub height: i64,
}

/// CDP `Page.LayoutViewport`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutViewport {
    pub page_x: f64,
    pub page_y: f64,
    pub client_width: f64,
    pub client_height: f64,
}

/// CDP `Page.VisualViewport`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualViewport {
    pub offset_x: f64,
    pub offset_y: f64,
    pub page_x: f64,
    pub page_y: f64,
    pub client_width: f64,
    pub client_height: f64,
    pub scale: f64,
    pub zoom: f64,
}

/// CDP `DOM.Rect`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RectMetric {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// CDP `Page.getLayoutMetrics` payload (both legacy and CSS viewport fields).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutMetrics {
    pub layout_viewport: LayoutViewport,
    pub visual_viewport: VisualViewport,
    pub content_size: RectMetric,
    pub css_layout_viewport: LayoutViewport,
    pub css_visual_viewport: VisualViewport,
    pub css_content_size: RectMetric,
}

/// Frame descriptor for `Page.getFrameTree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpFrameInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub url: String,
    pub name: String,
    pub security_origin: String,
}

/// Recursive frame tree for `Page.getFrameTree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpFrameTree {
    pub frame: CdpFrameInfo,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_frames: Vec<CdpFrameTree>,
}

/// CDP `Accessibility.AXValue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXValue {
    #[serde(rename = "type")]
    pub r#type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// CDP `Accessibility.AXProperty`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXProperty {
    pub name: String,
    pub value: AXValue,
}

/// CDP `Accessibility.AXNode`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXNode {
    pub node_id: String,
    pub ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<AXValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<AXValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<AXValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<AXProperty>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_dom_node_id: Option<i64>,
}

/// Parameters for `Input.dispatchMouseEvent`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MouseEventParams {
    #[serde(rename = "type")]
    pub event_type: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub modifiers: i32,
    #[serde(default)]
    pub button: Option<String>,
    #[serde(default)]
    pub buttons: Option<i32>,
    #[serde(default)]
    pub click_count: Option<i32>,
    #[serde(default)]
    pub delta_x: f64,
    #[serde(default)]
    pub delta_y: f64,
}

/// Parameters for `Input.dispatchKeyEvent`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyEventParams {
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(default)]
    pub modifiers: i32,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub unmodified_text: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub windows_virtual_key_code: Option<i32>,
    #[serde(default)]
    pub auto_repeat: bool,
    #[serde(default)]
    pub commands: Vec<String>,
}

/// Viewport override applied via `Emulation.setDeviceMetricsOverride`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportOverride {
    pub width: u32,
    pub height: u32,
    pub device_scale_factor: f64,
    #[serde(default)]
    pub mobile: bool,
}

/// Typed CDP command dispatched to a tab's V8 thread via `TabHandle::cdp_call`.
#[derive(Debug, Clone)]
pub enum CdpTabCmd {
    RuntimeEvaluate(EvaluateParams),
    RuntimeCallFunctionOn(CallFunctionOnParams),
    RuntimeGetProperties(GetPropertiesParams),
    RuntimeReleaseObject {
        object_id: String,
    },
    RuntimeReleaseObjectGroup {
        object_group: String,
    },
    RuntimeAddBinding {
        name: String,
        execution_context_id: Option<i64>,
        execution_context_name: Option<String>,
    },
    RuntimeRemoveBinding {
        name: String,
    },
    GetExecutionContexts,
    CreateIsolatedWorld {
        frame_id: Option<String>,
        world_name: Option<String>,
        grant_universal_access: bool,
    },
    AddScriptToEvaluateOnNewDocument {
        source: String,
        world_name: Option<String>,
    },
    RemoveScriptToEvaluateOnNewDocument {
        identifier: String,
    },
    SetDocumentContent {
        html: String,
    },
    GetLayoutMetrics,
    GetFrameTree,
    CaptureScreenshot {
        format: Option<String>,
        quality: Option<u8>,
    },
    SetDeviceMetricsOverride(ViewportOverride),
    ClearDeviceMetricsOverride,
    SetUserAgentOverride {
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    },
    DomGetDocument {
        depth: Option<i64>,
        pierce: bool,
    },
    DomDescribeNode {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
        depth: Option<i64>,
        pierce: bool,
    },
    DomResolveNode {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_group: Option<String>,
        execution_context_id: Option<i64>,
    },
    DomRequestNode {
        object_id: String,
    },
    DomQuerySelector {
        node_id: i64,
        selector: String,
    },
    DomQuerySelectorAll {
        node_id: i64,
        selector: String,
    },
    DomGetOuterHtml {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
    },
    DomGetAttributes {
        node_id: i64,
    },
    DomFocus {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
    },
    DomGetFrameOwner {
        frame_id: String,
    },
    DomGetContentQuads {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
    },
    DomGetBoxModel {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
    },
    DomScrollIntoViewIfNeeded {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
    },
    DomSetFileInputFiles {
        files: Vec<String>,
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
    },
    AxGetFullTree {
        depth: Option<i64>,
        max_depth: Option<i64>,
    },
    AxQueryTree {
        node_id: Option<i64>,
        backend_node_id: Option<i64>,
        object_id: Option<String>,
        accessible_name: Option<String>,
        role: Option<String>,
    },
    InputDispatchMouseEvent(MouseEventParams),
    InputDispatchKeyEvent(KeyEventParams),
    InputInsertText {
        text: String,
    },
}

/// Typed response returned from `TabHandle::cdp_call`.
#[derive(Debug, Clone)]
pub enum CdpTabResponse {
    Empty,
    Evaluate(EvaluateResult),
    Properties(GetPropertiesResult),
    ExecutionContexts(Vec<ExecutionContextDesc>),
    IsolatedWorld {
        execution_context_id: i64,
        context: ExecutionContextDesc,
        created: bool,
    },
    ScriptIdentifier {
        identifier: String,
    },
    PageLoaded {
        url: String,
        title: String,
        contexts: Vec<ExecutionContextDesc>,
    },
    LayoutMetrics(LayoutMetrics),
    FrameTree(CdpFrameTree),
    Screenshot {
        data_base64: String,
    },
    Node(NodeDesc),
    RemoteObject(RemoteObject),
    NodeId {
        node_id: i64,
    },
    NodeIds {
        node_ids: Vec<i64>,
    },
    OuterHtml {
        outer_html: String,
    },
    Attributes {
        attributes: Vec<String>,
    },
    FrameOwner {
        backend_node_id: i64,
        node_id: Option<i64>,
    },
    ContentQuads {
        quads: Vec<[f64; 8]>,
    },
    BoxModel(BoxModel),
    AxNodes {
        nodes: Vec<AXNode>,
    },
}

/// Asynchronous CDP events pushed from a tab's V8 thread to its attached
/// event sink (`TabHandle::set_cdp_event_sink`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CdpEventOut {
    BindingCalled {
        name: String,
        payload: String,
        execution_context_id: i64,
    },
    ConsoleApiCalled {
        kind: String,
        args: Vec<RemoteObject>,
        execution_context_id: i64,
        timestamp: f64,
    },
    /// `document.open()` has begun a new document in the page.
    DocumentOpened {
        url: String,
    },
    /// The scripts of that document have run, except for the `async` ones.
    DocumentParsed,
    /// The document that `document.close()` has completed is loaded.
    DocumentContentUpdated {
        url: String,
        title: String,
    },
    FrameStartedLoading {
        url: String,
    },
    FrameNavigated {
        url: String,
        title: String,
        contexts: Vec<ExecutionContextDesc>,
    },
    NavigatedWithinDocument {
        url: String,
    },
    /// The scripts of the page were stopped for good, and the page is closed.
    /// The next navigation makes a new one.
    TargetCrashed,
}
