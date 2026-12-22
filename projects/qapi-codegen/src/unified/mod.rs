//! Multi-version QAPI schema merge.
//!
//! [`generate`] parses the schemas of multiple QEMU release tags, merges them
//! into a single registry in which each type, field and variant has the
//! range of releases that have it, and emits the Rust modules of that
//! registry as a [`GeneratedOutput`].

use crate::{
    QapiSchemaToken,
    qapi_ir::*,
    versions::{
        extract_schema_from_tag, find_qga_schema_entry, find_schema_entry,
        parse_version_tag_full,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

mod emit;
mod error;
mod lower;
#[cfg(test)]
pub(crate) use lower::process_version_schema;
mod merge;
mod registry;

pub use crate::qapi_ir::LowerError;
#[doc(hidden)]
pub use emit::emit_registry;
pub use emit::{Docs, GeneratedOutput, Protocol, Releases, generate};
pub use error::{
    Construct, Crash, GenerateError, NameRule, RegistryError, SchemaError,
    SchemaErrorKind, Shape, Warning, WarningKind,
};
pub(crate) use error::{
    SchemaContext, SchemaResult, definition, require, unsupported,
};
#[doc(hidden)]
pub use registry::{build_qga_registry, build_qmp_registry};

/// A QEMU release as `(major, minor, micro)`. A four-component tag has the
/// tuple of its first three components.
pub type Version = (u32, u32, u32);

pub(crate) fn version_str(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// Classify a unified type as a command, event, or plain data type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeCategory {
    Command,
    Event,
    DataType,
}

/// Determine the category of a unified type by inspecting its IR attributes.
pub(crate) fn classify_type(ut: &UnifiedType) -> TypeCategory {
    match ut {
        UnifiedType::Struct(us) if us.ir.meta.has(Flag::Command) => {
            TypeCategory::Command
        }
        UnifiedType::Struct(us) if us.ir.meta.has(Flag::Event) => {
            TypeCategory::Event
        }
        _ => TypeCategory::DataType,
    }
}

fn clean_doc(doc: &str) -> Option<String> {
    let doc = doc.trim_matches('\n');
    if doc.trim().is_empty() {
        return None;
    }
    Some(doc.to_string())
}

/// Clean a doc string field in place. If `doc` is `Some`, replaces it with
/// the cleaned value (which may become `None` when only whitespace remained).
/// `None` inputs stay `None`.
fn clean_doc_in_place(doc: &mut Option<String>) {
    *doc = doc.as_deref().and_then(clean_doc);
}

/// Update `dst` from `src` when `src` has a doc, applying [`clean_doc`].
/// If `src` is `None`, leaves `dst` unchanged (lets older docs survive
/// version merges where the newer schema dropped the documentation).
fn merge_doc_from(dst: &mut Option<String>, src: Option<&str>) {
    if let Some(s) = src {
        *dst = clean_doc(s);
    }
}

fn clean_docs(meta: &mut Metadata) {
    clean_doc_in_place(&mut meta.doc);
    clean_doc_in_place(&mut meta.schema_doc);
}

fn merge_docs_from(dst: &mut Metadata, src: &Metadata) {
    merge_doc_from(&mut dst.doc, src.doc.as_deref());
    merge_doc_from(&mut dst.schema_doc, src.schema_doc.as_deref());
}

/// A run of merged releases.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Span {
    /// The first release of the run.
    pub since: Version,
    /// The first release after the run, or `None` while the newest merged
    /// release is in it.
    pub until: Option<Version>,
}

impl Span {
    pub(crate) fn contains(self, version: Version) -> bool {
        self.since <= version && self.until.is_none_or(|until| version < until)
    }

    /// The attribute `name(added = "...", removed = "...")` of the run, or
    /// `name` alone without both: `added` is left out of a run that does not
    /// start after `start`, and `removed` of one that has no end.
    fn attribute(self, name: &str, start: Option<Version>) -> Attribute {
        let mut inner = Vec::new();
        if Some(self.since) > start {
            inner.push(Attribute::with_value("added", version_str(self.since)));
        }
        if let Some(until) = self.until {
            inner.push(Attribute::with_value("removed", version_str(until)));
        }
        if inner.is_empty() {
            Attribute::new(name)
        } else {
            Attribute::nested(name, inner)
        }
    }
}

/// The merged releases that have a type, field or variant, and the runs of
/// them that mark it deprecated or unstable. The last run of a mark stays
/// open where the item itself ends first.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct VersionRange {
    /// The first merged release that has the item.
    pub since: Version,
    /// The first merged release after `since` without the item, or `None`
    /// while the newest merged release has it.
    pub until: Option<Version>,
    /// Each run of releases that marks the item deprecated.
    pub deprecated_ranges: Vec<Span>,
    /// Each run of releases that marks the item unstable.
    pub unstable_ranges: Vec<Span>,
    /// Each run of releases in which a field is its union's discriminator:
    /// `CpuInfoFast.arch` is in 2.12, and `target` from 3.0, while `arch`
    /// lasts until 6.0.
    pub discriminator_ranges: Vec<Span>,
}

