//! Expansion of structs: records, the arguments of commands and the data of
//! events, with their flattened bases and unions.

use crate::{
    attrs::{CommonAttrs, ItemAttrs, TypeAttrs},
    command::{check_command_keys, gen_command_impl, gen_event_impl},
    support::{
        HelperNames, Version, active_check, annotate_item, by_wire_name,
        check_disjoint_wires, decoding_selects, flag_at_newest, probe,
        version_range_check, wire_name,
    },
};
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use std::collections::BTreeMap;
use syn::{DeriveInput, Fields, Type, ext::IdentExt};

mod alias;
mod construct;
mod de;
mod ser;

pub(crate) use alias::alias_note;
#[cfg(test)]
mod tests;

pub(crate) struct FieldInfo {
    pub(crate) ident: syn::Ident,
    pub(crate) ty: Type,
    pub(crate) attrs: ItemAttrs,
}

impl FieldInfo {
    pub(crate) fn wire(&self) -> String {
        wire_name(&self.attrs.name, &self.ident)
    }

    pub(crate) fn is_option(&self) -> bool {
        inner_option_type(&self.ty).is_some()
    }

    /// The type of the field's value, which an `Option` may lack.
    pub(crate) fn value_ty(&self) -> &Type {
        inner_option_type(&self.ty).unwrap_or(&self.ty)
    }

    pub(crate) fn is_flattened(&self) -> bool {
        self.attrs.flatten.is_some()
    }

    /// Whether the field holds the branch of the struct's union.
    pub(crate) fn is_union(&self) -> bool {
        self.attrs.union_field.is_some()
    }

    pub(crate) fn is_discriminator(&self) -> bool {
        !self.attrs.discriminator.is_empty()
    }

    /// Whether the field has a version lifetime.
    pub(crate) fn is_gated(&self) -> bool {
        self.attrs.common.since.is_some() || self.attrs.common.until.is_some()
    }

    pub(crate) fn active(&self) -> TokenStream2 {
        active_check(self.attrs.common.since, self.attrs.common.until)
    }

    /// Whether the field is one of the release that decoding reads the
    /// object as: the scoped version, or unscoped the newest. `None` for a
    /// field without a lifetime, which always is.
    pub(crate) fn selected(&self) -> Option<TokenStream2> {
        let CommonAttrs { since, until, .. } = self.attrs.common;
        version_range_check(since, until)
            .map(|active| decoding_selects(until.is_none(), active))
    }

    /// [`Self::selected`], `true` for a field without a lifetime.
    pub(crate) fn current(&self) -> TokenStream2 {
        self.selected().unwrap_or_else(|| quote! { true })
    }

    /// The field's lifetime, with the type's bound for one that it leaves
    /// open.
    fn lifetime(&self, ta: &TypeAttrs) -> (Option<Version>, Option<Version>) {
        let CommonAttrs { since, until, .. } = self.attrs.common;
        (since.or(ta.common.since), until.or(ta.common.until))
    }

    /// The runs of releases in which the field is its union's
    /// discriminator, from `added` (or the field's `added`) until `removed`
    /// (or the field's `removed`); `None` is a bound that neither gives.
    pub(crate) fn discriminator_runs(
        &self,
    ) -> Vec<(Option<Version>, Option<Version>)> {
        self.attrs
            .discriminator
            .iter()
            .map(|range| {
                (
                    range.added.or(self.attrs.common.since),
                    range.removed.or(self.attrs.common.until),
                )
            })
            .collect()
    }

