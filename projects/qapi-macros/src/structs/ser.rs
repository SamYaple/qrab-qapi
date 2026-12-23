//! Version-aware `Serialize` implementations for structs.

use crate::{
    structs::{StructExpansion, discriminators, union_field},
    support::{
        deprecation_warning, serialization_guard, serialize_impl,
        unavailable_error,
    },
};
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

impl StructExpansion<'_> {
    /// Before anything is written: refuse a field set outside its lifetime
    /// and a required one left unset, and warn once about a deprecated field
    /// that is set.
    fn field_checks(&self) -> TokenStream2 {
        let name_str = &self.name_str;
        let checks = self.fields.iter().map(|field| {
            let ident = &field.ident;
            let path = self.path(field);
            let present = if field.is_option() {
                quote! { self.#ident.is_some() }
            } else {
                quote! { true }
            };
            let available = field.is_gated().then(|| {
                let active = field.active();
                let unavailable = unavailable_error(&path);
                quote! {
                    if #present && !#active {
                        return ::core::result::Result::Err(#unavailable);
                    }
                }
            });
            let required = field.attrs.required.map(|_| {
                let active = field.active();
                let message = format!("{name_str}: missing required field `{}`", field.wire());
                quote! {
                    if #active && self.#ident.is_none() {
                        return ::core::result::Result::Err(::qapi::__private::serde::ser::Error::custom(#message));
                    }
                }
            });
            let deprecated = (!field.attrs.common.deprecated.is_empty()).then(|| {
                let warning = deprecation_warning(&path, &field.attrs.common.deprecated);
                quote! { if #present { #warning } }
            });
            quote! { #available #required #deprecated }
        });
        quote! { #(#checks)* }
    }

    /// A struct without flattened fields: a Serde struct of its members.
    pub(crate) fn ser_plain(&mut self) -> TokenStream2 {
        let name = self.name;
        let wire_name = &self.wire_name;
        let serializer_ty = self.names.ty("Serializer");
        let serializer = self.names.ident("serializer");
        let state = self.names.ident("state");
        let value = self.names.ident("value");
        let type_guard = serialization_guard(&self.name_str, &self.ta.common);
        let checks = self.field_checks();
        let counts = self.fields.iter().map(|field| {
            let ident = &field.ident;
            if field.is_option() {
                quote! { + ::core::primitive::usize::from(self.#ident.is_some()) }
            } else {
                quote! { + 1usize }
            }
        });
        let fields = self.fields.iter().map(|field| {
            let ident = &field.ident;
            let wire = field.wire();
            if field.is_option() {
                quote! {
                    if let ::core::option::Option::Some(ref #value) = self.#ident {
                        ::qapi::__private::serde::ser::SerializeStruct::serialize_field(&mut #state, #wire, #value)?;
                    }
                }
            } else {
                quote! {
                    ::qapi::__private::serde::ser::SerializeStruct::serialize_field(&mut #state, #wire, &self.#ident)?;
                }
            }
        });
        let state_mut = (!self.fields.is_empty()).then(|| quote! { mut });
        let body = quote! {
            #type_guard
            #checks
            let #state_mut #state = ::qapi::__private::serde::Serializer::serialize_struct(#serializer, #wire_name, 0usize #(#counts)*)?;
            #(#fields)*
            ::qapi::__private::serde::ser::SerializeStruct::end(#state)
        };
        serialize_impl(name, &serializer_ty, &serializer, body)
    }

    /// A struct with flattened bases or a union: a map of its members and
    /// the members of its flattened fields, each key once.
    pub(crate) fn ser_flattened(&mut self) -> TokenStream2 {
        let name = self.name;
        let serializer_ty = self.names.ty("Serializer");
        let serializer = self.names.ident("serializer");
        let state = self.names.ident("state");
        let keys = self.names.ident("keys");
        let value = self.names.ident("value");
        let flat = self.names.ident("flat");
        let key = self.names.ident("key");
        let member = self.names.ident("member");
        let type_guard = serialization_guard(&self.name_str, &self.ta.common);
        let checks = self.field_checks();
        let union_checks = self.union_discriminator_checks();
        let name_str = &self.name_str;
        let duplicate = format!("{name_str}: duplicate member `{{}}`");
        let emit = |key: TokenStream2, value: TokenStream2| {
            quote! {
                if !#keys.insert(::std::string::String::from(#key)) {
                    return ::core::result::Result::Err(::qapi::__private::serde::ser::Error::custom(::std::format!(#duplicate, #key)));
                }
                ::qapi::__private::serde::ser::SerializeMap::serialize_entry(&mut #state, #key, #value)?;
            }
        };
        let fields = self.fields.iter().map(|field| {
            let ident = &field.ident;
            // Whether the payload is the member `data`, as a union's can be.
            let nested = if field.is_union() {
                self.simple_union_layout(false)
            } else {
                quote! { false }
            };
            let body = if field.is_flattened() {
                let into_data = emit(quote! { "data" }, quote! { &#flat });
                let each = emit(quote! { #key.as_str() }, quote! { &#member });
                let not_object = format!(
                    "{}: a flattened payload must serialize to an object",
                    self.path(field)
                );
                quote! {
                    let #flat = ::qapi::__private::serde_json::to_value(#value).map_err(::qapi::__private::serde::ser::Error::custom)?;
                    if #nested {
                        #into_data
                    } else if let ::qapi::__private::serde_json::Value::Object(#flat) = #flat {
                        for (#key, #member) in #flat {
                            #each
                        }
                    } else if !#flat.is_null() {
                        return ::core::result::Result::Err(::qapi::__private::serde::ser::Error::custom(#not_object));
                    }
                }
            } else {
                let wire = field.wire();
                emit(quote! { #wire }, quote! { #value })
            };
            if field.is_option() {
                let missing_payload = (field.is_union()
                    && !self.ta.simple_union.is_empty())
                .then(|| {
                    let message = format!("{name_str}: missing simple union payload");
                    quote! {
                        if #nested && self.#ident.is_none() {
                            return ::core::result::Result::Err(::qapi::__private::serde::ser::Error::custom(#message));
                        }
                    }
                });
                quote! {
                    #missing_payload
                    if let ::core::option::Option::Some(ref #value) = self.#ident {
                        #body
                    }
                }
            } else {
                quote! { { let #value = &self.#ident; #body } }
            }
        });
        let body = quote! {
            #type_guard
            #checks
            #union_checks
            let mut #state = ::qapi::__private::serde::Serializer::serialize_map(#serializer, ::core::option::Option::None)?;
            let mut #keys = ::std::collections::BTreeSet::<::std::string::String>::new();
            #(#fields)*
            ::qapi::__private::serde::ser::SerializeMap::end(#state)
        };
        serialize_impl(name, &serializer_ty, &serializer, body)
    }

    /// Refuse a union whose payload is a different branch from the one its
    /// discriminator names: the member that is the discriminator in the
    /// version being serialized.
    fn union_discriminator_checks(&mut self) -> Option<TokenStream2> {
        let union = union_field(self.fields)?;
        let name_str = &self.name_str;
        let payload = self.names.ident("union_payload");
        let tag = self.names.ident("union_tag");
        let mut checks = Vec::new();
        for field in discriminators(self.fields) {
            let ident = &field.ident;
            let value = self.names.ident("discriminator_value");
            let discriminates = field.discriminates();
            let present = if field.is_option() {
                quote! { #discriminates && self.#ident.is_some() }
            } else {
                discriminates
            };
            let message = format!(
                "{name_str}: discriminator `{}` is `{{}}`, but the payload is branch `{{}}`",
                field.wire()
            );
            // A discriminator set outside its lifetime is refused
            // before, so those that are set are active.
            checks.push(quote! {
                if #present {
                    let #value = ::qapi::__private::serde_json::to_value(&self.#ident).map_err(::qapi::__private::serde::ser::Error::custom)?;
                    if #value.as_str() != ::core::option::Option::Some(#tag) {
                        return ::core::result::Result::Err(::qapi::__private::serde::ser::Error::custom(::std::format!(
                            #message,
                            #value.as_str().map_or_else(|| #value.to_string(), ::std::string::ToString::to_string),
                            #tag,
                        )));
                    }
                } else
            });
        }
        let ident = &union.ident;
        let ty = union.value_ty();
        let check = |payload: TokenStream2| {
            quote! {
                if let ::core::option::Option::Some(#tag) = <#ty as ::qapi::QapiFlatUnion>::wire_tag(#payload) {
                    #(#checks)* {}
                }
            }
        };
        // A branch set outside its lifetime is refused before.
        Some(if union.is_option() {
            let check = check(quote! { #payload });
            quote! {
                if let ::core::option::Option::Some(ref #payload) = self.#ident {
                    #check
                }
            }
        } else {
            check(quote! { &self.#ident })
        })
    }
}
