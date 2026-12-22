//! The Rust intermediate representation (IR) of QAPI definitions: structs
//! and enums with their fields and variants, and the attributes that keep
//! their wire names and schema metadata.
//!
//! Items, fields and variants are named as the schema names them. The
//! `rustify_*` functions derive the Rust identifiers from those names, and a
//! `name` attribute keeps a wire name that differs from its identifier.

use crate::builtins::Builtin;
use heck::{ToPascalCase, ToSnakeCase};

mod process_qapi;
pub use process_qapi::*;

mod render;
mod rust_enum;
mod rust_struct;
pub(crate) use rust_enum::*;
pub(crate) use rust_struct::*;

/// The type of the `arguments` member that the lowering gives a gen:false
/// command, for the arguments that its schema does not declare. It is a
/// Rust type, not a QAPI name.
const ARGUMENTS_TYPE: &str = "serde_json::Map<String, serde_json::Value>";

/// The Rust type that a type name of the IR stands for: the Rust type of a
/// builtin, or the [`rustify_name`] of a defined or synthesized type.
pub(crate) fn rustify_type(qapi_type: &str) -> String {
    if let Some(builtin) = Builtin::named(qapi_type) {
        return builtin.rust_type.into();
    }
    // The `arguments` member of a gen:false command has a Rust type already.
    if qapi_type == ARGUMENTS_TYPE {
        return qapi_type.into();
    }
    rustify_name(qapi_type)
}

fn fix_leading_digit(input: &str) -> String {
    if input.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
        format!("_{}", input)
    } else {
        input.to_string()
    }
}

// QEMU's generator checks names only from 2.4, so a name of an older schema
// can contain Unicode outside Rust's identifier grammar. Escaping it as ASCII
// also keeps Rust's normalization from merging two distinct names.
fn ascii_identifier(input: &str) -> std::borrow::Cow<'_, str> {
    if input.is_ascii() {
        return input.into();
    }
    let mut name = String::with_capacity(input.len());
    for c in input.chars() {
        if c.is_ascii() {
            name.push(c);
        } else {
            use std::fmt::Write;
            write!(name, "_u{:x}_", c as u32).unwrap();
        }
    }
    name.into()
}

fn pascal_identifier(input: &str) -> String {
    let name = ascii_identifier(input).to_pascal_case();
    // Escapes can introduce an acronym boundary (E + U301); settle its case
    // before the resulting symbol is used again as a generated type reference.
    let name = if input.is_ascii() { name } else { name.to_pascal_case() };
    fix_leading_digit(&name)
}

/// The Rust type name of a QAPI name, in PascalCase and ASCII. A name that
/// would shadow `Self`, `HashMap` or a type, trait or variant of the Rust
/// prelude gets the prefix `Qapi`, as does the name of a type or trait at
/// the root of `qrab-qapi`, which would shadow a generated type of that name
/// in the glob re-export of the QMP types there.
///
/// ```
/// use qapi_codegen::qapi_ir::rustify_name;
///
/// assert_eq!(rustify_name("query-status"), "QueryStatus");
/// assert_eq!(rustify_name("String"), "QapiString");
/// assert_eq!(rustify_name("EncodeError"), "QapiEncodeError");
/// ```
pub fn rustify_name(input: &str) -> String {
    let name = pascal_identifier(input);
    if name.is_empty() { "QapiUnnamed".into() } else { escape_reserved(name) }
}

/// The types and traits at the root of `qrab-qapi`, its own and those it
/// re-exports from `qrab-qapi-core`, where a generated type of the same
/// name, re-exported by glob, would be shadowed.
pub(crate) const RUNTIME_ITEMS: &[&str] = &[
    "EncodeError",
    "PreconfigSafe",
    "QapiCommand",
    "QapiEvent",
    "QapiFlatUnion",
    "VersionAlreadySet",
    "VersionComponent",
    "VersionParseError",
    "VersionParseErrorKind",
];

/// A Rust type name with the prefix `Qapi` where it would shadow `Self`,
/// `HashMap`, a name of the prelude or a root item of `qrab-qapi`. Both
/// [`rustify_name`] and the names that the generator composes from Rust
/// names, such as a union's `{Union}Branch`, escape so.
pub(crate) fn escape_reserved(name: String) -> String {
    let reserved = matches!(
        name.as_str(),
        "Self"
            | "String"
            | "Option"
            | "Vec"
            | "Box"
            | "Result"
            | "HashMap"
            | "Send"
            | "Sync"
            | "Sized"
            | "Drop"
            | "Fn"
            | "FnMut"
            | "FnOnce"
            | "Some"
            | "None"
            | "Ok"
            | "Err"
    ) || RUNTIME_ITEMS.contains(&name.as_str());
    if reserved { format!("Qapi{name}") } else { name }
}