    /// Whether the field is the discriminator in `qapi::qemu_version()`.
    pub(crate) fn discriminates(&self) -> TokenStream2 {
        let checks = self
            .discriminator_runs()
            .into_iter()
            .map(|(added, removed)| active_check(added, removed));
        quote! { (false #(|| #checks)*) }
    }

    /// Whether the field is the discriminator in the newest release.
    pub(crate) fn discriminates_at_newest(&self) -> bool {
        self.discriminator_runs()
            .into_iter()
            .any(|(_, removed)| removed.is_none())
    }
}

/// The implementations of a struct, whose fields this checks.
pub(crate) fn gen_struct(
    input_ast: &mut DeriveInput,
    ta: &TypeAttrs,
) -> syn::Result<TokenStream2> {
    let struct_name = input_ast.ident.clone();
    if let Some(span) = ta.union_branch {
        return Err(syn::Error::new(
            span,
            "qapi: `union_branch` applies only to enums",
        ));
    }
    check_command_keys(ta)?;
    alias::check_alias(ta)?;

    // Entry-point dispatches on the same `input_ast.data` variant, so this
    // branch is an internal invariant, not user-reachable.
    let syn::Data::Struct(data) = &mut input_ast.data else {
        unreachable!("gen_struct called with non-struct DeriveInput");
    };
    if let Fields::Unnamed(unnamed) = &data.fields {
        return Err(syn::Error::new_spanned(
            unnamed,
            "qapi: tuple structs are not supported; use named fields",
        ));
    }

    let mut fields = Vec::new();
    for field in &data.fields {
        let attrs = ItemAttrs::parse(&field.attrs, ta)?;
        let info = FieldInfo {
            // Every field of a `Fields::Named` carries an identifier.
            ident: field.ident.clone().expect("named field"),
            ty: field.ty.clone(),
            attrs,
        };
        check_field(&info)?;
        fields.push(info);
    }
    check_fields(ta, &fields)?;

    for (field, info) in data.fields.iter_mut().zip(&fields) {
        annotate_item(&mut field.attrs, &info.attrs.common, "field");
        // The field's type may be Rust `#[deprecated]`; declaring the field
        // is no use of it, so it warns only where code names it.
        field.attrs.push(syn::parse_quote! { #[allow(deprecated)] });
    }

    let mut shared = by_wire_name(members(&fields), |field| {
        (field.wire(), &field.attrs.common)
    });
    shared.retain(|_, group| group.len() > 1);
    let mut expansion = StructExpansion {
        names: HelperNames::new(
            &struct_name,
            fields.iter().map(|field| &field.ident),
            fields.iter().map(|field| &field.ty),
        ),
        name: &struct_name,
        name_str: struct_name.unraw().to_string(),
        wire_name: ta.name.as_ref().map_or_else(
            || struct_name.unraw().to_string(),
            |name| name.value(),
        ),
        ta,
        fields: &fields,
        shared,
    };
    let flattened = fields.iter().any(FieldInfo::is_flattened);
    let ser = if flattened {
        expansion.ser_flattened()
    } else {
        expansion.ser_plain()
    };
    let de =
        if flattened { expansion.de_flattened() } else { expansion.de_plain() };
    let command = if ta.command.is_some() {
        gen_command_impl(
            &struct_name,
            &input_ast.vis,
            &expansion.wire_name,
            ta,
        )?
    } else {
        TokenStream2::new()
    };
    let event = if ta.event.is_some() {
        gen_event_impl(&struct_name, &expansion.wire_name)
    } else {
        TokenStream2::new()
    };
    let display = expansion.display();
    let members = expansion.members_impl();
    let construction =
        construct::construction(&struct_name, &input_ast.vis, &fields);
    Ok(quote! {
        #ser
        #de
        #members
        #command
        #event
        #display
        #construction
    })
}

/// The keys of one field that contradict each other or its type.
fn check_field(field: &FieldInfo) -> syn::Result<()> {
    let attrs = &field.attrs;
    if attrs.name.as_deref() == Some("") {
        return Err(syn::Error::new_spanned(
            &field.ident,
            "qapi: the `name` of a field must not be empty",
        ));
    }
    if field.is_gated() && !field.is_option() {
        return Err(syn::Error::new_spanned(
            &field.ty,
            "qapi: a field with `added` or `removed` must be an `Option`, \
             since peers outside its lifetime do not send it",
        ));
    }
    if let Some(span) = attrs.required
        && !field.is_option()
    {
        return Err(syn::Error::new(
            span,
            "qapi: `required` marks an `Option` field that the peer's version requires",
        ));
    }
    if let Some(span) = attrs.union_field
        && attrs.flatten.is_none()
    {
        return Err(syn::Error::new(
            span,
            "qapi: a `union` field is `flatten`ed into the struct",
        ));
    }
    if attrs.flatten.is_some()
        && let Some(range) = attrs.discriminator.first()
    {
        return Err(syn::Error::new(
            range.span,
            "qapi: a `discriminator` is a member of the struct, not `flatten`ed",
        ));
    }
    if let Some(span) = attrs.flatten {
        let member_keys = [
            (attrs.name.is_some(), "name"),
            (attrs.required.is_some(), "required"),
            (!attrs.common.deprecated.is_empty(), "deprecated"),
            (attrs.common.deprecated_feature, "feature"),
            (attrs.common.unstable_feature, "feature"),
            (attrs.common.condition.is_some(), "condition"),
        ];
        if let Some((_, key)) =
            member_keys.into_iter().find(|(given, _)| *given)
        {
            return Err(syn::Error::new(
                span,
                format!(
                    "qapi: a `flatten`ed field has no member of its own, so it takes no `{key}`"
                ),
            ));
        }
    }
    Ok(())
}

/// The keys that only make sense together across the fields.
fn check_fields(ta: &TypeAttrs, fields: &[FieldInfo]) -> syn::Result<()> {
    let mut unions = fields
        .iter()
        .filter_map(|field| Some((field.attrs.union_field?, field)));
    let union = unions.next();
    if let Some((span, _)) = unions.next() {
        return Err(syn::Error::new(
            span,
            "qapi: a struct has at most one `union` field",
        ));
    }
    let discriminators = discriminators(fields);
    match (union, discriminators.first()) {
        (Some((span, _)), None) => {
            return Err(syn::Error::new(
                span,
                "qapi: a `union` field needs a `discriminator` field to select its branch",
            ));
        }
        (None, Some(discriminator)) => {
            return Err(syn::Error::new_spanned(
                &discriminator.ident,
                "qapi: a `discriminator` selects the branch of a `union` field, which the struct lacks",
            ));
        }
        (Some((_, union)), Some(first)) => {
            check_discriminator_runs(ta, union, &discriminators)?;
            let several = discriminators.len() > 1;
            if !union.is_option() && (several || first.is_option()) {
                let why = if several {
                    "version-alternate discriminators"
                } else {
                    "an optional discriminator"
                };
                return Err(syn::Error::new_spanned(
                    &union.ty,
                    format!(
                        "qapi: a union field with {why} must be `Option<T>`"
                    ),
                ));
            }
        }
        (None, None) => {}
    }
    if union.is_none()
        && let Some(range) = ta.simple_union.first()
    {
        return Err(syn::Error::new(
            range.span,
            "qapi: `simple_union` describes the layout of a `union` field, which the struct lacks",
        ));
    }
    // Fields that share a wire name thereby have lifetimes, and so are
    // options (see `check_field`).
    check_disjoint_wires(
        members(fields)
            .map(|field| (field.wire(), &field.attrs.common, &field.ident)),
    )
}

/// A run of releases in which a field is the discriminator, with the
/// type's lifetime for a bound that the field leaves open.
struct DiscriminatorRun<'a> {
    field: &'a FieldInfo,
    /// The field's place among the discriminators, for errors.
    order: usize,
    /// Where the run is given, for errors.
    span: Span,
    start: Option<Version>,
    end: Option<Version>,
}

impl DiscriminatorRun<'_> {
    fn error(&self, message: String) -> syn::Error {
        syn::Error::new(self.span, message)
    }

    /// The error of a run that starts before `previous` ends, which names
    /// their fields in the order of declaration.
    fn overlap_error(&self, previous: &Self) -> syn::Error {
        let mut runs = [previous, self];
        runs.sort_by_key(|run| run.order);
        let [first, second] = runs.map(|run| run.field.ident.unraw());
        self.error(if previous.order == self.order {
            format!("qapi: the `discriminator` runs of `{first}` overlap")
        } else {
            format!(
                "qapi: discriminators `{first}` and `{second}` overlap; in each release one \
                 member selects the branch"
            )
        })
    }
}

/// The runs of the discriminators in order of release, once each is known
/// to lie within its field's lifetime and to give no bound that is the
/// field's own.
fn sorted_runs<'a>(
    ta: &TypeAttrs,
    discriminators: &[&'a FieldInfo],
) -> syn::Result<Vec<DiscriminatorRun<'a>>> {
    let mut runs = Vec::new();
    for (order, &field) in discriminators.iter().enumerate() {
        let (since, until) = field.lifetime(ta);
        for range in &field.attrs.discriminator {
            let run = DiscriminatorRun {
                field,
                order,
                span: range.span,
                start: range.added.or(since),
                end: range.removed.or(until),
            };
            if let Some(added) = range.added
                && since == Some(added)
            {
                return Err(run.error(format!(
                    "qapi: `discriminator` (added {added}) starts with the field; leave its \
                     `added` out"
                )));
            }
            range.check_within(
                "discriminator",
                &[("field", &field.attrs.common), ("type", &ta.common)],
            )?;
            if let Some(removed) = range.removed
                && until == Some(removed)
            {
                return Err(run.error(format!(
                    "qapi: `discriminator` (removed {removed}) ends with the field; leave its \
                     `removed` out"
                )));
            }
            runs.push(run);
        }
    }
    // An open start sorts first, as `None` does.
    runs.sort_by_key(|run| run.start);
    Ok(runs)
}

/// Check the runs of the discriminators of `union`: each lies within its
/// field's lifetime and gives no bound that is the field's own, and
/// together they cover the union field's lifetime without overlapping, so
/// that in each release that has the union one member selects its branch,
/// as `CpuInfoFast.target` takes over from `arch` in 3.0. A bound that the
/// field or the union field leaves open is the type's.
fn check_discriminator_runs(
    ta: &TypeAttrs,
    union: &FieldInfo,
    discriminators: &[&FieldInfo],
) -> syn::Result<()> {
    let runs = sorted_runs(ta, discriminators)?;
    let (since, until) = union.lifetime(ta);
    let gap = |run: &DiscriminatorRun,
               from: Option<Version>,
               until: Option<Version>| {
        let releases = match (from, until) {
            (Some(from), Some(until)) => format!("from {from} until {until}"),
            (Some(from), None) => format!("from {from} on"),
            (None, Some(until)) => format!("before {until}"),
            (None, None) => "in any release".to_owned(),
        };
        Err(run.error(format!(
            "qapi: no `discriminator` selects the branch of `{}` {releases}",
            union.ident.unraw()
        )))
    };
    // A union has a discriminator (see `check_fields`), so a run.
    let (first, last) = (&runs[0], &runs[runs.len() - 1]);
    if let Some(since) = since
        && first.start < Some(since)
    {
        return Err(first.error(format!(
            "qapi: `discriminator` must not start before the `union` field's `added` ({since})"
        )));
    }
    if first.start != since {
        return gap(first, since, first.start);
    }
    for (previous, run) in runs.iter().zip(&runs[1..]) {
        if previous.end.is_none() || run.start < previous.end {
            return Err(run.overlap_error(previous));
        }
        if run.start != previous.end {
            return gap(run, previous.end, run.start);
        }
    }
    if let Some(until) = until
        && last.end.is_none_or(|end| end > until)
    {
        return Err(last.error(format!(
            "qapi: `discriminator` must end by the `union` field's `removed` ({until})"
        )));
    }
    if last.end != until {
        return gap(last, last.end, until);
    }
    Ok(())
}

pub(crate) struct StructExpansion<'a> {
    pub(crate) names: HelperNames,
    pub(crate) name: &'a syn::Ident,
    /// The unraw Rust name, for errors.
    pub(crate) name_str: String,
    /// The QAPI name.
    pub(crate) wire_name: String,
    pub(crate) ta: &'a TypeAttrs,
    pub(crate) fields: &'a [FieldInfo],
    /// The members that share a wire name, by that name: the version
    /// alternates of a member whose type changed, such as a discriminator
    /// (`NumaOptions.type` is `NumaOptionsKind` until 2.9 and
    /// `NumaOptionsType` after), newest first.
    pub(crate) shared: BTreeMap<String, Vec<&'a FieldInfo>>,
}