/// Whether `runs` cover `version`.
#[cfg(test)]
fn in_runs(runs: &[Span], version: Version) -> bool {
    runs.iter().any(|run| run.contains(version))
}

/// Record whether an item has a mark in `version`, the next merged release:
/// one that it has continues its last run or starts another, and one that it
/// lacks ends its run.
fn track(runs: &mut Vec<Span>, present: bool, version: Version) {
    match runs.last_mut().filter(|run| run.until.is_none()) {
        None if present => runs.push(Span { since: version, until: None }),
        Some(run) if !present => run.until = Some(version),
        _ => {}
    }
}

impl VersionRange {
    pub(crate) fn new(since: Version) -> Self {
        Self {
            since,
            until: None,
            deprecated_ranges: Vec::new(),
            unstable_ranges: Vec::new(),
            discriminator_ranges: Vec::new(),
        }
    }

    /// The releases that have the item.
    pub(crate) fn span(&self) -> Span {
        Span { since: self.since, until: self.until }
    }

    /// Whether the deprecated feature applies in a particular release.
    #[cfg(test)]
    pub(crate) fn is_deprecated(&self, version: Version) -> bool {
        in_runs(&self.deprecated_ranges, version)
    }

    /// Whether the unstable feature applies in a particular release.
    #[cfg(test)]
    pub(crate) fn is_unstable(&self, version: Version) -> bool {
        in_runs(&self.unstable_ranges, version)
    }

    /// Whether a field is its union's discriminator in a particular release.
    #[cfg(test)]
    pub(crate) fn is_discriminator(&self, version: Version) -> bool {
        in_runs(&self.discriminator_ranges, version)
    }

    /// Record the features of `version`, the next merged release, and
    /// whether it makes the field its union's discriminator.
    fn track_features(&mut self, meta: &Metadata, version: Version) {
        for (runs, present) in [
            (&mut self.discriminator_ranges, meta.has(Flag::Discriminator)),
            (&mut self.deprecated_ranges, meta.has_feature("deprecated")),
            (&mut self.unstable_ranges, meta.has_feature("unstable")),
        ] {
            track(runs, present, version);
        }
    }
}

/// An enum, alternate or union branch enum, with the releases of each of its
/// variants.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct UnifiedEnum {
    /// The enum as the newest merged release declares it, with the variants
    /// of the earlier releases too, and each earlier payload shape of a
    /// variant as a variant of its own named `{Variant}Legacy`.
    pub ir: Enum,
    /// The releases that have the enum.
    pub versions: VersionRange,
    /// The releases of each variant of `ir`, by its IR name, `…Legacy`
    /// variants included.
    pub variant_versions: BTreeMap<String, VersionRange>,
    /// The earlier payload shapes and wire spellings of variants, with their
    /// releases, from which the `…Legacy` variants of `ir` are made.
    pub variant_history: Vec<(EnumVariant, VersionRange)>,
}

/// A struct, union, command or event, with the releases of each of its
/// fields and flags.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct UnifiedStruct {
    /// The struct as the newest merged release declares it, with the fields
    /// of the earlier releases too, and each earlier shape of a field as a
    /// field of its own named `{field}_legacy`.
    pub ir: Struct,
    /// The releases that have the struct.
    pub versions: VersionRange,
    /// The releases of each field of `ir`, by its IR name, `…_legacy` fields
    /// included.
    pub field_versions: BTreeMap<String, VersionRange>,
    /// The earlier types, optionality and wire spellings of fields, with
    /// their releases, from which the `…_legacy` fields of `ir` are made.
    pub field_history: Vec<(StructField, VersionRange)>,
    /// The runs of releases, in release order, of each flag that the struct
    /// has had: `allow_oob`, `allow_preconfig`, `no_success_response` and
    /// `simple_union`.
    pub attr_versions: BTreeMap<Flag, Vec<Span>>,
    /// A command's return types in release order, each with the first merged
    /// release that returns that Rust type, or for a type that coalescing
    /// moved, the first release from which the type is its predecessor on
    /// the wire. The newest is the `returns` attribute of `ir`.
    pub returns_history: Vec<(Version, String)>,
    /// The name of the enum of the return types, which a command with two
    /// or more of them in `returns_history` needs: planned after the merge,
    /// as `{Command}Returns` unless the generator's naming table names it.
    pub returns_enum: Option<String>,
    /// For a type that coalescing made a command's return type before QAPI
    /// does, the release from which its Rust lifetime starts: the
    /// predecessor is the same on the wire from then. `versions` keeps
    /// QAPI's.
    pub rust_since: Option<Version>,
    /// For the predecessor of such a type, the release from which it is
    /// the same on the wire as that type, and the type,
    /// `alias(added = "...", value = "...")`, which its documentation states.
    pub alias: Option<(Version, String)>,
}

