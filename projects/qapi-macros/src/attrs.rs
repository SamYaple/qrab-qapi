//! The `#[qapi(...)]` attribute model and its parser.
//!
//! The keys are the interface between `qrab-qapi-codegen` and this crate, so
//! a key, value or form that the parser does not know is a compile error
//! spanned at it rather than something to skip. Values are string literals
//! without a suffix, and versions are `MAJOR.MINOR.PATCH` ones.
//!
//! On a type, in the attribute's arguments or in further `#[qapi(...)]`
//! attributes of the item:
//!
//! - `name = "Name"` (the QAPI name, where it is not the Rust one),
//!   `added = "V"`, `removed = "V"`, `condition = "C"`;
//! - the repeatable `deprecated(added = "V", removed = "V")` (`removed`
//!   may be left out) and `unstable(added = "V", removed = "V")` (either
//!   bound may be left out);
//! - the repeatable `feature = "deprecated"` and `feature = "unstable"`:
//!   QAPI's built-in features;
//! - on structs: `command`, `event`, the repeatable `simple_union`, and on
//!   commands `returns = "Type"`, the repeatable `returns(added = "V", value
//!   = "Type")` with `returns_enum = "Name"`, the name of the enum of those
//!   return types, and the repeatable flags `allow_oob`, `allow_preconfig`
//!   and `no_success_response`; each flag and `simple_union` is bare or has
//!   a version range;
//! - on structs that are neither commands nor events: `alias(added = "V",
//!   value = "Type")`, the type that the struct is the same as on the wire
//!   from `added`, which a build whose minimum is at or after `added` has as
//!   a deprecated alias instead of the struct; `added` lies within the
//!   struct's lifetime;
//! - on enums: `union_branch`.
//!
//! On a member of a type: `name = "wire"`, `added`, `removed`,
//! `condition`, `deprecated(...)` and `feature` as above.
//! A struct field also takes `flatten`, the repeatable `discriminator`,
//! `union` and `required`. A bare `discriminator` makes the field its
//! union's discriminator in every release that has it, and
//! `discriminator(added = "V", removed = "V")` (either bound may be left
//! out, to start or end with the field) in that run of releases only, as
//! `CpuInfoFast.arch` is until 3.0, where `target` takes over while `arch`
//! lasts until 6.0. A bound of a run is not the field's own, which leaving
//! it out gives. The runs lie within the field's lifetime and the union
//! field's, and in each release of the union field exactly one run is the
//! discriminator.
//! A `flatten`ed field has no member of its own, so it takes
//! only `added`, `removed` and `union`.
//!
//! Only the keys called repeatable above may appear more than once on one
//! item, counting all of its `#[qapi(...)]` attributes together, and a
//! feature only once. A `condition` is not empty. A lifetime ends after it
//! starts, and a member's lies within its type's. Each deprecation lies
//! within its item's lifetime, after the deprecations before it, and so
//! does each range of a type's flag, such as `unstable`, after the ranges
//! of that flag before it; a bare flag holds for the whole lifetime.
//! Further keys are written `#[qapi(...)]`, on the type or member they
//! describe, and never on the payload of a variant.
//!
//! The features apply where no version says more: `feature = "deprecated"`
//! without `deprecated(...)` makes the item Rust `#[deprecated]`, and
//! `feature = "unstable"` on a type without `unstable(...)` documents it as
//! unstable, as it does a member. QAPI's other features, and the build
//! conditions of features, would change nothing in the expansion, so they
//! are errors like any other unknown key or value.

use crate::support::Version;
use proc_macro2::Span;
use syn::{
    Expr, ExprLit, Ident, Lit, LitStr, MacroDelimiter, Meta, MetaList,
    MetaNameValue, Path, Token, Type,
    ext::IdentExt,
    parenthesized,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    spanned::Spanned,
};

/// The lifetime of a flag such as `unstable`: from `added` (or the start)
/// until `removed` (or for good). A bare flag has neither.
pub(crate) struct AttrRange {
    /// The key, for errors.
    pub(crate) span: Span,
    pub(crate) added: Option<Version>,
    pub(crate) removed: Option<Version>,
}