impl StructExpansion<'_> {
    /// The Rust name, `Type.field`, that errors and warnings use.
    pub(crate) fn path(&self, field: &FieldInfo) -> String {
        format!("{}.{}", self.name_str, field.ident.unraw())
    }

    /// The members that share their wire name with no other.
    pub(crate) fn lone_members(&self) -> impl Iterator<Item = &FieldInfo> {
        members(self.fields)
            .filter(|field| !self.shared.contains_key(&field.wire()))
    }

    /// Whether a member with the wire name is one of the release that
    /// decoding reads the object as.
    pub(crate) fn wire_current(&self, wire: &str) -> TokenStream2 {
        let current = members(self.fields)
            .filter(|field| field.wire() == wire)
            .map(FieldInfo::current);
        quote! { (false #(|| #current)*) }
    }

    /// How the flattened `field` holds the member `wire` of `object`, as
    /// a `Takes`: what its type answers, where decoding selects the field.
    /// `branch` is the wire tag of the union's branch, an `Option<String>`:
    /// without one no branch is decoded, which takes nothing. A historical
    /// simple union takes `data`, which holds its branch.
    pub(crate) fn flattened_takes(
        &self,
        field: &FieldInfo,
        wire: &syn::Ident,
        branch: &syn::Ident,
        object: &syn::Ident,
    ) -> TokenStream2 {
        let nothing = quote! { ::qapi::__private::Takes::Nothing };
        let takes = if !field.is_union() {
            probe(
                &field.ty,
                quote! { takes(#wire, ::core::option::Option::None, #object) },
            )
        } else {
            let branch = quote! { ::core::option::Option::as_deref(&#branch) };
            let takes =
                probe(&field.ty, quote! { takes(#wire, #branch, #object) });
            let takes = quote! {
                (if ::core::option::Option::is_some(&#branch) { #takes } else { #nothing })
            };
            if self.ta.simple_union.is_empty() {
                takes
            } else {
                let simple = self.simple_union_layout(true);
                quote! {
                    (if #simple {
                        if #wire == "data" { ::qapi::__private::Takes::Member } else { #nothing }
                    } else {
                        #takes
                    })
                }
            }
        };
        match field.selected() {
            Some(selected) => {
                quote! { (if #selected { #takes } else { #nothing }) }
            }
            None => takes,
        }
    }

    /// Whether the historical simple-union layout, with the branch payload
    /// under `data`, applies. Unscoped decoding takes the newest layout;
    /// serialization and scoped decoding the version's.
    pub(crate) fn simple_union_layout(&self, decoding: bool) -> TokenStream2 {
        let ranges = &self.ta.simple_union;
        if ranges.is_empty() {
            return quote! { false };
        }
        let checks =
            ranges.iter().map(|range| active_check(range.added, range.removed));
        let active = quote! { (false #(|| #checks)*) };
        if decoding {
            decoding_selects(flag_at_newest(ranges), active)
        } else {
            active
        }
    }

    /// `Display` writes the QAPI name, followed for a record by the fields
    /// that are set, as `name(field=value, ...)` with each value in its
    /// `Debug` form: a member under its wire name and a flattened field,
    /// which has no `name`, under its Rust name.
    fn display(&mut self) -> TokenStream2 {
        let name = self.name;
        let wire_name = &self.wire_name;
        let formatter = self.names.ident("formatter");
        if self.ta.command.is_some() || self.fields.is_empty() {
            return quote! {
                #[allow(deprecated)]
                impl ::core::fmt::Display for #name {
                    fn fmt(&self, #formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                        ::core::fmt::Formatter::write_str(#formatter, #wire_name)
                    }
                }
            };
        }
        let separator = self.names.ident("separator");
        let value = self.names.ident("value");
        let fields = self.fields.iter().map(|field| {
            let ident = &field.ident;
            let label = field.wire();
            let write = quote! {
                ::core::write!(#formatter, "{}{}={:?}", #separator, #label, #value)?;
                #separator = ", ";
            };
            if field.is_option() {
                quote! {
                    if let ::core::option::Option::Some(ref #value) = self.#ident {
                        #write
                    }
                }
            } else {
                quote! { { let #value = &self.#ident; #write } }
            }
        });
        quote! {
            #[allow(deprecated, unused_assignments)]
            impl ::core::fmt::Display for #name {
                fn fmt(&self, #formatter: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                    ::core::fmt::Formatter::write_str(#formatter, #wire_name)?;
                    ::core::fmt::Formatter::write_str(#formatter, "(")?;
                    let mut #separator = "";
                    #(#fields)*
                    ::core::fmt::Formatter::write_str(#formatter, ")")
                }
            }
        }
    }
}

/// The members among `fields`, which have a wire name of their own.
pub(crate) fn members(
    fields: &[FieldInfo],
) -> impl Iterator<Item = &FieldInfo> {
    fields.iter().filter(|field| !field.is_flattened())
}

/// The flattened bases among `fields`, whose members are the struct's.
pub(crate) fn bases(fields: &[FieldInfo]) -> impl Iterator<Item = &FieldInfo> {
    fields.iter().filter(|field| field.is_flattened() && !field.is_union())
}

/// The union field among `fields`, of which a struct has at most one (see
/// `check_fields`).
pub(crate) fn union_field(fields: &[FieldInfo]) -> Option<&FieldInfo> {
    fields.iter().find(|field| field.is_union())
}

/// The discriminators among `fields`, of which one selects the branch in
/// each release of the union field (see `check_discriminator_runs`).
pub(crate) fn discriminators(fields: &[FieldInfo]) -> Vec<&FieldInfo> {
    fields.iter().filter(|field| field.is_discriminator()).collect()
}

/// Extract the inner type `T` from `Option<T>`. Returns `None` if the type
/// is not `Option`.
pub(crate) fn inner_option_type(ty: &Type) -> Option<&Type> {
    if let Type::Path(tp) = ty
        && let Some(seg) = tp.path.segments.last()
        && seg.ident == "Option"
        && let syn::PathArguments::AngleBracketed(args) = &seg.arguments
        && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
    {
        return Some(inner);
    }
    None
}