/// The first of `base`, `{base}2`, `{base}3` and so on that is free: `take`
/// returns whether a name was, and may take it.
pub(crate) fn first_free(
    base: String,
    mut take: impl FnMut(&str) -> bool,
) -> String {
    let mut name = base.clone();
    let mut number = 2;
    while !take(&name) {
        name = format!("{base}{number}");
        number += 1;
    }
    name
}

/// The Rust variant name of a QAPI name. Variants have a namespace of their
/// own, so only `Self` is renamed.
pub(crate) fn rustify_variant(input: &str) -> String {
    let name = pascal_identifier(input);
    if name.is_empty() {
        "QapiUnnamed".into()
    } else if name == "Self" {
        "QapiSelf".into()
    } else {
        name
    }
}

/// The Rust field name of a QAPI name, in snake_case and ASCII. A keyword
/// other than `self`, `super` and `crate` stays as it is.
fn rustify_field_name(input: &str) -> String {
    let name = fix_leading_digit(&ascii_identifier(input).to_snake_case());
    match name.as_str() {
        "" => "qapi_unnamed".into(),
        "self" | "super" | "crate" => format!("{name}_"),
        _ => name,
    }
}

/// The Rust field identifier of a QAPI name: its [`rustify_field_name`], as
/// a raw identifier where that is a keyword of Rust 2024.
pub(crate) fn rustify_field(input: &str) -> String {
    /// The strict, reserved and edition 2024 keywords that a snake_case name
    /// can spell and that can be raw: `self`, `super` and `crate` cannot, and
    /// [`rustify_field_name`] renames them, as it does an empty name.
    const KEYWORDS: &[&str] = &[
        "abstract", "as", "async", "await", "become", "box", "break", "const",
        "continue", "do", "dyn", "else", "enum", "extern", "false", "final",
        "fn", "for", "gen", "if", "impl", "in", "let", "loop", "macro",
        "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
        "return", "static", "struct", "trait", "true", "try", "type", "typeof",
        "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
    ];
    let snake = rustify_field_name(input);
    if KEYWORDS.contains(&snake.as_str()) {
        format!("r#{snake}")
    } else {
        snake
    }
}

/// An item of an IR item's, field's or variant's metadata.
#[derive(Debug, Eq, PartialEq, Clone)]
#[non_exhaustive]
pub enum Attribute {
    /// A key with a value, such as `name = "query-status"`.
    Item { name: String, value: String },
    /// Keys that belong together: a feature and its own condition.
    List(Vec<Attribute>),
    /// A key alone, such as `command`.
    Unit(String),
    /// A key with nested attributes, such as `allow_preconfig(added =
    /// "7.1.0")`.
    Nested { name: String, inner: Vec<Attribute> },
}

impl Attribute {
    /// A key alone.
    pub(crate) fn new<N: ToString>(name: N) -> Self {
        Self::Unit(name.to_string())
    }

    /// A key with a value.
    pub(crate) fn with_value<N: ToString, V: ToString>(
        name: N,
        value: V,
    ) -> Self {
        Self::Item { name: name.to_string(), value: value.to_string() }
    }

    /// Keys that belong together, each with its value if it has one.
    pub(crate) fn with_values<N: ToString, V: ToString>(
        values: Vec<(N, Option<V>)>,
    ) -> Self {
        let attrs = values
            .iter()
            .map(|i| {
                let name = i.0.to_string();
                if let Some(value) = &i.1 {
                    Self::Item { name, value: value.to_string() }
                } else {
                    Self::Unit(name)
                }
            })
            .collect();
        Self::List(attrs)
    }

    /// A key with nested attributes, such as `name(added = "1.0.0", removed =
    /// "2.0.0")`.
    pub(crate) fn nested<N: ToString>(name: N, inner: Vec<Attribute>) -> Self {
        Self::Nested { name: name.to_string(), inner }
    }

    /// Whether the attribute is `flag`.
    pub(crate) fn is(&self, flag: Flag) -> bool {
        matches!(self, Self::Unit(key) if key == flag.as_str())
    }

    /// The name of the feature that the attribute stands for, if any.
    pub(crate) fn feature(&self) -> Option<&str> {
        match self {
            Self::List(items) => items.first()?.value("feature"),
            _ => None,
        }
    }