/// A run of releases that deprecate an item: from `added` until `removed`,
/// or while the item lasts.
pub(crate) struct Deprecation {
    /// The `deprecated(...)` item, for errors.
    span: Span,
    pub(crate) added: Version,
    pub(crate) removed: Option<Version>,
}

/// A type from a release on, `key(added = "V", value = "Type")`: the one that
/// a struct is an `alias` of, or a return type in the history of a command.
pub(crate) struct TypeSince {
    /// The key, for errors.
    pub(crate) span: Span,
    pub(crate) added: Version,
    pub(crate) value: LitStr,
}

/// The keys that a type and its members both take.
#[derive(Default)]
pub(crate) struct CommonAttrs {
    pub(crate) since: Option<Version>,
    pub(crate) until: Option<Version>,
    pub(crate) deprecated: Vec<Deprecation>,
    pub(crate) condition: Option<String>,
    /// `feature = "deprecated"` and `feature = "unstable"`.
    pub(crate) deprecated_feature: bool,
    pub(crate) unstable_feature: bool,
    /// Where `added` and `removed` were given, for their errors.
    added_span: Option<Span>,
    removed_span: Option<Span>,
}

/// The keys of a type. A flag holds the span of its key.
#[derive(Default)]
pub(crate) struct TypeAttrs {
    pub(crate) common: CommonAttrs,
    pub(crate) name: Option<LitStr>,
    pub(crate) unstable: Vec<AttrRange>,
    pub(crate) returns: Option<LitStr>,
    pub(crate) returns_history: Vec<TypeSince>,
    pub(crate) returns_enum: Option<LitStr>,
    pub(crate) alias: Option<TypeSince>,
    pub(crate) allow_oob: Vec<AttrRange>,
    pub(crate) allow_preconfig: Vec<AttrRange>,
    pub(crate) no_success_response: Vec<AttrRange>,
    pub(crate) command: Option<Span>,
    pub(crate) event: Option<Span>,
    pub(crate) union_branch: Option<Span>,
    pub(crate) simple_union: Vec<AttrRange>,
}

/// The keys of a member of a type.
#[derive(Default)]
pub(crate) struct ItemAttrs {
    pub(crate) common: CommonAttrs,
    pub(crate) name: Option<String>,
    /// The flags of a field, each the span of its key.
    pub(crate) flatten: Option<Span>,
    /// The runs of releases in which the field is its union's
    /// discriminator; a bare `discriminator` is one without bounds.
    pub(crate) discriminator: Vec<AttrRange>,
    pub(crate) union_field: Option<Span>,
    pub(crate) required: Option<Span>,
}

impl ItemAttrs {
    /// The first key that only a struct field takes, for a variant's error.
    pub(crate) fn field_key(&self) -> Option<(Span, &'static str)> {
        [
            (self.flatten, "flatten"),
            (
                self.discriminator.first().map(|range| range.span),
                "discriminator",
            ),
            (self.union_field, "union"),
            (self.required, "required"),
        ]
        .into_iter()
        .find_map(|(span, key)| Some((span?, key)))
    }
}

/// The comma-separated items of a `#[qapi(...)]` attribute or a nested list.
pub(crate) type Items = Punctuated<Item, Token![,]>;

pub(crate) fn parse_items(input: ParseStream) -> syn::Result<Items> {
    Punctuated::parse_terminated(input)
}

/// An item of a `#[qapi(...)]` attribute or a nested list.
pub(crate) struct Item {
    /// The key as written, but for the `r#` of a raw identifier.
    key: String,
    meta: Meta,
}

