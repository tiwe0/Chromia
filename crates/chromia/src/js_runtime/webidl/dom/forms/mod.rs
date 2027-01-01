//! Wave 8 Slice B: Native V8 HTML Form Controls (`323..=336`), `ValidityState`
//! (`344`), and the named `Option` constructor (`[Exposed=Window]` only).
//!
//! Registers a per-context hook so both main window and child iframe realms
//! bind `Array.prototype[Symbol.iterator]` onto `HTMLFormElement.prototype` and
//! `HTMLSelectElement.prototype` and install the named `Option` constructor
//! sharing `HTMLOptionElement.prototype` with zero per-realm template leaks.

mod controls;
mod form_el;
mod input_el;
mod meter_progress_output;
mod option_el;
mod select_option;
mod selection;
mod state;
pub(crate) mod validity;

pub(crate) use input_el::set_input_files_native;
pub(crate) use select_option::{
    select_add_option, select_remove_option, select_set_index_item, select_set_length,
    select_set_selected_index,
};
pub(crate) use state::{
    FormControlStore, collect_form_listed_ids, collect_select_option_ids, input_type_of,
    is_input_checked, select_selected_index, set_input_checked,
};

use crate::js_runtime::webidl::builder::{get_prop, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// Isolate-scoped cache holding ONE `v8::FunctionTemplate` for the named
/// `Option` constructor so child iframe realms instantiate realm-distinct
/// functions with zero template leaks.
struct OptionCtorTemplate(v8::Global<v8::FunctionTemplate>);

fn get_or_create_option_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    if let Some(existing) = scope.get_slot::<OptionCtorTemplate>().map(|t| t.0.clone()) {
        return v8::Local::new(scope, &existing);
    }
    let tmpl = v8::FunctionTemplate::builder(option_el::option_named_ctor)
        .length(0)
        .build(scope);
    if let Some(name) = v8::String::new(scope, "Option") {
        tmpl.set_class_name(name);
    }
    scope.set_slot(OptionCtorTemplate(v8::Global::new(scope, tmpl)));
    tmpl
}

fn bind_proto_symbol_iterator(scope: &mut v8::PinScope, id: InterfaceId) {
    let global = scope.get_current_context().global(scope);
    let Some(arr_proto) = get_prop(scope, global, "Array")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|ctor| get_prop(scope, ctor, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(proto) = WebIdlStore::get_prototype(scope, id) else {
        return;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    if let Some(arr_iter) = arr_proto.get(scope, sym_iter.into()) {
        let _ = proto.define_own_property(
            scope,
            sym_iter.into(),
            arr_iter,
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

/// Instantiate the named `Option` constructor sharing `HTMLOptionElement.prototype`
/// WITHOUT writing to `globalThis` (used by lazy data property getters).
pub(crate) fn instantiate_named_option_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    let opt_proto = WebIdlStore::get_prototype(scope, InterfaceId::HtmlOptionElement)?;
    let tmpl = get_or_create_option_template(scope);
    let opt_fn = tmpl.get_function(scope)?;
    if let Some(pk) = v8_str(scope, "prototype") {
        let _ = opt_fn.define_own_property(
            scope,
            pk.into(),
            opt_proto.into(),
            v8::PropertyAttribute::READ_ONLY
                | v8::PropertyAttribute::DONT_ENUM
                | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    Some(opt_fn)
}

/// Bind `Array.prototype[Symbol.iterator]` onto `HTMLFormElement.prototype`
/// and `HTMLSelectElement.prototype` in the current context.
pub(crate) fn wire_context_iterators(scope: &mut v8::PinScope) {
    bind_proto_symbol_iterator(scope, InterfaceId::HtmlFormElement);
    bind_proto_symbol_iterator(scope, InterfaceId::HtmlSelectElement);
}

fn install_named_option_ctor(scope: &mut v8::PinScope) {
    if WebIdlStore::is_suppressing_global_define(scope) {
        return;
    }
    let Some(opt_fn) = instantiate_named_option_ctor(scope) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    if let Some(key) = v8_str(scope, "Option") {
        let _ = global.define_own_property(
            scope,
            key.into(),
            opt_fn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

fn install_forms_context_hook(scope: &mut v8::PinScope) {
    wire_context_iterators(scope);
    install_named_option_ctor(scope);
}

/// Install `ValidityState` and all 14 native HTML Form Control interfaces plus
/// the named `Option` constructor in the current Window context.
pub(crate) fn install(scope: &mut v8::PinScope) {
    FormControlStore::ensure(scope);
    validity::install_validity_state(scope);
    form_el::install_form(scope);
    input_el::install_input(scope);
    select_option::install_select(scope);
    option_el::install_option_and_optgroup(scope);
    controls::install_other_controls(scope);
    meter_progress_output::install_meter_progress_output(scope);

    if !WebIdlStore::is_suppressing_global_define(scope) {
        install_forms_context_hook(scope);
        WebIdlStore::register_context_hook(scope, install_forms_context_hook);
    }
}

/// Clear all transient form control state on warm page reuse.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    FormControlStore::clear(scope);
}