    /// The value of the attribute if its key is `key`.
    fn value(&self, key: &str) -> Option<&str> {
        match self {
            Self::Item { name, value } if name == key => Some(value),
            _ => None,
        }
    }

    /// Whether two attributes are one directive, if with another value: an
    /// item has each key once. It can have several features, so two of them
    /// are the same only with the same name and condition.
    fn same_directive(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Item { name: a, .. }, Self::Item { name: b, .. }) => a == b,
            _ => self == other,
        }
    }
}

/// A key that is an attribute alone, an [`Attribute::Unit`]. Flags sort as
/// their keys do, which is the order in which the generated code has the
/// flags of [`UnifiedStruct::attr_versions`].
///
/// [`UnifiedStruct::attr_versions`]: crate::unified::UnifiedStruct::attr_versions
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Flag {
    /// A command allows out-of-band execution.
    AllowOob,
    /// A command is available before the machine is configured.
    AllowPreconfig,
    /// A field is on a cycle of types, which its `Box` breaks.
    Boxed,
    /// A struct is a command's arguments.
    Command,
    /// A field selects its union's branch.
    Discriminator,
    /// A struct is an event's data.
    Event,
    /// The members of a field's type are members of its struct on the wire.
    Flatten,
    /// A command sends no response when it succeeds.
    NoSuccessResponse,
    /// A union has the simple layout.
    SimpleUnion,
    /// A flattened field is its union's branch.
    Union,
    /// An enum has the branches of a union.
    UnionBranch,
}

impl Flag {
    /// The key.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::AllowOob => "allow_oob",
            Self::AllowPreconfig => "allow_preconfig",
            Self::Boxed => "boxed",
            Self::Command => "command",
            Self::Discriminator => "discriminator",
            Self::Event => "event",
            Self::Flatten => "flatten",
            Self::NoSuccessResponse => "no_success_response",
            Self::SimpleUnion => "simple_union",
            Self::Union => "union",
            Self::UnionBranch => "union_branch",
        }
    }
}

impl From<Flag> for Attribute {
    fn from(flag: Flag) -> Self {
        Self::new(flag.as_str())
    }
}

/// A kind of QAPI definition.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum SchemaItem {
    /// A command, lowered to the struct of its arguments.
    Command,
    /// An event, lowered to the struct of its data.
    Event,
    Struct,
    Enum,
    /// A union, lowered to a struct.
    Union,
    /// An alternate or legacy alternate, lowered to an enum.
    Alternate,
}

impl SchemaItem {
    /// The schema keyword of the definition, such as `command`. Before 2.4
    /// a struct's is `type`.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Event => "event",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Union => "union",
            Self::Alternate => "alternate",
        }
    }
}

/// What the IR keeps about an item, field or variant besides its name and type.
#[derive(Debug, Default, Eq, PartialEq, Clone)]
pub struct Metadata {
    /// Documentation that the lowering writes itself, not schema text.
    pub doc: Option<String>,
    /// The schema's own documentation of the item. It is QEMU's text, under
    /// GPL-2.0-or-later, and kept apart from `doc`.
    pub schema_doc: Option<String>,
    /// The kind of definition, for items that the schema declares; types
    /// that the lowering synthesizes have none.
    pub schema_item: Option<SchemaItem>,
    /// The lowered facts, in schema order, which is the order of the
    /// generated attributes. The methods read and change them by their keys:
    ///
    /// - `name = "..."`: the wire name, where its Rust identifier differs
    ///   from it (always, for events);
    /// - `condition = "..."`: the build condition, the schema's `if`;
    /// - `added = "X.Y.Z"`: the release of a `Since:` in the documentation;
    /// - a [`List`](Attribute::List) of `feature = "..."` and, for a feature
    ///   with a condition of its own, `condition = "..."`;
    /// - on commands: `returns = "..."`, a Rust type;
    /// - each [`Flag`] that applies.
    pub attributes: Vec<Attribute>,
    /// What a command returns as the schema spells it, as fields keep their
    /// types: a builtin such as `int`, a type, or `[element]` for an array.
    /// `None` for a command without a return type, and for other items.
    pub qapi_returns: Option<String>,
}

impl Metadata {
    /// Whether `flag` applies.
    pub(crate) fn has(&self, flag: Flag) -> bool {
        self.attributes.iter().any(|attr| attr.is(flag))
    }