impl Parse for Item {
    /// Unlike `Meta`'s own parser, this reads a Rust keyword as a key, so
    /// that one such as `if` is reported as an unknown key rather than a
    /// syntax error.
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let ident = Ident::parse_any(input)?;
        let key = ident.unraw().to_string();
        let path = Path::from(ident);
        let meta = if input.peek(Token![=]) {
            Meta::NameValue(MetaNameValue {
                path,
                eq_token: input.parse()?,
                value: input.parse()?,
            })
        } else if input.peek(syn::token::Paren) {
            let content;
            let paren = parenthesized!(content in input);
            Meta::List(MetaList {
                path,
                delimiter: MacroDelimiter::Paren(paren),
                tokens: content.parse()?,
            })
        } else {
            Meta::Path(path)
        };
        Ok(Self { key, meta })
    }
}

impl Item {
    fn key_span(&self) -> Span {
        self.meta.path().span()
    }

    fn unknown(&self) -> syn::Error {
        syn::Error::new_spanned(
            self.meta.path(),
            format!("qapi: unknown key `{}`", self.key),
        )
    }

    /// Store the value of a key that may appear only once.
    fn once<T>(&self, slot: &mut Option<T>, value: T) -> syn::Result<()> {
        if slot.is_some() {
            return Err(syn::Error::new_spanned(
                self.meta.path(),
                format!("qapi: duplicate key `{}`", self.key),
            ));
        }
        *slot = Some(value);
        Ok(())
    }

    /// Set a bare flag, such as `union_branch`, that may appear only once.
    fn once_flag(&self, slot: &mut Option<Span>) -> syn::Result<()> {
        if !matches!(self.meta, Meta::Path(_)) {
            return Err(syn::Error::new_spanned(
                &self.meta,
                format!("qapi: `{}` takes no value", self.key),
            ));
        }
        self.once(slot, self.key_span())
    }

    /// The string literal of `key = "value"`.
    fn text(&self) -> syn::Result<&LitStr> {
        match &self.meta {
            Meta::NameValue(MetaNameValue {
                value: Expr::Lit(ExprLit { lit: Lit::Str(text), .. }),
                ..
            }) if text.suffix().is_empty() => Ok(text),
            Meta::NameValue(nv) => Err(syn::Error::new_spanned(
                &nv.value,
                format!("qapi: `{}` takes a string literal", self.key),
            )),
            meta => Err(syn::Error::new_spanned(
                meta,
                format!("qapi: expected `{} = \"...\"`", self.key),
            )),
        }
    }

    /// The string literal of a key whose value, `what` in the error, must
    /// not be empty.
    fn nonempty_text(&self, what: &str) -> syn::Result<&LitStr> {
        let text = self.text()?;
        if text.value().is_empty() {
            return Err(syn::Error::new_spanned(
                text,
                format!("qapi: {what} must not be empty"),
            ));
        }
        Ok(text)
    }

    /// The version of `key = "MAJOR.MINOR.PATCH"`.
    fn version(&self) -> syn::Result<Version> {
        let text = self.text()?;
        Version::parse(&text.value()).ok_or_else(|| {
            syn::Error::new_spanned(
                text,
                format!(
                    "qapi: `{}` must be a QEMU version such as \"9.2.0\"",
                    self.key
                ),
            )
        })
    }

    /// The items of `key(...)`.
    fn items(&self) -> syn::Result<Items> {
        match &self.meta {
            Meta::List(list) => list.parse_args_with(parse_items),
            meta => Err(syn::Error::new_spanned(
                meta,
                format!("qapi: expected `{}(...)`", self.key),
            )),
        }
    }

    /// The error of a `key(...)` that lacks the keys `what`.
    fn needs(&self, what: &str) -> syn::Error {
        syn::Error::new_spanned(
            &self.meta,
            format!("qapi: `{}(...)` needs {what}", self.key),
        )
    }
}

/// Whether the attribute is `qapi`, alone or under a path.
pub(crate) fn is_qapi(attr: &syn::Attribute) -> bool {
    attr.path().segments.last().is_some_and(|last| last.ident == "qapi")
}

