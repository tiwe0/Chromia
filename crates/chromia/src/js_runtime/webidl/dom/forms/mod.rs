//! Wave 8 Slice B: Native V8 HTML Form Controls (`323..=336`), `ValidityState`
//! (`344`), and the named `Option` constructor (`[Exposed=Window]` only).
//!
//! Registers a per-context hook so both main window and child iframe realms
//! bind `Array.prototype[Symbol.iterator]` onto `HTMLFormElement.prototype` and
//! `HTMLSelectElement.prototype` and install the named `Option` constructor
//! sharing `HTMLOptionElement.prototype`.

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
    FormControlStore, collapse_spaces, collect_form_listed_ids, collect_select_option_ids,
    copy_what_was_typed, input_type_of, is_input_checked, select_selected_index, set_input_checked,
};

use crate::js_runtime::webidl::builder::{define_lazy_on_global, get_prop, named_constructor};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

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

fn option_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let id = InterfaceId::HtmlOptionElement;
    let constructor = option_el::option_named_ctor;
    if let Some(option) = named_constructor(scope, &args, "Option", id, constructor) {
        rv.set(option.into());
    }
}

fn install_named_option_ctor(scope: &mut v8::PinScope) {
    let none = v8::undefined(scope).into();
    define_lazy_on_global(scope, "Option", option_getter, none);
}

fn install_forms_context_hook(scope: &mut v8::PinScope) {
    bind_proto_symbol_iterator(scope, InterfaceId::HtmlFormElement);
    bind_proto_symbol_iterator(scope, InterfaceId::HtmlSelectElement);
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

    install_forms_context_hook(scope);
    WebIdlStore::register_context_hook(scope, install_forms_context_hook);
}

/// Clear all transient form control state on warm page reuse.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    FormControlStore::clear(scope);
}