    /// Apply `flag`, as the last attribute if it did not yet.
    pub(crate) fn set(&mut self, flag: Flag) {
        if !self.has(flag) {
            self.attributes.push(flag.into());
        }
    }

    /// Whether the schema lists the feature `name`, such as `deprecated`.
    pub(crate) fn has_feature(&self, name: &str) -> bool {
        self.attributes.iter().any(|attr| attr.feature() == Some(name))
    }

    /// Replace the features that `which` selects by those of `latest`, after
    /// the other attributes.
    pub(crate) fn replace_features(
        &mut self,
        latest: &Self,
        which: impl Fn(&str) -> bool,
    ) {
        let selected = |attr: &Attribute| attr.feature().is_some_and(&which);
        self.attributes.retain(|attr| !selected(attr));
        let features = latest.attributes.iter().filter(|attr| selected(attr));
        self.attributes.extend(features.cloned());
    }

    /// The build condition, the schema's `if`.
    pub(crate) fn condition(&self) -> Option<&str> {
        self.value("condition")
    }

    /// Take the build condition of `latest`, as the last attribute if it is
    /// another one.
    pub(crate) fn refresh_condition(&mut self, latest: &Self) {
        if self.condition() != latest.condition() {
            self.remove("condition");
            if let Some(condition) = latest.condition() {
                self.set_value("condition", condition);
            }
        }
    }

    /// The Rust type that a command returns.
    pub(crate) fn returns(&self) -> Option<&str> {
        self.value("returns")
    }

    /// Set the Rust type that a command returns, in the place of the earlier
    /// one.
    pub(crate) fn set_returns(&mut self, returns: &str) {
        self.set_value("returns", returns);
    }