/// The `#[qapi(...)]` attributes among `attrs`, parsed into their items.
/// The attribute's keys are written `#[qapi(...)]` alone: under a path such
/// as `#[qapi_macros::qapi(...)]` they would be another expansion of the
/// attribute, or on a member an attribute that nothing reads.
pub(crate) fn qapi_attr_items(
    attrs: &[syn::Attribute],
) -> impl Iterator<Item = syn::Result<Items>> + '_ {
    attrs.iter().filter(|attr| is_qapi(attr)).map(|attr| match &attr.meta {
        _ if !attr.path().is_ident("qapi") => Err(syn::Error::new_spanned(
            attr.path(),
            "qapi: write the keys of a type or member as `#[qapi(...)]`",
        )),
        Meta::List(list)
            if matches!(list.delimiter, MacroDelimiter::Paren(_)) =>
        {
            list.parse_args_with(parse_items)
        }
        meta => Err(syn::Error::new_spanned(
            meta,
            "qapi: expected `#[qapi(key = \"value\", ...)]`",
        )),
    })
}

/// An error at `removed` unless it is later than `added`.
fn check_order(
    added: Option<Version>,
    removed: Option<Version>,
    span: Option<Span>,
) -> syn::Result<()> {
    if let (Some(added), Some(removed), Some(span)) = (added, removed, span)
        && removed <= added
    {
        return Err(syn::Error::new(
            span,
            format!(
                "qapi: `removed` ({removed}) must be later than `added` ({added})"
            ),
        ));
    }
    Ok(())
}

impl AttrRange {
    /// Parse `key(added = "X", removed = "Y")`; either bound, or both, may
    /// be left out.
    fn parse_bounds(item: &Item) -> syn::Result<Self> {
        let mut range =
            Self { span: item.key_span(), added: None, removed: None };
        let mut removed_span = None;
        for bound in &item.items()? {
            match bound.key.as_str() {
                "added" => bound.once(&mut range.added, bound.version()?)?,
                "removed" => {
                    bound.once(&mut range.removed, bound.version()?)?;
                    removed_span = Some(bound.meta.span());
                }
                _ => return Err(bound.unknown()),
            }
        }
        check_order(range.added, range.removed, removed_span)?;
        Ok(range)
    }

    /// Parse the range of a flag, which has at least one bound.
    fn parse(item: &Item) -> syn::Result<Self> {
        let range = Self::parse_bounds(item)?;
        if range.added.is_none() && range.removed.is_none() {
            return Err(item.needs("`added` or `removed`"));
        }
        Ok(range)
    }

    /// A bare flag, or a flag with a version range.
    fn parse_flag(item: &Item) -> syn::Result<Self> {
        match item.meta {
            Meta::Path(_) => {
                Ok(Self { span: item.key_span(), added: None, removed: None })
            }
            _ => Self::parse(item),
        }
    }

    /// Check that the range, given with `key`, lies within the lifetime of
    /// its `owners`, each named for the error: the first that has a bound
    /// gives it.
    pub(crate) fn check_within(
        &self,
        key: &str,
        owners: &[(&str, &CommonAttrs)],
    ) -> syn::Result<()> {
        let since = owners
            .iter()
            .find_map(|(owner, attrs)| Some((owner, attrs.since?)));
        let until = owners
            .iter()
            .find_map(|(owner, attrs)| Some((owner, attrs.until?)));
        let message = if let Some(added) = self.added
            && let Some((owner, since)) = since
            && added < since
        {
            format!(
                "(added {added}) must not start before the {owner}'s `added` ({since})"
            )
        } else if let Some(added) = self.added
            && let Some((owner, until)) = until
            && added >= until
        {
            format!(
                "(added {added}) must start before the {owner}'s `removed` ({until})"
            )
        } else if let Some(removed) = self.removed
            && let Some((owner, since)) = since
            && removed <= since
        {
            format!(
                "(removed {removed}) must end after the {owner}'s `added` ({since})"
            )
        } else if let Some(removed) = self.removed
            && let Some((owner, until)) = until
            && removed > until
        {
            format!(
                "(removed {removed}) must end by the {owner}'s `removed` ({until})"
            )
        } else {
            return Ok(());
        };
        Err(syn::Error::new(self.span, format!("qapi: `{key}` {message}")))
    }
}

