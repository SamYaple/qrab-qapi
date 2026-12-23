//! `QapiCommand` and `QapiEvent` implementations.

use crate::{
    attrs::{AttrRange, TypeAttrs, TypeSince, rust_type},
    support::{
        HelperNames, Version, active_check, decoding_selects, deserialize_impl,
        flag_at_newest, serialize_impl, unavailable_decode_error,
        unavailable_error,
    },
};
use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, format_ident, quote};
use syn::{LitStr, Type, ext::IdentExt};

/// Refuse command keys on an item that is no command, an item that is both
/// a command and an event, a return type history that is not one (see
/// [`check_returns_history`]) or that lacks `returns_enum`, the name of its
/// enum, and that name without a history or where it is no identifier.
pub(crate) fn check_command_keys(ta: &TypeAttrs) -> syn::Result<()> {
    if let (Some(_), Some(event)) = (ta.command, ta.event) {
        return Err(syn::Error::new(
            event,
            "qapi: an item is a `command` or an `event`, not both",
        ));
    }
    if ta.command.is_none()
        && let Some((span, key)) = ta.command_keys().next()
    {
        return Err(syn::Error::new(
            span,
            format!("qapi: `{key}` applies only to commands"),
        ));
    }
    check_returns_history(ta)?;
    match (&ta.returns_enum, ta.returns_history.first()) {
        (None, Some(first)) => {
            return Err(syn::Error::new_spanned(
                &first.value,
                "qapi: a `returns(...)` history needs `returns_enum = \"Name\"`, \
                 the name of the enum of its return types",
            ));
        }
        (Some(name), None) => {
            return Err(syn::Error::new_spanned(
                name,
                "qapi: `returns_enum` names the enum of a `returns(...)` history",
            ));
        }
        (Some(name), Some(_)) => {
            returns_enum_ident(name)?;
        }
        (None, None) => {}
    }
    Ok(())
}

/// Refuse a return type history that is not one: a single type, types out of
/// order, outside the command's lifetime or repeated by the next one, a
/// first type not added with the command, which therefore has `added`, or a
/// newest one that disagrees with `returns`.
fn check_returns_history(ta: &TypeAttrs) -> syn::Result<()> {
    if let [only] = ta.returns_history.as_slice() {
        return Err(syn::Error::new_spanned(
            &only.value,
            "qapi: `returns(...)` is the history of a return type that changed, \
             so it lists two or more; give one type as `returns = \"Type\"`",
        ));
    }
    let same = |text: &LitStr| {
        rust_type(text, "returns").map(|ty| ty.to_token_stream().to_string())
    };
    let mut previous: Option<(Version, &LitStr)> = None;
    for TypeSince { added, value, .. } in &ta.returns_history {
        let error =
            |message: String| Err(syn::Error::new_spanned(value, message));
        rust_type(value, "returns")?;
        match (previous, ta.common.since) {
            (Some((before, _)), _) if *added <= before => {
                return error(
                    "qapi: `returns(...)` lists the return types in release order, \
                     each added after the one before"
                        .to_owned(),
                );
            }
            (None, Some(since)) if *added != since => {
                return error(format!(
                    "qapi: the first `returns(...)` is added with the command, at {since}"
                ));
            }
            // Releases before the first type would have none.
            (None, None) => {
                return error(
                    "qapi: the first `returns(...)` is added with the command, which needs \
                     `added`"
                        .to_owned(),
                );
            }
            (Some((_, before)), _) if same(before)? == same(value)? => {
                return error(
                    "qapi: `returns(...)` lists a return type once it changes, \
                     not the same type again"
                        .to_owned(),
                );
            }
            _ => {}
        }
        if let Some(until) = ta.common.until
            && *added >= until
        {
            return error(format!(
                "qapi: `returns(...)` (added {added}) must be earlier than the command's \
                 `removed` ({until})"
            ));
        }
        previous = Some((*added, value));
    }
    if let Some(TypeSince { value: newest, .. }) = ta.returns_history.last() {
        let Some(returns) = &ta.returns else {
            return Err(syn::Error::new_spanned(
                newest,
                "qapi: `returns(...)` comes with `returns = \"Type\"`, the newest return type",
            ));
        };
        if same(returns)? != same(newest)? {
            return Err(syn::Error::new_spanned(
                returns,
                "qapi: `returns` is the newest `returns(...)` value",
            ));
        }
    }
    Ok(())
}