    /// The wire name of the item, field or variant `name`: its `name`
    /// attribute, which it has where the wire name differs from the IR name,
    /// or else the IR name.
    pub(crate) fn wire_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.value("name").unwrap_or(name)
    }

    /// Set the wire name, as the last attribute.
    pub(crate) fn set_wire_name(&mut self, wire: &str) {
        self.remove_wire_name();
        self.set_value("name", wire);
    }

    /// Keep `name`, which the IR gives up for another name, as the wire name
    /// unless it has one.
    pub(crate) fn keep_wire_name(&mut self, name: &str) {
        if self.value("name").is_none() {
            self.set_value("name", name);
        }
    }

    /// Replace the `name` attribute in its place by that of `latest`, or
    /// remove it where `latest` has none. One that only `latest` has is left
    /// to [`add_missing`](Self::add_missing).
    pub(crate) fn refresh_wire_name(&mut self, latest: &Self) {
        match (self.value("name"), latest.value("name")) {
            (Some(_), Some(wire)) => self.set_value("name", wire),
            (Some(_), None) => self.remove_wire_name(),
            (None, _) => {}
        }
    }

    /// Remove the `name` attribute.
    pub(crate) fn remove_wire_name(&mut self) {
        self.remove("name");
    }

    /// Remove the release of the documentation's `Since:`.
    pub(crate) fn remove_since(&mut self) {
        self.remove("added");
    }

    /// Add the attributes of `latest` that this has not, after its own.
    pub(crate) fn add_missing(&mut self, latest: &Self) {
        for attr in &latest.attributes {
            if !self.attributes.iter().any(|old| old.same_directive(attr)) {
                self.attributes.push(attr.clone());
            }
        }
    }

    fn value(&self, key: &str) -> Option<&str> {
        self.attributes.iter().find_map(|attr| attr.value(key))
    }

    /// Set the value of `key` in its place, or as the last attribute.
    fn set_value(&mut self, key: &str, value: &str) {
        let new = Attribute::with_value(key, value);
        match self.attributes.iter_mut().find(|old| old.same_directive(&new)) {
            Some(old) => *old = new,
            None => self.attributes.push(new),
        }
    }

    fn remove(&mut self, key: &str) {
        self.attributes.retain(|attr| attr.value(key).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_unicode_names_have_stable_ascii_identifiers() {
        let identifier = |name: &str| {
            name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        for raw in
            ["١Thing", "²", "É", "E\u{301}", "𐀀", "Ⅸ", "汉字", "Καλημέρα"]
        {
            let name = rustify_name(raw);
            assert!(identifier(&name), "{raw}: {name}");
            assert_eq!(rustify_name(&name), name);
            let field_name = rustify_field_name(raw);
            assert!(identifier(&field_name), "{raw}: {field_name}");
            assert_eq!(rustify_field_name(&field_name), field_name);
            let variant = rustify_variant(raw);
            assert!(identifier(&variant), "{raw}: {variant}");
            assert_eq!(rustify_variant(&variant), variant);
        }
        // Without Unicode normalization, the two spellings of É stay apart.
        assert_ne!(rustify_name("É"), rustify_name("E\u{301}"));
        assert_ne!(rustify_field_name("É"), rustify_field_name("E\u{301}"));
        assert_ne!(rustify_variant("É"), rustify_variant("E\u{301}"));
    }

    /// A QAPI type named like a type or trait at the root of `qrab-qapi`
    /// gets the prefix `Qapi`, so that the glob re-export of the generated
    /// types cannot be shadowed by that item.
    #[test]
    fn names_of_runtime_items_get_a_prefix() {
        for name in RUNTIME_ITEMS {
            assert_eq!(rustify_name(name), format!("Qapi{name}"), "{name}");
        }
        for (qapi_name, rust_name) in [
            ("encode-error", "QapiEncodeError"),
            ("version_parse_error_kind", "QapiVersionParseErrorKind"),
            ("qapi-command", "QapiQapiCommand"),
            ("QapiEvent", "QapiQapiEvent"),
            ("EncodeErrors", "EncodeErrors"),
            ("Command", "Command"),
        ] {
            assert_eq!(rustify_name(qapi_name), rust_name, "{qapi_name}");
        }
    }

    /// The reserved runtime names are those of the types and traits that
    /// `qrab-qapi` declares at its root.
    #[test]
    fn runtime_items_are_the_root_types_and_traits_of_qrab_qapi() {
        fn declared(source: &str) -> Vec<&str> {
            source
                .lines()
                .filter_map(|line| {
                    [
                        "pub struct ",
                        "pub enum ",
                        "pub trait ",
                        "pub type ",
                        "pub union ",
                    ]
                    .iter()
                    .find_map(|keyword| line.strip_prefix(keyword))
                })
                .map(|rest| {
                    let end = rest
                        .find(|c: char| !c.is_alphanumeric() && c != '_')
                        .unwrap_or(rest.len());
                    &rest[..end]
                })
                .collect()
        }
        let read = |path: &str| std::fs::read_to_string(path).unwrap();
        let qapi =
            read(concat!(env!("CARGO_MANIFEST_DIR"), "/../qapi/src/lib.rs"));
        let core = read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../qapi-core/src/lib.rs"
        ));
        // The names in qrab-qapi's `pub use qapi_core::{...};` at its root,
        // which starts a line, unlike the one inside `__private`.
        let start =
            qapi.find("\npub use qapi_core::{").expect("the runtime re-export")
                + 21;
        let end = start + qapi[start..].find("};").unwrap();
        let reexported: Vec<&str> =
            qapi[start..end].split(',').map(str::trim).collect();
        let mut root = declared(&qapi);
        root.extend(
            declared(&core)
                .into_iter()
                .filter(|name| reexported.contains(name)),
        );
        root.sort_unstable();
        assert_eq!(root, RUNTIME_ITEMS);
    }

    #[test]
    fn field_keywords_become_raw_identifiers_or_get_an_underscore() {
        for (qapi_name, field) in [
            ("type", "r#type"),
            ("gen", "r#gen"),
            ("async", "r#async"),
            ("try", "r#try"),
            ("Box", "r#box"),
            ("self", "self_"),
            ("Self", "self_"),
            ("super", "super_"),
            ("crate", "crate_"),
            ("_", "qapi_unnamed"),
            ("union", "union"),
            ("raw", "raw"),
            ("type-id", "type_id"),
        ] {
            assert_eq!(rustify_field(qapi_name), field, "{qapi_name}");
        }
    }

    #[test]
    fn builtin_types_map_to_rust_types_and_other_names_to_rust_names() {
        for (qapi_type, rust_type) in [
            ("str", "String"),
            ("number", "f64"),
            ("int", "i64"),
            ("int8", "i8"),
            ("uint16", "u16"),
            ("size", "u64"),
            ("bool", "bool"),
            ("any", "serde_json::Value"),
            ("null", "()"),
            ("dict", "serde_json::Value"),
            ("Dict", "Dict"),
            ("query-status", "QueryStatus"),
            ("1Thing", "_1thing"),
            (ARGUMENTS_TYPE, ARGUMENTS_TYPE),
        ] {
            assert_eq!(rustify_type(qapi_type), rust_type, "{qapi_type}");
        }
    }
}
