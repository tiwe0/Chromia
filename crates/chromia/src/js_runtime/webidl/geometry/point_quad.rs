//! Native V8 implementations of `DOMPointReadOnly`, `DOMPoint`, and `DOMQuad`
//! (W3C Geometry Interfaces Level 1 §3 & §5).
//!
//! `DOMQuad`'s `[SameObject]` mutable `p1`..`p4` `DOMPoint` instances are stored
//! in `v8::Private` slots on the `DOMQuad` wrapper (zero `v8::Global` roots).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::matrix_init::parse_dom_matrix_init;
use super::rect::{
    dict_opt_f64, js_max, js_min, new_dom_rect, opt_f64_arg, parse_rect_init, set_num_prop,
};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, require_construct_call, set_private, throw_type_error, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_QUAD_P1: &str = "__bo_quad_p1__";
const PRIV_QUAD_P2: &str = "__bo_quad_p2__";
const PRIV_QUAD_P3: &str = "__bo_quad_p3__";
const PRIV_QUAD_P4: &str = "__bo_quad_p4__";

/// Shared Rust backing state for `DOMPointReadOnly` and `DOMPoint`.
#[derive(Debug, Clone, Copy)]
pub struct DomPointState {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

/// Marker state stored in `WebIdlStore` for `DOMQuad` instances.
/// The four live mutable `DOMPoint` objects live in `v8::Private` slots.
struct DomQuadState;

fn parse_point_init(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    caller: &str,
) -> Option<DomPointState> {
    if val.is_undefined() || val.is_null() {
        return Some(DomPointState {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 1.0,
        });
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<DomPointState>(scope, val, InterfaceId::DomPointReadOnly)
    {
        let st = *rc.borrow();
        return Some(st);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!("{caller}: The provided value is not of type 'DOMPointInit'."),
        );
        return None;
    };
    let x = dict_opt_f64(scope, obj, "x", 0.0)?;
    let y = dict_opt_f64(scope, obj, "y", 0.0)?;
    let z = dict_opt_f64(scope, obj, "z", 0.0)?;
    let w = dict_opt_f64(scope, obj, "w", 1.0)?;
    Some(DomPointState { x, y, z, w })
}

/// Construct a native `DOMPointReadOnly` instance from Rust.
pub fn new_dom_point_readonly<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    z: f64,
    w: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(DomPointState { x, y, z, w }));
    WebIdlStore::new_instance(scope, InterfaceId::DomPointReadOnly, state)
}

/// Construct a native mutable `DOMPoint` instance from Rust.
pub fn new_dom_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    z: f64,
    w: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(DomPointState { x, y, z, w }));
    WebIdlStore::new_instance(scope, InterfaceId::DomPoint, state)
}

/// Construct a native `DOMQuad` instance from four point specifications.
pub fn new_dom_quad<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    points: [DomPointState; 4],
) -> Option<v8::Local<'s, v8::Object>> {
    let p1 = new_dom_point(scope, points[0].x, points[0].y, points[0].z, points[0].w)?;
    let p2 = new_dom_point(scope, points[1].x, points[1].y, points[1].z, points[1].w)?;
    let p3 = new_dom_point(scope, points[2].x, points[2].y, points[2].z, points[2].w)?;
    let p4 = new_dom_point(scope, points[3].x, points[3].y, points[3].z, points[3].w)?;
    let quad = WebIdlStore::new_instance(scope, InterfaceId::DomQuad, DomQuadState)?;
    set_private(scope, quad, PRIV_QUAD_P1, p1.into());
    set_private(scope, quad, PRIV_QUAD_P2, p2.into());
    set_private(scope, quad, PRIV_QUAD_P3, p3.into());
    set_private(scope, quad, PRIV_QUAD_P4, p4.into());
    Some(quad)
}

// ============================================================================
// DOMPointReadOnly & DOMPoint
// ============================================================================

fn point_ctor_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    id: InterfaceId,
) {
    if !require_construct_call(scope, &args, id.name()) {
        return;
    }
    let Some(x) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    let Some(y) = opt_f64_arg(scope, &args, 1, 0.0) else {
        return;
    };
    let Some(z) = opt_f64_arg(scope, &args, 2, 0.0) else {
        return;
    };
    let Some(w) = opt_f64_arg(scope, &args, 3, 1.0) else {
        return;
    };
    let state = Rc::new(RefCell::new(DomPointState { x, y, z, w }));
    WebIdlStore::wrap(scope, args.this(), id, state);
}

fn point_ro_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    point_ctor_impl(scope, args, InterfaceId::DomPointReadOnly);
}

fn point_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    point_ctor_impl(scope, args, InterfaceId::DomPoint);
}

