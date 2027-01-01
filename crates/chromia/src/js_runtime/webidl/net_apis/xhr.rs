//! Native V8 implementation of WHATWG XMLHttpRequest:
//! - `XMLHttpRequestEventTarget` (`152`, illegal constructor, inherits `EventTarget`)
//! - `XMLHttpRequestUpload` (`153`, illegal constructor, inherits `XMLHttpRequestEventTarget`)
//! - `XMLHttpRequest` (`154`, constructable len 0, inherits `XMLHttpRequestEventTarget`)
//!
//! `responseXML` is installed ONLY in Window realms (`!is_worker`), matching
//! Chrome 148's `[Exposed=Window]` exposure of `XMLHttpRequest.prototype.responseXML`.
//! All event handlers (`on*`), `upload`, and cached parsed `response` objects
//! live in `v8::Private` slots (zero `v8::Global` GC-cycle roots).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::{
    current_generation, done_waiting, get_event_handler, is_worker_isolate, set_event_handler,
    unref_op_promise,
};
use super::xhr_methods::{
    xhr_abort, xhr_get_all_response_headers, xhr_get_response, xhr_get_response_header,
    xhr_get_response_text, xhr_get_response_xml, xhr_open, xhr_override_mime_type,
    xhr_set_attribution_reporting, xhr_set_private_token, xhr_set_request_header,
};
use super::xhr_send::xhr_send;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, require_construct_call, set_private,
    throw_dom_exception, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) const XHR_UNSENT: u16 = 0;
pub(super) const XHR_OPENED: u16 = 1;
pub(super) const XHR_HEADERS_RECEIVED: u16 = 2;
pub(super) const XHR_LOADING: u16 = 3;
pub(super) const XHR_DONE: u16 = 4;

// XMLHttpRequestEventTarget handler private slots
const PRIV_XHRET_ONLOADSTART: &str = "__bo_xhret_onloadstart__";
const PRIV_XHRET_ONPROGRESS: &str = "__bo_xhret_onprogress__";
const PRIV_XHRET_ONABORT: &str = "__bo_xhret_onabort__";
const PRIV_XHRET_ONERROR: &str = "__bo_xhret_onerror__";
const PRIV_XHRET_ONLOAD: &str = "__bo_xhret_onload__";
const PRIV_XHRET_ONTIMEOUT: &str = "__bo_xhret_ontimeout__";
const PRIV_XHRET_ONLOADEND: &str = "__bo_xhret_onloadend__";

// XMLHttpRequest private slots
const PRIV_XHR_ONREADYSTATECHANGE: &str = "__bo_xhr_onreadystatechange__";
const PRIV_XHR_UPLOAD: &str = "__bo_xhr_upload__";
pub(super) const PRIV_XHR_CACHED_RESPONSE: &str = "__bo_xhr_cached_response__";
pub(super) const PRIV_XHR_CACHED_XML: &str = "__bo_xhr_cached_xml__";
/// The box with the promise of the request, see `shared::wait_for_request`.
pub(super) const PRIV_XHR_WAITING: &str = "__bo_xhr_waiting__";

/// The page no longer waits for the request of `xhr_obj`: it has an answer, has
/// taken too long, or was given up.
pub(super) fn stop_waiting(scope: &mut v8::PinScope, xhr_obj: v8::Local<v8::Object>) {
    let waiting = get_private(scope, xhr_obj, PRIV_XHR_WAITING)
        .and_then(|waiting| v8::Local::<v8::Array>::try_from(waiting).ok());
    let Some(waiting) = waiting else {
        return;
    };
    delete_private(scope, xhr_obj, PRIV_XHR_WAITING);
    if let Some(promise) = waiting.get_index(scope, 0) {
        unref_op_promise(scope, promise);
    }
    done_waiting(scope, waiting);
}

/// Unit marker stored in `WebIdlStore` for `XMLHttpRequestUpload`.
struct XhrUploadMarker;

/// Pure-POD state backing every `XMLHttpRequest` instance.
pub(super) struct XhrState {
    pub ready_state: u16,
    pub method: String,
    pub url: String,
    pub async_flag: bool,
    pub send_flag: bool,
    pub aborted: bool,
    pub send_seq: u64,
    pub generation: u64,
    pub timeout: u32,
    pub with_credentials: bool,
    pub response_type: String,
    pub override_mime: Option<String>,
    pub req_headers: Vec<(String, String)>,
    pub status: u16,
    pub status_text: String,
    pub response_url: String,
    pub resp_headers: Vec<(String, String)>,
    pub raw_bytes: Vec<u8>,
}