impl UnifiedStruct {
    /// Whether a flag of `attr_versions` is set in `version`.
    #[cfg(test)]
    pub(crate) fn flag_enabled(&self, flag: Flag, version: Version) -> bool {
        self.attr_versions.get(&flag).is_some_and(|runs| in_runs(runs, version))
    }

    /// The Rust type that a command returns in the newest merged release.
    pub fn returns(&self) -> Option<&str> {
        self.ir.meta.returns()
    }
}

/// A command's return type changed: the newest version is authoritative,
/// and the change is recorded in `returns_history`.
fn merge_returns(
    existing: &mut UnifiedStruct,
    new_meta: &Metadata,
    version: Version,
) {
    let Some(new) = new_meta.returns() else {
        return;
    };
    if existing.returns_history.last().map(|(_, r)| r.as_str()) != Some(new) {
        existing.returns_history.push((version, new.to_owned()));
    }
    existing.ir.meta.qapi_returns.clone_from(&new_meta.qapi_returns);
    // A struct first seen as plain data gains `returns` through the
    // ordinary attribute union, keeping attribute order stable.
    if existing.returns().is_some() {
        existing.ir.meta.set_returns(new);
    }
}

/// A merged type.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub enum UnifiedType {
    /// An enum, alternate or union branch enum.
    Enum(UnifiedEnum),
    /// A struct, union, command or event.
    Struct(UnifiedStruct),
}

/// The types of every merged release.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct UnifiedRegistry {
    /// Every type, by its Rust name.
    pub types: BTreeMap<String, UnifiedType>,
    /// Every release of the selection in tag order, those skipped as
    /// identical to the release before included. Four-component tags repeat
    /// the tuple of their release.
    pub versions: Vec<Version>,
    /// The tolerated quirks of the releases' schemas, in release order.
    pub warnings: Vec<Warning>,
    /// The return types that coalescing moved: `(command, predecessor,
    /// type, release)`, by command, for the test that pins them.
    pub coalesced: Vec<(String, String, String, Version)>,
}

// Conditions, deprecation and instability describe the newest declaration,
// not their historical union.
fn refresh_current_attributes(existing: &mut Metadata, latest: &Metadata) {
    existing.replace_features(latest, |feature| {
        matches!(feature, "deprecated" | "unstable")
    });
    existing.refresh_condition(latest);
}

/// Merge command-specific attributes (command, returns, allow_oob, etc.) from
/// a processed command struct onto an existing data struct. The single
/// entry is the command's, so its features are the command's: those of the
/// data struct, which describe the type, do not carry over.
fn merge_command_attrs_onto(source: &Struct, target: &mut Struct) {
    let (name, source, target) = (&source.name, &source.meta, &mut target.meta);
    target.replace_features(source, |_| true);
    // The argument struct's QAPI name is not the command's wire name.
    // Preserve the command spelling when the two share a Rust identifier.
    target.set_wire_name(name);
    target.schema_item = source.schema_item.or(target.schema_item);
    merge_doc_from(&mut target.schema_doc, source.schema_doc.as_deref());
    target.set(Flag::Command);
    // Two commands of one Rust name can take the same struct, whose return
    // type is then that of the first.
    if target.returns().is_none()
        && let Some(returns) = source.returns()
    {
        target.set_returns(returns);
        target.qapi_returns.clone_from(&source.qapi_returns);
    }
    for flag in [Flag::AllowOob, Flag::AllowPreconfig, Flag::NoSuccessResponse]
    {
        if source.has(flag) {
            target.set(flag);
        }
    }
}

#[cfg(test)]
mod enum_history_tests;
#[cfg(test)]
mod field_history_tests;
#[cfg(test)]
mod flag_timeline_tests;
#[cfg(test)]
mod naming_tests;
#[cfg(test)]
mod registry_tests;
#[cfg(test)]
mod schema_resolution_tests;