fn point_ro_from_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(st) = parse_point_init(
        scope,
        init,
        "Failed to execute 'fromPoint' on 'DOMPointReadOnly'",
    ) else {
        return;
    };
    if let Some(obj) = new_dom_point_readonly(scope, st.x, st.y, st.z, st.w) {
        rv.set(obj.into());
    }
}

fn point_from_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(st) = parse_point_init(scope, init, "Failed to execute 'fromPoint' on 'DOMPoint'")
    else {
        return;
    };
    if let Some(obj) = new_dom_point(scope, st.x, st.y, st.z, st.w) {
        rv.set(obj.into());
    }
}

fn read_point(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<DomPointState> {
    let rc = WebIdlStore::clone_rc::<DomPointState>(scope, val, InterfaceId::DomPointReadOnly)?;
    let st = *rc.borrow();
    Some(st)
}

fn point_get_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = read_point(scope, args.this().into()) {
        rv.set_double(p.x);
    }
}
fn point_get_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = read_point(scope, args.this().into()) {
        rv.set_double(p.y);
    }
}
fn point_get_z<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = read_point(scope, args.this().into()) {
        rv.set_double(p.z);
    }
}
fn point_get_w<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = read_point(scope, args.this().into()) {
        rv.set_double(p.w);
    }
}

fn point_set_field(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    apply: impl FnOnce(&mut DomPointState, f64),
) {
    // Coerce JS value BEFORE taking any RefCell borrow.
    let Some(val) = args.get(0).number_value(scope) else {
        return;
    };
    if let Some(rc) =
        WebIdlStore::clone_rc::<DomPointState>(scope, args.this().into(), InterfaceId::DomPoint)
    {
        apply(&mut rc.borrow_mut(), val);
    }
}

fn point_set_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    point_set_field(scope, &args, |p, v| p.x = v);
}
fn point_set_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    point_set_field(scope, &args, |p, v| p.y = v);
}
fn point_set_z<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    point_set_field(scope, &args, |p, v| p.z = v);
}
fn point_set_w<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    point_set_field(scope, &args, |p, v| p.w = v);
}

fn point_matrix_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(pt) = read_point(scope, args.this().into()) else {
        return;
    };
    let mat_arg = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(mat) = parse_dom_matrix_init(
        scope,
        mat_arg,
        "Failed to execute 'matrixTransform' on 'DOMPointReadOnly'",
    ) else {
        return;
    };
    let (nx, ny, nz, nw) = mat.transform_point(pt.x, pt.y, pt.z, pt.w);
    if let Some(out) = new_dom_point(scope, nx, ny, nz, nw) {
        rv.set(out.into());
    }
}

fn point_to_json_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pt: DomPointState,
) -> v8::Local<'s, v8::Object> {
    let out = v8::Object::new(scope);
    set_num_prop(scope, out, "x", pt.x);
    set_num_prop(scope, out, "y", pt.y);
    set_num_prop(scope, out, "z", pt.z);
    set_num_prop(scope, out, "w", pt.w);
    out
}

fn point_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(pt) = read_point(scope, args.this().into()) else {
        return;
    };
    let out = point_to_json_obj(scope, pt);
    rv.set(out.into());
}

// ============================================================================
// DOMQuad
// ============================================================================

fn quad_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "DOMQuad") {
        return;
    }
    let undef: v8::Local<v8::Value> = v8::undefined(scope).into();
    let mut pts = [DomPointState {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    }; 4];
    for (i, slot) in pts.iter_mut().enumerate() {
        let arg = if args.length() > i as i32 {
            args.get(i as i32)
        } else {
            undef
        };
        let Some(p) = parse_point_init(scope, arg, "Failed to construct 'DOMQuad'") else {
            return;
        };
        *slot = p;
    }

    let this = args.this();
    let keys = [PRIV_QUAD_P1, PRIV_QUAD_P2, PRIV_QUAD_P3, PRIV_QUAD_P4];
    for (pt, key) in pts.into_iter().zip(keys) {
        if let Some(p_obj) = new_dom_point(scope, pt.x, pt.y, pt.z, pt.w) {
            set_private(scope, this, key, p_obj.into());
        }
    }
    WebIdlStore::wrap(scope, this, InterfaceId::DomQuad, DomQuadState);
}

fn quad_from_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(r) = parse_rect_init(scope, init, "Failed to execute 'fromRect' on 'DOMQuad'") else {
        return;
    };
    let pts = [
        DomPointState {
            x: r.x,
            y: r.y,
            z: 0.0,
            w: 1.0,
        },
        DomPointState {
            x: r.x + r.width,
            y: r.y,
            z: 0.0,
            w: 1.0,
        },
        DomPointState {
            x: r.x + r.width,
            y: r.y + r.height,
            z: 0.0,
            w: 1.0,
        },
        DomPointState {
            x: r.x,
            y: r.y + r.height,
            z: 0.0,
            w: 1.0,
        },
    ];
    if let Some(q) = new_dom_quad(scope, pts) {
        rv.set(q.into());
    }
}