impl XhrState {
    fn new(generation: u64) -> Self {
        Self {
            ready_state: XHR_UNSENT,
            method: String::new(),
            url: String::new(),
            async_flag: true,
            send_flag: false,
            aborted: false,
            send_seq: 0,
            generation,
            timeout: 0,
            with_credentials: false,
            response_type: String::new(),
            override_mime: None,
            req_headers: Vec::new(),
            status: 0,
            status_text: String::new(),
            response_url: String::new(),
            resp_headers: Vec::new(),
            raw_bytes: Vec::new(),
        }
    }

    pub(super) fn response_content_type(&self) -> String {
        if let Some(ref ov) = self.override_mime {
            return ov.clone();
        }
        for (k, v) in &self.resp_headers {
            if k.eq_ignore_ascii_case("content-type") {
                return v.clone();
            }
        }
        String::new()
    }
}

// ---------------------------------------------------------------------------
// XMLHttpRequestEventTarget event-handler accessors
// ---------------------------------------------------------------------------

macro_rules! xhret_handler_pair {
    ($get_fn:ident, $set_fn:ident, $slot:ident) => {
        fn $get_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            rv: v8::ReturnValue,
        ) {
            get_event_handler(scope, args.this(), $slot, rv);
        }

        fn $set_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            set_event_handler(scope, args.this(), $slot, args.get(0));
        }
    };
}

xhret_handler_pair!(
    xhret_get_onloadstart,
    xhret_set_onloadstart,
    PRIV_XHRET_ONLOADSTART
);
xhret_handler_pair!(
    xhret_get_onprogress,
    xhret_set_onprogress,
    PRIV_XHRET_ONPROGRESS
);
xhret_handler_pair!(xhret_get_onabort, xhret_set_onabort, PRIV_XHRET_ONABORT);
xhret_handler_pair!(xhret_get_onerror, xhret_set_onerror, PRIV_XHRET_ONERROR);
xhret_handler_pair!(xhret_get_onload, xhret_set_onload, PRIV_XHRET_ONLOAD);
xhret_handler_pair!(
    xhret_get_ontimeout,
    xhret_set_ontimeout,
    PRIV_XHRET_ONTIMEOUT
);
xhret_handler_pair!(
    xhret_get_onloadend,
    xhret_set_onloadend,
    PRIV_XHRET_ONLOADEND
);

// ---------------------------------------------------------------------------
// XMLHttpRequest constructor & state accessors
// ---------------------------------------------------------------------------

fn xhr_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "XMLHttpRequest") {
        return;
    }
    let generation = current_generation(scope);
    let state = Rc::new(RefCell::new(XhrState::new(generation)));
    let this = args.this();
    if let Some(upload) =
        WebIdlStore::new_instance(scope, InterfaceId::XmlHttpRequestUpload, XhrUploadMarker)
    {
        set_private(scope, this, PRIV_XHR_UPLOAD, upload.into());
    }
    WebIdlStore::wrap(scope, this, InterfaceId::XmlHttpRequest, state);
}

fn xhr_get_onreadystatechange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_XHR_ONREADYSTATECHANGE, rv);
}

fn xhr_set_onreadystatechange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_XHR_ONREADYSTATECHANGE, args.get(0));
}

fn xhr_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    {
        rv.set_uint32(u32::from(rc.borrow().ready_state));
    }
}

fn xhr_get_timeout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    {
        rv.set_uint32(rc.borrow().timeout);
    }
}

fn xhr_set_timeout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(val) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let reject = {
        let st = rc.borrow();
        !is_worker_isolate(scope) && st.ready_state != XHR_UNSENT && !st.async_flag
    };
    if reject {
        throw_dom_exception(
            scope,
            "Failed to set the 'timeout' property on 'XMLHttpRequest': Timeouts cannot be set for synchronous requests made from a document.",
            "InvalidAccessError",
        );
        return;
    }
    rc.borrow_mut().timeout = val;
}

fn xhr_get_with_credentials<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    {
        rv.set_bool(rc.borrow().with_credentials);
    }
}

fn xhr_set_with_credentials<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0).boolean_value(scope);
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let (bad_state, bad_sync) = {
        let st = rc.borrow();
        (
            (st.ready_state != XHR_UNSENT && st.ready_state != XHR_OPENED) || st.send_flag,
            !is_worker_isolate(scope) && st.ready_state != XHR_UNSENT && !st.async_flag,
        )
    };
    if bad_state {
        throw_dom_exception(
            scope,
            "Failed to set the 'withCredentials' property on 'XMLHttpRequest': The value may only be set if the object's state is UNSENT or OPENED.",
            "InvalidStateError",
        );
        return;
    }
    if bad_sync {
        throw_dom_exception(
            scope,
            "Failed to set the 'withCredentials' property on 'XMLHttpRequest': The 'withCredentials' attribute cannot be used on synchronous requests made from a document.",
            "InvalidAccessError",
        );
        return;
    }
    rc.borrow_mut().with_credentials = val;
}

