//! Element accessors (`a..f`, `m11..m44`, `is2D`, `isIdentity`), typed-array
//! & JSON/CSS serialization, and interface installation for `DOMMatrixReadOnly`
//! and `DOMMatrix`.

use deno_core::v8;

use super::matrix_init::{
    mat_ctor, mat_from_f32, mat_from_f64, mat_from_matrix, mat_ro_ctor, mat_ro_from_f32,
    mat_ro_from_f64, mat_ro_from_matrix, read_matrix,
};
use super::matrix_math::Matrix4;
use super::matrix_ops::{
    mat_flip_x, mat_flip_y, mat_inverse, mat_invert_self, mat_multiply, mat_multiply_self,
    mat_pre_multiply_self, mat_rotate, mat_rotate_axis_angle, mat_rotate_axis_angle_self,
    mat_rotate_from_vector, mat_rotate_from_vector_self, mat_rotate_self, mat_scale, mat_scale_3d,
    mat_scale_3d_self, mat_scale_non_uniform, mat_scale_self, mat_set_matrix_value, mat_skew_x,
    mat_skew_x_self, mat_skew_y, mat_skew_y_self, mat_transform_point, mat_translate,
    mat_translate_self,
};
use crate::js_runtime::webidl::builder::{InterfaceBuilder, throw_dom_exception, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

macro_rules! mat_elem_accessors {
    ($(($get_fn:ident, $set_fn:ident, $idx:expr, $id_opt:expr)),* $(,)?) => {
        $(
            fn $get_fn<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                args: v8::FunctionCallbackArguments<'s>,
                mut rv: v8::ReturnValue,
            ) {
                if let Some(m) = read_matrix(scope, args.this().into()) {
                    rv.set_double(m.m[$idx]);
                }
            }

            fn $set_fn<'s>(
                scope: &mut v8::PinScope<'s, '_>,
                args: v8::FunctionCallbackArguments<'s>,
                _rv: v8::ReturnValue,
            ) {
                let Some(val) = args.get(0).number_value(scope) else {
                    return;
                };
                if let Some(rc) = WebIdlStore::clone_rc::<Matrix4>(
                    scope,
                    args.this().into(),
                    InterfaceId::DomMatrix,
                ) {
                    let mut m = rc.borrow_mut();
                    match $id_opt {
                        Some(id_val) => m.set_3d_entry($idx, val, id_val),
                        None => m.m[$idx] = val,
                    }
                }
            }
        )*
    };
}

mat_elem_accessors!(
    (get_m11, set_m11, 0, None),
    (get_m12, set_m12, 1, None),
    (get_m13, set_m13, 2, Some(0.0)),
    (get_m14, set_m14, 3, Some(0.0)),
    (get_m21, set_m21, 4, None),
    (get_m22, set_m22, 5, None),
    (get_m23, set_m23, 6, Some(0.0)),
    (get_m24, set_m24, 7, Some(0.0)),
    (get_m31, set_m31, 8, Some(0.0)),
    (get_m32, set_m32, 9, Some(0.0)),
    (get_m33, set_m33, 10, Some(1.0)),
    (get_m34, set_m34, 11, Some(0.0)),
    (get_m41, set_m41, 12, None),
    (get_m42, set_m42, 13, None),
    (get_m43, set_m43, 14, Some(0.0)),
    (get_m44, set_m44, 15, Some(1.0)),
);

fn get_is_2d<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = read_matrix(scope, args.this().into()) {
        rv.set_bool(m.is_2d);
    }
}

fn get_is_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = read_matrix(scope, args.this().into()) {
        rv.set_bool(m.is_identity());
    }
}

fn mat_to_f32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(mat) = read_matrix(scope, args.this().into()) else {
        return;
    };
    let mut bytes = Vec::with_capacity(64);
    for v in mat.m {
        bytes.extend_from_slice(&(v as f32).to_ne_bytes());
    }
    let backing = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &backing);
    if let Some(arr) = v8::Float32Array::new(scope, ab, 0, 16) {
        rv.set(arr.into());
    }
}

fn mat_to_f64_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(mat) = read_matrix(scope, args.this().into()) else {
        return;
    };
    let mut bytes = Vec::with_capacity(128);
    for v in mat.m {
        bytes.extend_from_slice(&v.to_ne_bytes());
    }
    let backing = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &backing);
    if let Some(arr) = v8::Float64Array::new(scope, ab, 0, 16) {
        rv.set(arr.into());
    }
}

fn mat_to_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(mat) = read_matrix(scope, args.this().into()) else {
        return;
    };
    match mat.to_css_string() {
        Ok(s) => {
            if let Some(js) = v8_str(scope, &s) {
                rv.set(js.into());
            }
        }
        Err(msg) => throw_dom_exception(scope, msg, "InvalidStateError"),
    }
}