fn quad_from_quad<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let mut pts = [DomPointState {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    }; 4];
    if !init.is_undefined() && !init.is_null() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(init) else {
            throw_type_error(
                scope,
                "Failed to execute 'fromQuad' on 'DOMQuad': The provided value is not of type 'DOMQuadInit'.",
            );
            return;
        };
        for (slot, prop) in pts.iter_mut().zip(["p1", "p2", "p3", "p4"]) {
            let Some(pv) = get_prop(scope, obj, prop) else {
                return;
            };
            let Some(p) = parse_point_init(scope, pv, "Failed to execute 'fromQuad' on 'DOMQuad'")
            else {
                return;
            };
            *slot = p;
        }
    }
    if let Some(q) = new_dom_quad(scope, pts) {
        rv.set(q.into());
    }
}

fn quad_get_p<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    key: &str,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, this, key) {
        rv.set(val);
    }
}

fn quad_get_p1<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    quad_get_p(scope, args.this(), PRIV_QUAD_P1, rv);
}
fn quad_get_p2<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    quad_get_p(scope, args.this(), PRIV_QUAD_P2, rv);
}
fn quad_get_p3<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    quad_get_p(scope, args.this(), PRIV_QUAD_P3, rv);
}
fn quad_get_p4<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    quad_get_p(scope, args.this(), PRIV_QUAD_P4, rv);
}

fn quad_read_points(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<[DomPointState; 4]> {
    let keys = [PRIV_QUAD_P1, PRIV_QUAD_P2, PRIV_QUAD_P3, PRIV_QUAD_P4];
    let mut out = [DomPointState {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    }; 4];
    for (slot, key) in out.iter_mut().zip(keys) {
        let val = get_private(scope, this, key)?;
        *slot = read_point(scope, val)?;
    }
    Some(out)
}

fn quad_get_bounds<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(pts) = quad_read_points(scope, args.this()) else {
        return;
    };
    let min_x = js_min(js_min(pts[0].x, pts[1].x), js_min(pts[2].x, pts[3].x));
    let max_x = js_max(js_max(pts[0].x, pts[1].x), js_max(pts[2].x, pts[3].x));
    let min_y = js_min(js_min(pts[0].y, pts[1].y), js_min(pts[2].y, pts[3].y));
    let max_y = js_max(js_max(pts[0].y, pts[1].y), js_max(pts[2].y, pts[3].y));
    if let Some(rect) = new_dom_rect(scope, min_x, min_y, max_x - min_x, max_y - min_y) {
        rv.set(rect.into());
    }
}

fn quad_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(pts) = quad_read_points(scope, args.this()) else {
        return;
    };
    let out = v8::Object::new(scope);
    for (pt, prop) in pts.into_iter().zip(["p1", "p2", "p3", "p4"]) {
        if let Some(k) = v8_str(scope, prop) {
            let p_json = point_to_json_obj(scope, pt);
            let _ = out.set(scope, k.into(), p_json.into());
        }
    }
    rv.set(out.into());
}

/// Install `DOMPointReadOnly`, `DOMPoint`, and `DOMQuad` into the current context.
pub(super) fn install_points_and_quad(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::DomPointReadOnly, point_ro_ctor, 0)
        .getter("x", point_get_x)
        .getter("y", point_get_y)
        .getter("z", point_get_z)
        .getter("w", point_get_w)
        .method("matrixTransform", point_matrix_transform, 0)
        .method("toJSON", point_to_json, 0)
        .static_method("fromPoint", point_ro_from_point, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DomPoint, point_ctor, 0)
        .inherit(InterfaceId::DomPointReadOnly)
        .getter_setter("x", point_get_x, point_set_x)
        .getter_setter("y", point_get_y, point_set_y)
        .getter_setter("z", point_get_z, point_set_z)
        .getter_setter("w", point_get_w, point_set_w)
        .static_method("fromPoint", point_from_point, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DomQuad, quad_ctor, 0)
        .getter("p1", quad_get_p1)
        .getter("p2", quad_get_p2)
        .getter("p3", quad_get_p3)
        .getter("p4", quad_get_p4)
        .method("getBounds", quad_get_bounds, 0)
        .method("toJSON", quad_to_json, 0)
        .static_method("fromRect", quad_from_rect, 0)
        .static_method("fromQuad", quad_from_quad, 0)
        .finish();
}