fn xhr_get_upload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(v) = get_private(scope, this, PRIV_XHR_UPLOAD).filter(|v| !v.is_undefined()) {
        rv.set(v);
        return;
    }
    if let Some(upload) =
        WebIdlStore::new_instance(scope, InterfaceId::XmlHttpRequestUpload, XhrUploadMarker)
    {
        set_private(scope, this, PRIV_XHR_UPLOAD, upload.into());
        rv.set(upload.into());
    }
}

fn xhr_get_response_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    {
        let u = rc.borrow().response_url.clone();
        if let Some(s) = v8_str(scope, &u) {
            rv.set(s.into());
        }
    }
}

fn xhr_get_status<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    {
        rv.set_uint32(u32::from(rc.borrow().status));
    }
}

fn xhr_get_status_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    {
        let s = rc.borrow().status_text.clone();
        if let Some(vs) = v8_str(scope, &s) {
            rv.set(vs.into());
        }
    }
}

fn xhr_get_response_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    {
        let rt = rc.borrow().response_type.clone();
        if let Some(s) = v8_str(scope, &rt) {
            rv.set(s.into());
        }
    }
}

fn xhr_set_response_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if !matches!(
        s.as_str(),
        "" | "arraybuffer" | "blob" | "document" | "json" | "text"
    ) {
        return;
    }
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let (bad_state, bad_sync) = {
        let st = rc.borrow();
        (
            st.ready_state == XHR_LOADING || st.ready_state == XHR_DONE,
            !is_worker_isolate(scope) && st.ready_state != XHR_UNSENT && !st.async_flag,
        )
    };
    if bad_state {
        throw_dom_exception(
            scope,
            "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be set if the object's state is LOADING or DONE.",
            "InvalidStateError",
        );
        return;
    }
    if bad_sync {
        throw_dom_exception(
            scope,
            "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be changed for synchronous requests made from a document.",
            "InvalidAccessError",
        );
        return;
    }
    if s == "document" && is_worker_isolate(scope) {
        return;
    }
    rc.borrow_mut().response_type = s;
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::XmlHttpRequestEventTarget)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("onloadstart", xhret_get_onloadstart, xhret_set_onloadstart)
        .getter_setter("onprogress", xhret_get_onprogress, xhret_set_onprogress)
        .getter_setter("onabort", xhret_get_onabort, xhret_set_onabort)
        .getter_setter("onerror", xhret_get_onerror, xhret_set_onerror)
        .getter_setter("onload", xhret_get_onload, xhret_set_onload)
        .getter_setter("ontimeout", xhret_get_ontimeout, xhret_set_ontimeout)
        .getter_setter("onloadend", xhret_get_onloadend, xhret_set_onloadend)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::XmlHttpRequestUpload)
        .inherit(InterfaceId::XmlHttpRequestEventTarget)
        .finish();

    let mut builder = InterfaceBuilder::new(scope, InterfaceId::XmlHttpRequest, xhr_ctor, 0)
        .inherit(InterfaceId::XmlHttpRequestEventTarget)
        .getter_setter(
            "onreadystatechange",
            xhr_get_onreadystatechange,
            xhr_set_onreadystatechange,
        )
        .getter("readyState", xhr_get_ready_state)
        .getter_setter("timeout", xhr_get_timeout, xhr_set_timeout)
        .getter_setter(
            "withCredentials",
            xhr_get_with_credentials,
            xhr_set_with_credentials,
        )
        .getter("upload", xhr_get_upload)
        .getter("responseURL", xhr_get_response_url)
        .getter("status", xhr_get_status)
        .getter("statusText", xhr_get_status_text)
        .getter_setter("responseType", xhr_get_response_type, xhr_set_response_type)
        .getter("response", xhr_get_response)
        .getter("responseText", xhr_get_response_text)
        .constant_u32("UNSENT", u32::from(XHR_UNSENT))
        .constant_u32("OPENED", u32::from(XHR_OPENED))
        .constant_u32("HEADERS_RECEIVED", u32::from(XHR_HEADERS_RECEIVED))
        .constant_u32("LOADING", u32::from(XHR_LOADING))
        .constant_u32("DONE", u32::from(XHR_DONE))
        .method("abort", xhr_abort, 0)
        .method("getAllResponseHeaders", xhr_get_all_response_headers, 0)
        .method("getResponseHeader", xhr_get_response_header, 1)
        .method("open", xhr_open, 2)
        .method("overrideMimeType", xhr_override_mime_type, 1)
        .method("send", xhr_send, 0)
        .method("setRequestHeader", xhr_set_request_header, 2)
        .method("setAttributionReporting", xhr_set_attribution_reporting, 1)
        .method("setPrivateToken", xhr_set_private_token, 1);

    if !is_worker {
        builder = builder.getter("responseXML", xhr_get_response_xml);
    }
    builder.finish();
}