fn mat_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(mat) = read_matrix(scope, args.this().into()) else {
        return;
    };
    let out = v8::Object::new(scope);
    let pairs: [(&str, f64); 22] = [
        ("a", mat.m[0]),
        ("b", mat.m[1]),
        ("c", mat.m[4]),
        ("d", mat.m[5]),
        ("e", mat.m[12]),
        ("f", mat.m[13]),
        ("m11", mat.m[0]),
        ("m12", mat.m[1]),
        ("m13", mat.m[2]),
        ("m14", mat.m[3]),
        ("m21", mat.m[4]),
        ("m22", mat.m[5]),
        ("m23", mat.m[6]),
        ("m24", mat.m[7]),
        ("m31", mat.m[8]),
        ("m32", mat.m[9]),
        ("m33", mat.m[10]),
        ("m34", mat.m[11]),
        ("m41", mat.m[12]),
        ("m42", mat.m[13]),
        ("m43", mat.m[14]),
        ("m44", mat.m[15]),
    ];
    for (name, val) in pairs {
        if let Some(k) = v8_str(scope, name) {
            let v = v8::Number::new(scope, val);
            let _ = out.set(scope, k.into(), v.into());
        }
    }
    if let Some(k) = v8_str(scope, "is2D") {
        let v = v8::Boolean::new(scope, mat.is_2d);
        let _ = out.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "isIdentity") {
        let v = v8::Boolean::new(scope, mat.is_identity());
        let _ = out.set(scope, k.into(), v.into());
    }
    rv.set(out.into());
}

/// Install `DOMMatrixReadOnly` and `DOMMatrix` into the current context.
pub(super) fn install_matrices(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::DomMatrixReadOnly, mat_ro_ctor, 0)
        .getter("a", get_m11)
        .getter("b", get_m12)
        .getter("c", get_m21)
        .getter("d", get_m22)
        .getter("e", get_m41)
        .getter("f", get_m42)
        .getter("m11", get_m11)
        .getter("m12", get_m12)
        .getter("m13", get_m13)
        .getter("m14", get_m14)
        .getter("m21", get_m21)
        .getter("m22", get_m22)
        .getter("m23", get_m23)
        .getter("m24", get_m24)
        .getter("m31", get_m31)
        .getter("m32", get_m32)
        .getter("m33", get_m33)
        .getter("m34", get_m34)
        .getter("m41", get_m41)
        .getter("m42", get_m42)
        .getter("m43", get_m43)
        .getter("m44", get_m44)
        .getter("is2D", get_is_2d)
        .getter("isIdentity", get_is_identity)
        .method("translate", mat_translate, 0)
        .method("scale", mat_scale, 0)
        .method("scaleNonUniform", mat_scale_non_uniform, 0)
        .method("scale3d", mat_scale_3d, 0)
        .method("rotate", mat_rotate, 0)
        .method("rotateFromVector", mat_rotate_from_vector, 0)
        .method("rotateAxisAngle", mat_rotate_axis_angle, 0)
        .method("skewX", mat_skew_x, 0)
        .method("skewY", mat_skew_y, 0)
        .method("multiply", mat_multiply, 0)
        .method("flipX", mat_flip_x, 0)
        .method("flipY", mat_flip_y, 0)
        .method("inverse", mat_inverse, 0)
        .method("transformPoint", mat_transform_point, 0)
        .method("toFloat32Array", mat_to_f32_array, 0)
        .method("toFloat64Array", mat_to_f64_array, 0)
        .method("toString", mat_to_string, 0)
        .method("toJSON", mat_to_json, 0)
        .static_method("fromMatrix", mat_ro_from_matrix, 0)
        .static_method("fromFloat32Array", mat_ro_from_f32, 1)
        .static_method("fromFloat64Array", mat_ro_from_f64, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DomMatrix, mat_ctor, 0)
        .inherit(InterfaceId::DomMatrixReadOnly)
        .getter_setter("a", get_m11, set_m11)
        .getter_setter("b", get_m12, set_m12)
        .getter_setter("c", get_m21, set_m21)
        .getter_setter("d", get_m22, set_m22)
        .getter_setter("e", get_m41, set_m41)
        .getter_setter("f", get_m42, set_m42)
        .getter_setter("m11", get_m11, set_m11)
        .getter_setter("m12", get_m12, set_m12)
        .getter_setter("m13", get_m13, set_m13)
        .getter_setter("m14", get_m14, set_m14)
        .getter_setter("m21", get_m21, set_m21)
        .getter_setter("m22", get_m22, set_m22)
        .getter_setter("m23", get_m23, set_m23)
        .getter_setter("m24", get_m24, set_m24)
        .getter_setter("m31", get_m31, set_m31)
        .getter_setter("m32", get_m32, set_m32)
        .getter_setter("m33", get_m33, set_m33)
        .getter_setter("m34", get_m34, set_m34)
        .getter_setter("m41", get_m41, set_m41)
        .getter_setter("m42", get_m42, set_m42)
        .getter_setter("m43", get_m43, set_m43)
        .getter_setter("m44", get_m44, set_m44)
        .method("multiplySelf", mat_multiply_self, 0)
        .method("preMultiplySelf", mat_pre_multiply_self, 0)
        .method("translateSelf", mat_translate_self, 0)
        .method("scaleSelf", mat_scale_self, 0)
        .method("scale3dSelf", mat_scale_3d_self, 0)
        .method("rotateSelf", mat_rotate_self, 0)
        .method("rotateFromVectorSelf", mat_rotate_from_vector_self, 0)
        .method("rotateAxisAngleSelf", mat_rotate_axis_angle_self, 0)
        .method("skewXSelf", mat_skew_x_self, 0)
        .method("skewYSelf", mat_skew_y_self, 0)
        .method("invertSelf", mat_invert_self, 0)
        .method("setMatrixValue", mat_set_matrix_value, 1)
        .static_method("fromMatrix", mat_from_matrix, 0)
        .static_method("fromFloat32Array", mat_from_f32, 1)
        .static_method("fromFloat64Array", mat_from_f64, 1)
        .finish();
}