/// The enum of a command's return types that `returns_enum` names.
fn returns_enum_ident(text: &LitStr) -> syn::Result<syn::Ident> {
    text.parse().map_err(|_| {
        syn::Error::new_spanned(
            text,
            "qapi: `returns_enum` is the name of an enum, such as \"QueryTargetReturns\"",
        )
    })
}

pub(crate) fn gen_command_impl(
    name: &syn::Ident,
    vis: &syn::Visibility,
    wn: &str,
    ta: &TypeAttrs,
) -> syn::Result<TokenStream2> {
    // Only a history has the name of an enum (see `check_command_keys`).
    let (returns, returns_enum) = if let Some(text) = &ta.returns_enum {
        let enum_name = returns_enum_ident(text)?;
        let entries = return_entries(ta)?;
        let returns_enum = gen_returns_enum(&enum_name, vis, wn, &entries);
        (enum_name.into_token_stream(), Some(returns_enum))
    } else if let Some(text) = &ta.returns {
        (rust_type(text, "returns")?.into_token_stream(), None)
    } else {
        (quote! { () }, None)
    };
    let oob = flag_at_newest(&ta.allow_oob);
    let preconfig = flag_at_newest(&ta.allow_preconfig);
    let success = !flag_at_newest(&ta.no_success_response);
    // The `unstable` feature without versions marks every release.
    let unstable_feature = ta.unstable.is_empty() && ta.common.unstable_feature;
    let unstable = unstable_feature || flag_at_newest(&ta.unstable);
    let unstable_at = if unstable_feature {
        quote! { true }
    } else {
        command_flag_check(&ta.unstable)
    };
    let oob_at = command_flag_check(&ta.allow_oob);
    let preconfig_at = command_flag_check(&ta.allow_preconfig);
    let no_success_at = command_flag_check(&ta.no_success_response);

    let since = ta.common.since.unwrap_or(Version::ZERO);
    let option = |version: Option<Version>| match version {
        Some(version) => quote! { ::core::option::Option::Some(#version) },
        None => quote! { ::core::option::Option::None },
    };
    let until = option(ta.common.until);
    // The runs of preconfig lie within the command's lifetime. Report the
    // first introduction even when there are several.
    let preconfig_since = ta
        .allow_preconfig
        .iter()
        .map(|range| range.added.or(ta.common.since).unwrap_or(Version::ZERO))
        .min();
    let preconfig_impl = preconfig_since.map(|_| {
        quote! {
            #[allow(deprecated)]
            impl ::qapi::PreconfigSafe for #name {}
        }
    });
    let preconfig_since = option(preconfig_since);

    Ok(quote! {
        #returns_enum

        #[allow(deprecated)]
        impl ::qapi::QapiCommand for #name {
            type Returns = #returns;
            const NAME: &'static str = #wn;
            const ALLOW_OOB: bool = #oob;
            const ALLOW_PRECONFIG: bool = #preconfig;
            const SUCCESS_RESPONSE: bool = #success;
            const UNSTABLE: bool = #unstable;
            const AVAILABLE_SINCE: (u32, u32, u32) = #since;
            const REMOVED_IN: ::core::option::Option<(u32, u32, u32)> = #until;
            const PRECONFIG_SINCE: ::core::option::Option<(u32, u32, u32)> = #preconfig_since;
            fn allows_oob(_version: (u32, u32, u32)) -> bool { #oob_at }
            fn allows_preconfig(_version: (u32, u32, u32)) -> bool { #preconfig_at }
            fn sends_success_response(_version: (u32, u32, u32)) -> bool { !(#no_success_at) }
            fn is_unstable(_version: (u32, u32, u32)) -> bool { #unstable_at }
        }

        #preconfig_impl
    })
}

fn command_flag_check(ranges: &[AttrRange]) -> TokenStream2 {
    let checks = ranges.iter().map(|flag| {
        let since = flag.added.unwrap_or(Version::ZERO);
        match flag.removed {
            Some(until) => quote! { (#since..#until).contains(&_version) },
            None => quote! { _version >= #since },
        }
    });
    quote! { false #(|| (#checks))* }
}

/// A return type of a command's history.
struct ReturnEntry {
    /// The release that introduced it, which names its variant.
    added: Version,
    /// The release that introduced the next one.
    until: Option<Version>,
    variant: syn::Ident,
    ty: Type,
}

fn return_entries(ta: &TypeAttrs) -> syn::Result<Vec<ReturnEntry>> {
    let history = &ta.returns_history;
    let mut entries = Vec::new();
    for (index, &TypeSince { added, ref value, .. }) in
        history.iter().enumerate()
    {
        entries.push(ReturnEntry {
            added,
            until: history.get(index + 1).map(|next| next.added),
            variant: format_ident!("V{}_{}_{}", added.0, added.1, added.2),
            ty: rust_type(value, "returns")?,
        });
    }
    Ok(entries)
}

/// The reply type of a command whose return type changed across its
/// releases: an enum with a variant per return type,
/// named by the release that introduced it. A reply decodes into the variant
/// of the peer's release in a version scope, and into the newest unscoped.
fn gen_returns_enum(
    enum_name: &syn::Ident,
    vis: &syn::Visibility,
    wn: &str,
    entries: &[ReturnEntry],
) -> TokenStream2 {
    let name_str = enum_name.unraw().to_string();
    let mut names =
        HelperNames::new(enum_name, [], entries.iter().map(|entry| &entry.ty));
    let serializer_ty = names.ty("Serializer");
    let serializer = names.ident("serializer");
    let deserializer_ty = names.ty("Deserializer");
    let deserializer = names.ident("deserializer");
    let inner = names.ident("inner");
    let other = names.ident("other");
    let map = names.ident("map");

    let variants = entries.iter().map(|entry| {
        let ReturnEntry { added, until, variant, ty } = entry;
        let doc = match until {
            Some(until) => {
                format!(" The return type from QEMU {added} until {until}.")
            }
            None => format!(" The return type from QEMU {added}."),
        };
        quote! {
            #[doc = #doc]
            #variant(#ty),
        }
    });
    let ser_arms = entries.iter().map(|entry| {
        let ReturnEntry { added, until, variant, .. } = entry;
        let available = active_check(Some(*added), *until);
        let unavailable = unavailable_error(&format!("{name_str}::{variant}"));
        quote! {
            #enum_name::#variant(ref #inner) => {
                if !#available {
                    return ::core::result::Result::Err(#unavailable);
                }
                ::qapi::__private::serde::Serialize::serialize(#inner, #serializer)
            }
        }
    });
    // Newest first, so that unscoped decoding takes the first.
    let decodes = entries.iter().rev().enumerate().map(|(index, entry)| {
        let ReturnEntry { added, until, variant, ty } = entry;
        let selected = decoding_selects(index == 0, active_check(Some(*added), *until));
        let decode = if matches!(ty, Type::Tuple(tuple) if tuple.elems.is_empty()) {
            // A command without a return value replies `{}`.
            let message = format!("{name_str}::{variant}: expected an empty object, found {{}}");
            quote! {
                match <::qapi::__private::serde_json::Value as ::qapi::__private::serde::Deserialize>::deserialize(#deserializer)? {
                    ::qapi::__private::serde_json::Value::Null => ::core::result::Result::Ok(#enum_name::#variant(())),
                    ::qapi::__private::serde_json::Value::Object(#map) if #map.is_empty() => ::core::result::Result::Ok(#enum_name::#variant(())),
                    #other => ::core::result::Result::Err(::qapi::__private::serde::de::Error::custom(::std::format!(
                        #message,
                        ::qapi::__private::Bounded(&#other),
                    ))),
                }
            }
        } else {
            quote! { <#ty as ::qapi::__private::serde::Deserialize>::deserialize(#deserializer).map(#enum_name::#variant) }
        };
        quote! {
            if #selected {
                return #decode;
            }
        }
    });
    let unavailable = unavailable_decode_error(&name_str);
    let doc = format!(
        " The reply of `{wn}`, whose return type changed across QEMU releases: the return type of the peer's release."
    );
    let ser = quote! { match *self { #(#ser_arms)* } };
    let ser = serialize_impl(enum_name, &serializer_ty, &serializer, ser);
    let de = quote! {
        #(#decodes)*
        ::core::result::Result::Err(#unavailable)
    };
    let de = deserialize_impl(enum_name, &deserializer_ty, &deserializer, de);
    quote! {
        #[doc = #doc]
        #[allow(deprecated, clippy::large_enum_variant)]
        #[derive(::core::fmt::Debug, ::core::clone::Clone)]
        #[non_exhaustive]
        #vis enum #enum_name {
            #(#variants)*
        }
        #ser
        #de
    }
}

pub(crate) fn gen_event_impl(name: &syn::Ident, wn: &str) -> TokenStream2 {
    quote! {
        #[allow(deprecated)]
        impl ::qapi::QapiEvent for #name {
            const NAME: &'static str = #wn;
        }
    }
}
