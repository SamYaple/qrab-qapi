//! Version-aware `Deserialize` implementations for structs.

use crate::{
    structs::{
        FieldInfo, StructExpansion, bases, discriminators, inner_option_type,
        members, union_field,
    },
    support::{
        decoding_selects, deserialization_guard, deserialize_impl, probe,
        strongest, unavailable_decode_error,
    },
};
use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use std::collections::{BTreeMap, BTreeSet};
use syn::ext::IdentExt;

/// The local variables that both decoders of a struct have, and the errors
/// that they return.
struct Locals {
    /// The unraw Rust name of the struct, for errors.
    name_str: String,
    error_ty: TokenStream2,
    /// The slot of each field, by the field's Rust name.
    slots: BTreeMap<String, syn::Ident>,
    /// The raw JSON value of each wire name that several members share.
    raw: BTreeMap<String, syn::Ident>,
    raw_value: syn::Ident,
    error: syn::Ident,
    result: syn::Ident,
}

impl Locals {
    fn slot(&self, field: &FieldInfo) -> &syn::Ident {
        &self.slots[&field.ident.to_string()]
    }

    /// The error with a message, which is an expression.
    fn custom(&self, message: impl ToTokens) -> TokenStream2 {
        let error_ty = &self.error_ty;
        quote! { <#error_ty as ::qapi::__private::serde::de::Error>::custom(#message) }
    }

    /// The error for a member that does not decode, or without a wire name
    /// for the struct: the local `error` after the name.
    fn invalid(&self, wire: Option<&str>) -> TokenStream2 {
        let context = match wire {
            Some(wire) => format!("{}.{wire}: {{}}", self.name_str),
            None => format!("{}: {{}}", self.name_str),
        };
        let error = &self.error;
        self.custom(quote! { ::std::format!(#context, #error) })
    }

    /// The error for a member that the value lacks, named with the type as
    /// the expansion's other errors are.
    fn missing(&self, wire: &str) -> TokenStream2 {
        self.custom(format!("{}: missing field `{wire}`", self.name_str))
    }
}

/// The local variables of the decoder of a struct with flattened fields.
struct ObjectLocals {
    /// The JSON object, which the members take their values out of.
    map: syn::Ident,
    /// The values that they keep for the branch of the union.
    kept: syn::Ident,
    /// The closure that says how the flattened fields hold the member `wire`
    /// of `object`.
    flat_takes: syn::Ident,
    wire: syn::Ident,
    object: syn::Ident,
    /// The wire tag of the branch, an `Option<String>`, and as a `&str`.
    branch_tag: syn::Ident,
    tag: syn::Ident,
    /// What the branch decodes.
    payload: syn::Ident,
    common: Locals,
}

impl StructExpansion<'_> {
    fn locals(&mut self, error_ty: TokenStream2) -> Locals {
        let result = self.names.ident("result");
        let raw_value = self.names.ident("raw_value");
        let error = self.names.ident("error");
        let slots = self
            .fields
            .iter()
            .map(|field| {
                let slot =
                    self.names.ident(&format!("field_{}", field.ident.unraw()));
                (field.ident.to_string(), slot)
            })
            .collect();
        let raw = self
            .shared
            .keys()
            .map(|wire| {
                let encoded: String =
                    wire.bytes().map(|byte| format!("{byte:02x}")).collect();
                let raw = self.names.ident(&format!("raw_{encoded}"));
                (wire.clone(), raw)
            })
            .collect();
        let name_str = self.name_str.clone();
        Locals { name_str, error_ty, slots, raw, raw_value, error, result }
    }

    /// Decode the raw value of a shared wire name into the one version
    /// alternate of `group` that decoding selects, keeping that alternate's
    /// error. In a scope that none of them is active in, the value is
    /// refused.
    fn decode_alternates(
        &self,
        locals: &Locals,
        wire: &str,
        group: &[&FieldInfo],
    ) -> TokenStream2 {
        let Locals { raw_value, error, .. } = locals;
        let raw = &locals.raw[wire];
        let invalid = locals.invalid(Some(wire));
        let branches = group.iter().enumerate().map(|(index, field)| {
            let slot = locals.slot(field);
            let inner =
                inner_option_type(&field.ty).expect("alternates are options");
            let selected = decoding_selects(index == 0, field.active());
            quote! {
                if #selected {
                    #slot = ::core::option::Option::Some(
                        ::qapi::__private::serde_json::from_value::<#inner>(#raw_value).map_err(|#error| { #invalid })?,
                    );
                } else
            }
        });
        let unavailable = unavailable_decode_error(&self.path(group[0]));
        quote! {
            if let ::core::option::Option::Some(#raw_value) = #raw {
                #(#branches)* {
                    return ::core::result::Result::Err(#unavailable);
                }
            }
        }
    }

    /// Declare the slots of the shared wire names' alternates.
    fn alternate_slots(&self, locals: &Locals) -> TokenStream2 {
        let declarations = self.shared.values().flatten().map(|field| {
            let slot = locals.slot(field);
            let ty = &field.ty;
            quote! { let mut #slot: #ty = ::core::option::Option::None; }
        });
        quote! { #(#declarations)* }
    }

    /// The end of a decoder: the struct with the values of the slots. An
    /// `Option` takes its slot as it is, and a flattened field too, whose
    /// slot holds the value itself; any other field requires a value. In a
    /// peer's version scope, refuse a struct without a field that the
    /// version requires.
    fn finish(&self, locals: &Locals) -> TokenStream2 {
        let name = self.name;
        let result = &locals.result;
        let values = self.fields.iter().map(|field| {
            let ident = &field.ident;
            let slot = locals.slot(field);
            if field.is_option() || field.is_flattened() {
                quote! { #ident: #slot }
            } else {
                let missing = locals.missing(&field.wire());
                quote! { #ident: #slot.ok_or_else(|| #missing)? }
            }
        });
        let required = self
            .fields
            .iter()
            .filter(|field| field.attrs.required.is_some())
            .map(|field| {
                let ident = &field.ident;
                let missing = locals.custom(format!(
                    "{}: missing required field `{}`",
                    self.name_str,
                    field.wire()
                ));
                let active = field.active();
                quote! {
                    if ::qapi::scoped_qemu_version().is_some() && #active && #result.#ident.is_none() {
                        return ::core::result::Result::Err(#missing);
                    }
                }
            });
        quote! {
            let #result = #name { #(#values),* };
            #(#required)*
            ::core::result::Result::Ok(#result)
        }
    }

    /// A struct without flattened fields: decoded as a map, key by key.
    pub(crate) fn de_plain(&mut self) -> TokenStream2 {
        let name = self.name;
        let deserializer_ty = self.names.ty("Deserializer");
        let deserializer = self.names.ident("deserializer");
        let visitor_ty = self.names.ty("Visitor");
        let access_ty = self.names.ty("MapAccess");
        let access = self.names.ident("access");
        let formatter = self.names.ident("formatter");
        let key = self.names.ident("key");
        let locals = self.locals(quote! { #access_ty::Error });
        let name_str = &self.name_str;
        let type_guard = deserialization_guard(name_str, &self.ta.common);

        let lone = self.lone_members().map(|field| {
            let ty = field.value_ty();
            (field.wire(), locals.slot(field), quote! { #ty })
        });
        let shared = locals.raw.iter().map(|(wire, raw)| {
            (wire.clone(), raw, quote! { ::qapi::__private::serde_json::Value })
        });
        let (declarations, arms): (Vec<_>, Vec<_>) = lone
            .chain(shared)
            .map(|(wire, slot, ty)| (
                quote! { let mut #slot: ::core::option::Option<#ty> = ::core::option::Option::None; },
                quote! {
                    #wire => { #slot = ::core::option::Option::Some(::qapi::__private::serde::de::MapAccess::next_value::<#ty>(&mut #access)?); }
                },
            ))
            .unzip();
        let alternate_slots = self.alternate_slots(&locals);
        let alternates = self
            .shared
            .iter()
            .map(|(wire, group)| self.decode_alternates(&locals, wire, group));
        let finish = self.finish(&locals);
        let body = quote! {
            #type_guard
            struct #visitor_ty;
            impl<'de> ::qapi::__private::serde::de::Visitor<'de> for #visitor_ty {
                type Value = #name;
                fn expecting(&self, #formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                    ::core::fmt::Formatter::write_str(#formatter, #name_str)
                }
                fn visit_map<#access_ty>(self, mut #access: #access_ty) -> ::core::result::Result<Self::Value, #access_ty::Error>
                where #access_ty: ::qapi::__private::serde::de::MapAccess<'de> {
                    #(#declarations)*
                    while let ::core::option::Option::Some(#key) = ::qapi::__private::serde::de::MapAccess::next_key::<::qapi::__private::Key<'de>>(&mut #access)? {
                        match #key.as_str() {
                            #(#arms)*
                            _ => { let _ = ::qapi::__private::serde::de::MapAccess::next_value::<::qapi::__private::serde::de::IgnoredAny>(&mut #access)?; }
                        }
                    }
                    #alternate_slots
                    #(#alternates)*
                    #finish
                }
            }
            ::qapi::__private::serde::Deserializer::deserialize_map(#deserializer, #visitor_ty)
        };
        deserialize_impl(name, &deserializer_ty, &deserializer, body)
    }

    /// The wire tag of the branch that the union field decodes from
    /// `object`, as an `Option<String>`: the value of the member that is
    /// the discriminator in the peer's release, or unscoped in the newest
    /// that the build represents. A discriminator that shares its wire
    /// name gives the tag where it is the alternate that decoding selects.
    /// A value that does not decode is an error of the decoder with
    /// `locals`, or without them names no branch. `tag` and `raw_value`
    /// name locals.
    fn branch_tag(
        &self,
        object: &syn::Ident,
        [tag, raw_value]: [&syn::Ident; 2],
        locals: Option<&Locals>,
    ) -> TokenStream2 {
        let discriminators = discriminators(self.fields);
        let single = discriminators.len() == 1;
        let tags = discriminators.iter().map(|field| {
            let wire = field.wire();
            let ty = field.value_ty();
            let decoded = quote! {
                ::qapi::__private::serde_json::from_value::<#ty>(::core::clone::Clone::clone(#raw_value))
            };
            let value = match locals {
                Some(locals) => {
                    let error = &locals.error;
                    let invalid = locals.invalid(Some(&wire));
                    quote! {
                        match #object.get(#wire) {
                            ::core::option::Option::Some(#raw_value) => ::core::option::Option::Some(
                                ::std::string::ToString::to_string(&#decoded.map_err(|#error| #invalid)?),
                            ),
                            ::core::option::Option::None => ::core::option::Option::None,
                        }
                    }
                }
                None => quote! {
                    match #object.get(#wire).map(|#raw_value| #decoded) {
                        ::core::option::Option::Some(::core::result::Result::Ok(#raw_value)) => {
                            ::core::option::Option::Some(::std::string::ToString::to_string(&#raw_value))
                        }
                        _ => ::core::option::Option::None,
                    }
                },
            };
            let discriminates = (!single).then(|| {
                decoding_selects(field.discriminates_at_newest(), field.discriminates())
            });
            let alternate = self.shared.get(&wire).map(|group| {
                decoding_selects(std::ptr::eq(group[0], *field), field.active())
            });
            let conditions: Vec<_> =
                discriminates.into_iter().chain(alternate).collect();
            if conditions.is_empty() {
                value
            } else {
                quote! {
                    if #(#conditions)&&* { #value } else { ::core::option::Option::None }
                }
            }
        });
        // In each release one member is the discriminator (see
        // `check_discriminator_runs`): the first that has a tag gives it.
        quote! { {
            let mut #tag: ::core::option::Option<::std::string::String> = ::core::option::Option::None;
            #(
                if ::core::option::Option::is_none(&#tag) {
                    #tag = #tags;
                }
            )*
            #tag
        } }
    }

    /// The wire names the struct decodes from an object: its members', its
    /// flattened bases' and its union branches', and `data` for a historical
    /// simple union. A flattened struct that holds it buffers only these. It
    /// takes those that have a member of the release that decoding reads
    /// the object as, and otherwise what its flattened fields take: the
    /// union field for the branch that the object selects.
    pub(crate) fn members_impl(&mut self) -> TokenStream2 {
        let name = self.name;
        let wire = self.names.ident("wire");
        let branch = self.names.ident("branch");
        let object = self.names.ident("object");
        let tag = self.names.ident("tag");
        let raw_value = self.names.ident("raw_value");
        let mut wires: BTreeSet<String> =
            members(self.fields).map(FieldInfo::wire).collect();
        let current = wires.iter().map(|wire| {
            let current = self.wire_current(wire);
            quote! { #wire => #current, }
        });
        let own_takes = quote! {
            (match #wire { #(#current)* _ => false })
        };
        if !self.ta.simple_union.is_empty() {
            wires.insert("data".to_owned());
        }
        let own = if wires.is_empty() {
            quote! { false }
        } else {
            let wires = wires.iter();
            quote! { ::core::matches!(#wire, #(#wires)|*) }
        };
        let flattened = self.fields.iter().filter(|field| field.is_flattened());
        let knows = flattened.clone().map(|field| {
            let knows = probe(&field.ty, quote! { knows(#wire) });
            quote! { || #knows }
        });
        let flattened_takes = strongest(flattened.map(|field| {
            let takes = self.flattened_takes(field, &wire, &branch, &object);
            if !field.is_union() {
                return takes;
            }
            let tag = self.branch_tag(&object, [&tag, &raw_value], None);
            quote! { {
                let #branch: ::core::option::Option<::std::string::String> = #tag;
                #takes
            } }
        }));
        quote! {
            #[allow(deprecated)]
            impl ::qapi::__private::QapiMembers for #name {
                fn knows(#wire: &str) -> bool {
                    #own #(#knows)*
                }
                fn takes(
                    #wire: &str,
                    _: ::core::option::Option<&str>,
                    #object: &::qapi::__private::serde_json::Map<::std::string::String, ::qapi::__private::serde_json::Value>,
                ) -> ::qapi::__private::Takes {
                    if #own_takes {
                        return ::qapi::__private::Takes::Member;
                    }
                    #flattened_takes
                }
            }
        }
    }

    /// A struct with flattened bases or a union: decoded from the JSON
    /// object, whose members the struct's fields take out before the
    /// bases decode the rest and the union its branch.
    ///
    /// A full-history type can hold a wire name twice, as a member and
    /// in a flattened field: QEMU 9.1 moved `handle` from the members
    /// of `SevInfo` into a branch. A member that is none of the release
    /// that decoding reads the object as therefore leaves the value to a
    /// flattened field that holds it. Where none does, it keeps the
    /// value, as the lone member of a plain struct does:
    /// `qapi::__private::take_member` decides, and keeps for a branch
    /// written by hand the members that it decoded before.
    pub(crate) fn de_flattened(&mut self) -> TokenStream2 {
        let deserializer_ty = self.names.ty("Deserializer");
        let deserializer = self.names.ident("deserializer");
        let locals = ObjectLocals {
            map: self.names.ident("map"),
            kept: self.names.ident("kept"),
            flat_takes: self.names.ident("flat_takes"),
            wire: self.names.ident("wire"),
            object: self.names.ident("object"),
            branch_tag: self.names.ident("branch_tag"),
            tag: self.names.ident("tag"),
            payload: self.names.ident("payload"),
            common: self.locals(quote! { #deserializer_ty::Error }),
        };
        let ObjectLocals { map, branch_tag, tag, common, .. } = &locals;
        let name_str = &self.name_str;
        let type_guard = deserialization_guard(name_str, &self.ta.common);
        let alternate_slots = self.alternate_slots(common);

        let union = union_field(self.fields);
        // The wire tag of the branch says what the union field holds. It is
        // read before the members take their values out.
        let read_tag = union.map(|_| {
            let value =
                self.branch_tag(map, [tag, &common.raw_value], Some(common));
            quote! {
                let #branch_tag: ::core::option::Option<::std::string::String> = #value;
            }
        });
        // A union has a discriminator, so a member too.
        let has_members = members(self.fields).next().is_some();
        let map_mut = has_members.then(|| quote! { mut });
        let flat_takes = has_members.then(|| self.flat_takes(&locals));
        let members = self.decode_members(&locals);
        let payload = union.map(|_| self.union_payload(&locals));
        let flattened = self
            .fields
            .iter()
            .filter(|field| field.is_flattened())
            .map(|field| self.decode_flattened(&locals, field));
        let finish = self.finish(common);
        let body = quote! {
            #type_guard
            let #map_mut #map = ::qapi::__private::deserialize_object(
                #deserializer,
                #name_str,
                <Self as ::qapi::__private::QapiMembers>::knows,
            )?;
            #alternate_slots
            #read_tag
            #flat_takes
            #members
            #payload
            #(#flattened)*
            #finish
        };
        deserialize_impl(self.name, &deserializer_ty, &deserializer, body)
    }

    /// Declare what `take_member` needs: how the flattened bases and the
    /// branch of the union hold a wire name of the object, and the values
    /// that are kept for the branch.
    fn flat_takes(&self, locals: &ObjectLocals) -> TokenStream2 {
        let ObjectLocals { kept, flat_takes, wire, object, branch_tag, .. } =
            locals;
        let takes =
            |field| self.flattened_takes(field, wire, branch_tag, object);
        let of_bases = strongest(bases(self.fields).map(takes));
        let of_branch = strongest(union_field(self.fields).map(takes));
        quote! {
            let mut #kept = ::qapi::__private::serde_json::Map::new();
            let #flat_takes = |
                #wire: &str,
                #object: &::qapi::__private::serde_json::Map<::std::string::String, ::qapi::__private::serde_json::Value>,
            | -> (::qapi::__private::Takes, ::qapi::__private::Takes) {
                (#of_bases, #of_branch)
            };
        }
    }

    /// Decode the members from the values that they take out of the object:
    /// the discriminators first, then the others.
    fn decode_members(&self, locals: &ObjectLocals) -> TokenStream2 {
        let ObjectLocals { map, kept, flat_takes, common, .. } = locals;
        let Locals { raw_value, error, .. } = common;
        // The value of a wire name for the `members` that have it.
        let taken = |wire: &str, members: &[&FieldInfo]| {
            let current = members.iter().map(|member| member.current());
            quote! {
                ::qapi::__private::take_member(
                    &mut #map,
                    &mut #kept,
                    #wire,
                    false #(|| #current)*,
                    &#flat_takes,
                )
            }
        };
        let lone = self.lone_members().map(|field| {
            let wire = field.wire();
            let slot = common.slot(field);
            let ty = field.value_ty();
            let taken = taken(&wire, &[field]);
            let invalid = common.invalid(Some(&wire));
            let decode = quote! {
                let #slot: ::core::option::Option<#ty> = match #taken {
                    ::core::option::Option::Some(#raw_value) => ::core::option::Option::Some(
                        ::qapi::__private::serde_json::from_value::<#ty>(#raw_value).map_err(|#error| #invalid)?,
                    ),
                    ::core::option::Option::None => ::core::option::Option::None,
                };
            };
            (field.is_discriminator(), decode)
        });
        let shared = self.shared.iter().map(|(wire, group)| {
            let raw = &common.raw[wire];
            let taken = taken(wire, group);
            let alternates = self.decode_alternates(common, wire, group);
            let decode = quote! {
                let #raw = #taken;
                #alternates
            };
            (group.iter().any(|field| field.is_discriminator()), decode)
        });
        let (first, rest): (Vec<_>, Vec<_>) =
            lone.chain(shared).partition(|(discriminator, _)| *discriminator);
        first.into_iter().chain(rest).map(|(_, decode)| decode).collect()
    }

    /// Put together what the branch decodes: the values that the members
    /// leave in the object and those that they keep for it, or `data` in the
    /// historical layout of a simple union.
    fn union_payload(&self, locals: &ObjectLocals) -> TokenStream2 {
        let ObjectLocals { map, kept, object, payload, common, .. } = locals;
        let simple = self.simple_union_layout(true);
        let missing = common.missing("data");
        // A flattened base reads the object after the members leave it.
        // Without one the payload takes the object itself.
        let (data, left) = if bases(self.fields).next().is_some() {
            (
                quote! { #map.get("data").cloned() },
                quote! { ::core::clone::Clone::clone(&#map) },
            )
        } else {
            (
                quote! { #map.remove("data") },
                quote! { ::core::mem::take(&mut #map) },
            )
        };
        quote! {
            let #payload = if #simple {
                #data.or_else(|| #kept.remove("data")).ok_or_else(|| #missing)?
            } else {
                let mut #object = #left;
                ::core::iter::Extend::extend(&mut #object, #kept);
                ::qapi::__private::serde_json::Value::Object(#object)
            };
        }
    }

    /// Decode a flattened field: a base from what the members leave in the
    /// object, the union field from its payload.
    fn decode_flattened(
        &self,
        locals: &ObjectLocals,
        field: &FieldInfo,
    ) -> TokenStream2 {
        let ObjectLocals { map, common, .. } = locals;
        let slot = common.slot(field);
        let ty = &field.ty;
        let decode = if field.is_union() {
            self.decode_branch(locals, field)
        } else {
            let error = &common.error;
            let invalid = common.invalid(None);
            quote! {
                ::qapi::__private::serde_json::from_value::<#ty>(::qapi::__private::serde_json::Value::Object(::core::clone::Clone::clone(&#map)))
                    .map_err(|#error| #invalid)?
            }
        };
        // A gated field is an `Option` (see `check_field`).
        let decode = match field.selected() {
            Some(selected) => quote! {
                if #selected { #decode } else { ::core::option::Option::None }
            },
            None => decode,
        };
        quote! { let #slot: #ty = #decode; }
    }

    /// Decode the branch that the wire tag selects. Without a tag there is
    /// none, which is an error where the discriminator is required.
    fn decode_branch(
        &self,
        locals: &ObjectLocals,
        union: &FieldInfo,
    ) -> TokenStream2 {
        let ObjectLocals { branch_tag, tag, payload, common, .. } = locals;
        let error = &common.error;
        let failed = common.custom(error);
        let ty = union.value_ty();
        let mut branch = quote! {
            <#ty as ::qapi::QapiFlatUnion>::deserialize_variant_value(
                #tag,
                #payload,
            ).map_err(|#error| #failed)?
        };
        if union.is_option() {
            branch = quote! { ::core::option::Option::Some(#branch) };
        }
        let without_tag = match discriminators(self.fields).as_slice() {
            [single] if !single.is_option() => {
                let missing = common.missing(&single.wire());
                quote! { return ::core::result::Result::Err(#missing) }
            }
            // The union field is an `Option` then (see `check_fields`).
            _ => quote! { ::core::option::Option::None },
        };
        quote! { {
            match #branch_tag.as_deref() {
                ::core::option::Option::Some(#tag) => #branch,
                ::core::option::Option::None => #without_tag,
            }
        } }
    }
}