impl Deprecation {
    /// Parse `deprecated(added = "X", removed = "Y")`, where `removed` ends
    /// a deprecation that a later release drops while the item lasts.
    fn parse(item: &Item) -> syn::Result<Self> {
        let AttrRange { added, removed, .. } = AttrRange::parse_bounds(item)?;
        let added = added.ok_or_else(|| item.needs("`added`"))?;
        Ok(Self { span: item.meta.span(), added, removed })
    }
}

impl TypeSince {
    fn parse(item: &Item) -> syn::Result<Self> {
        let mut added = None;
        let mut value = None;
        for part in &item.items()? {
            match part.key.as_str() {
                "added" => part.once(&mut added, part.version()?)?,
                "value" => part.once(&mut value, part.text()?.clone())?,
                _ => return Err(part.unknown()),
            }
        }
        match (added, value) {
            (Some(added), Some(value)) => {
                Ok(Self { span: item.key_span(), added, value })
            }
            _ => Err(item.needs("`added` and `value`")),
        }
    }
}

impl CommonAttrs {
    /// Take the item if its key is one of these, and tell whether it is.
    fn parse(&mut self, item: &Item) -> syn::Result<bool> {
        match item.key.as_str() {
            "added" => {
                item.once(&mut self.since, item.version()?)?;
                self.added_span = Some(item.meta.span());
            }
            "removed" => {
                item.once(&mut self.until, item.version()?)?;
                self.removed_span = Some(item.meta.span());
            }
            "deprecated" => self.deprecated.push(Deprecation::parse(item)?),
            "condition" => item.once(
                &mut self.condition,
                item.nonempty_text("a `condition`")?.value(),
            )?,
            "feature" => self.parse_feature(item)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Set one of the built-in QAPI features, which change the expansion.
    fn parse_feature(&mut self, item: &Item) -> syn::Result<()> {
        let text = item.text()?;
        let feature = text.value();
        let given = match feature.as_str() {
            "deprecated" => &mut self.deprecated_feature,
            "unstable" => &mut self.unstable_feature,
            _ => {
                return Err(syn::Error::new_spanned(
                    text,
                    "qapi: `feature` is `deprecated` or `unstable`; other QAPI \
                     features do not change the expansion",
                ));
            }
        };
        if std::mem::replace(given, true) {
            return Err(syn::Error::new_spanned(
                text,
                format!("qapi: duplicate feature `{feature}`"),
            ));
        }
        Ok(())
    }

    /// Check that the lifetime ends after it starts, that each deprecation
    /// lies within it and that the deprecations do not overlap. Sorts the
    /// deprecations by release.
    fn check(&mut self) -> syn::Result<()> {
        check_order(self.since, self.until, self.removed_span)?;
        self.deprecated.sort_by_key(|run| run.added);
        let mut previous_end = None;
        for run in &self.deprecated {
            let added = run.added;
            let error =
                |message: String| Err(syn::Error::new(run.span, message));
            if let Some(since) = self.since
                && added < since
            {
                return error(format!(
                    "qapi: `deprecated` ({added}) must not be earlier than `added` ({since})"
                ));
            }
            if let Some(until) = self.until {
                if added >= until {
                    return error(format!(
                        "qapi: `deprecated` ({added}) must be earlier than `removed` ({until})"
                    ));
                }
                if let Some(end) = run.removed.filter(|end| *end > until) {
                    return error(format!(
                        "qapi: a deprecation must end by `removed` ({until}), not at {end}"
                    ));
                }
            }
            match previous_end {
                Some(None) => {
                    return error(format!(
                        "qapi: `deprecated` ({added}) follows a deprecation without `removed`"
                    ));
                }
                Some(Some(end)) if added < end => {
                    return error(format!(
                        "qapi: `deprecated` ({added}) must not be earlier than the `removed` \
                         ({end}) of the deprecation before it"
                    ));
                }
                _ => {}
            }
            previous_end = Some(run.removed);
        }
        Ok(())
    }

    /// Check that each range of the type's flag `key` lies within the
    /// type's lifetime and that no two of them overlap: one starts once the
    /// one before it has ended, and a bare flag, which holds for the whole
    /// lifetime, is the only range of its flag.
    fn check_flag(&self, key: &str, ranges: &[AttrRange]) -> syn::Result<()> {
        let mut sorted: Vec<&AttrRange> = ranges.iter().collect();
        sorted.sort_by_key(|range| range.added);
        let mut previous_end = None;
        for range in sorted {
            range.check_within(key, &[("type", self)])?;
            let error =
                |message: String| Err(syn::Error::new(range.span, message));
            match previous_end {
                Some(None) => {
                    return error(format!(
                        "qapi: `{key}` overlaps the `{key}` before it, which does not end"
                    ));
                }
                Some(Some(end))
                    if range.added.is_none_or(|added| added < end) =>
                {
                    return error(format!(
                        "qapi: `{key}` must not start before the `removed` ({end}) of the \
                         `{key}` before it"
                    ));
                }
                _ => {}
            }
            previous_end = Some(range.removed);
        }
        Ok(())
    }

    /// Check that the member's lifetime lies within its type's.
    fn check_within(&self, ty: &Self) -> syn::Result<()> {
        if let (Some(added), Some(span)) = (self.since, self.added_span) {
            let error = |message: String| Err(syn::Error::new(span, message));
            if let Some(since) = ty.since
                && added < since
            {
                return error(format!(
                    "qapi: `added` ({added}) must not be earlier than the type's `added` ({since})"
                ));
            }
            if let Some(until) = ty.until
                && added >= until
            {
                return error(format!(
                    "qapi: `added` ({added}) must be earlier than the type's `removed` ({until})"
                ));
            }
        }
        if let (Some(removed), Some(span)) = (self.until, self.removed_span) {
            let error = |message: String| Err(syn::Error::new(span, message));
            if let Some(since) = ty.since
                && removed <= since
            {
                return error(format!(
                    "qapi: `removed` ({removed}) must be later than the type's `added` ({since})"
                ));
            }
            if let Some(until) = ty.until
                && removed > until
            {
                return error(format!(
                    "qapi: `removed` ({removed}) must not be later than the type's `removed` \
                     ({until})"
                ));
            }
        }
        Ok(())
    }
}

impl TypeAttrs {
    /// Parse the attribute's arguments and every `#[qapi(...)]` attribute of
    /// the item, and check them together.
    pub(crate) fn parse(
        args: &Items,
        attrs: &[syn::Attribute],
    ) -> syn::Result<Self> {
        let mut parsed = Self::default();
        parsed.parse_list(args)?;
        for items in qapi_attr_items(attrs) {
            parsed.parse_list(&items?)?;
        }
        parsed.common.check()?;
        for (key, ranges) in [
            ("unstable", &parsed.unstable),
            ("simple_union", &parsed.simple_union),
            ("allow_oob", &parsed.allow_oob),
            ("allow_preconfig", &parsed.allow_preconfig),
            ("no_success_response", &parsed.no_success_response),
        ] {
            parsed.common.check_flag(key, ranges)?;
        }
        Ok(parsed)
    }

    /// Add the items of one `#[qapi(...)]` list.
    fn parse_list(&mut self, items: &Items) -> syn::Result<()> {
        for item in items {
            if self.common.parse(item)? {
                continue;
            }
            match item.key.as_str() {
                "name" => item.once(
                    &mut self.name,
                    item.nonempty_text("the `name` of a type")?.clone(),
                )?,
                "unstable" => self.unstable.push(AttrRange::parse(item)?),
                "union_branch" => item.once_flag(&mut self.union_branch)?,
                "simple_union" => {
                    self.simple_union.push(AttrRange::parse_flag(item)?)
                }
                "allow_oob" => {
                    self.allow_oob.push(AttrRange::parse_flag(item)?)
                }
                "allow_preconfig" => {
                    self.allow_preconfig.push(AttrRange::parse_flag(item)?)
                }
                "no_success_response" => {
                    self.no_success_response.push(AttrRange::parse_flag(item)?)
                }
                "command" => item.once_flag(&mut self.command)?,
                "event" => item.once_flag(&mut self.event)?,
                "returns" if matches!(item.meta, Meta::List(_)) => {
                    self.returns_history.push(TypeSince::parse(item)?)
                }
                "returns" => {
                    item.once(&mut self.returns, item.text()?.clone())?
                }
                "alias" => {
                    item.once(&mut self.alias, TypeSince::parse(item)?)?
                }
                "returns_enum" => {
                    item.once(&mut self.returns_enum, item.text()?.clone())?
                }
                _ => return Err(item.unknown()),
            }
        }
        Ok(())
    }

    /// The keys that only a command takes, by the span of each.
    pub(crate) fn command_keys(
        &self,
    ) -> impl Iterator<Item = (Span, &'static str)> + '_ {
        let ranges = |ranges: &'static str, list: &[AttrRange]| {
            list.first().map(|range| (range.span, ranges))
        };
        [
            self.returns.as_ref().map(|text| (text.span(), "returns")),
            self.returns_history
                .first()
                .map(|first| (first.value.span(), "returns")),
            self.returns_enum
                .as_ref()
                .map(|text| (text.span(), "returns_enum")),
            ranges("allow_oob", &self.allow_oob),
            ranges("allow_preconfig", &self.allow_preconfig),
            ranges("no_success_response", &self.no_success_response),
        ]
        .into_iter()
        .flatten()
    }

    /// The first key that only a struct takes, for an enum's error.
    pub(crate) fn struct_key(&self) -> Option<(Span, &'static str)> {
        let command = self.command.map(|span| (span, "command"));
        let event = self.event.map(|span| (span, "event"));
        let simple_union =
            self.simple_union.first().map(|range| (range.span, "simple_union"));
        let alias = self.alias.as_ref().map(|alias| (alias.span, "alias"));
        command
            .into_iter()
            .chain(self.command_keys())
            .chain(event)
            .chain(simple_union)
            .chain(alias)
            .next()
    }
}

/// The type in the literal of `key`. Its tokens keep the literal's span, and
/// so do its errors.
pub(crate) fn rust_type(text: &LitStr, key: &str) -> syn::Result<Type> {
    text.parse().map_err(|error| {
        syn::Error::new_spanned(
            text,
            format!("qapi: `{key}` is not a Rust type: {error}"),
        )
    })
}

impl ItemAttrs {
    /// Add the items of one `#[qapi(...)]` list of a member.
    fn parse_list(&mut self, items: &Items) -> syn::Result<()> {
        for item in items {
            if self.common.parse(item)? {
                continue;
            }
            match item.key.as_str() {
                // This name may be empty, unlike a type's, as that of the
                // legacy enum member `''` of old schemas is.
                "name" => item.once(&mut self.name, item.text()?.value())?,
                "flatten" => item.once_flag(&mut self.flatten)?,
                "discriminator" => {
                    self.discriminator.push(AttrRange::parse_flag(item)?)
                }
                "union" => item.once_flag(&mut self.union_field)?,
                "required" => item.once_flag(&mut self.required)?,
                _ => return Err(item.unknown()),
            }
        }
        Ok(())
    }

    /// Parse and check all `#[qapi(...)]` attributes of a member of the
    /// type `ta`.
    pub(crate) fn parse(
        attrs: &[syn::Attribute],
        ta: &TypeAttrs,
    ) -> syn::Result<Self> {
        let mut parsed = Self::default();
        for items in qapi_attr_items(attrs) {
            parsed.parse_list(&items?)?;
        }
        parsed.common.check()?;
        parsed.common.check_within(&ta.common)?;
        Ok(parsed)
    }
}
