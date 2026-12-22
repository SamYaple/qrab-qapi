//! Merging one release's IR into the registry and materializing history.

use super::*;

/// The flags whose presence changes between releases, in the order in which
/// the merge adds those of one release.
pub(super) const TRACKED_FLAGS: [Flag; 4] = [
    Flag::AllowPreconfig,
    Flag::AllowOob,
    Flag::NoSuccessResponse,
    Flag::SimpleUnion,
];

/// Record the flags of `version`, the next merged release of a struct. It does
/// not end a run that starts at `version`, as a four-component tag repeats the
/// version of its release.
fn merge_flags(
    existing: &mut UnifiedStruct,
    latest: &Metadata,
    version: Version,
) {
    for flag in TRACKED_FLAGS {
        if latest.has(flag) {
            existing.ir.meta.set(flag);
            track(
                existing.attr_versions.entry(flag).or_default(),
                true,
                version,
            );
        } else if let Some(runs) = existing.attr_versions.get_mut(&flag)
            && runs.last().is_some_and(|run| run.since < version)
        {
            track(runs, false, version);
        }
    }
}

/// Describe a merged type as the newest release does: the kind of definition
/// that it is, its documentation, lifecycle features and condition, and its
/// spelling, which is its QAPI name and the `name` attribute that the lowering
/// gives it where that differs from the Rust name. The registry merges
/// releases by Rust name, so a renamed type such as `SGXInfo`, which QEMU 10.1
/// spells `SgxInfo`, is one entry. A name attribute that only the newest
/// spelling needs joins with the release's other new attributes.
fn refresh_item(
    name: &mut String,
    meta: &mut Metadata,
    latest_name: &str,
    latest: &Metadata,
) {
    meta.schema_item = latest.schema_item.or(meta.schema_item);
    merge_doc_from(&mut meta.schema_doc, latest.schema_doc.as_deref());
    refresh_current_attributes(meta, latest);
    latest_name.clone_into(name);
    meta.refresh_wire_name(latest);
}

/// A member of a type: an enum's variant or a struct's field.
pub(super) trait Member: Clone {
    /// What an error calls a member.
    const NOUN: &'static str;
    /// What an error calls the members of a type.
    const NAMESPACE: &'static str;
    /// What the name of a member ends in that gives way to another of its
    /// Rust name.
    const ALTERNATIVE: &'static str;
    /// What the name of a member's first earlier shape ends in.
    const LEGACY: &'static str;
    /// What the name of an earlier shape by its series has before the major
    /// version, the minor version and its number in the series.
    const SERIES: [&'static str; 3];

    fn name(&self) -> &str;
    fn set_name(&mut self, name: String);
    fn meta(&self) -> &Metadata;
    fn meta_mut(&mut self) -> &mut Metadata;
    fn shape(&self) -> MemberShape;
    /// Take over all of `latest` but its name and metadata.
    fn take_shape(&mut self, latest: &Self);
    /// The Rust name of a member by its IR name.
    fn rust_name(name: &str) -> String;

    fn wire_name(&self) -> &str {
        self.meta().wire_name(self.name())
    }

    fn flattened(&self) -> bool {
        self.meta().has(Flag::Flatten)
    }

    /// Whether a release that has the member as `latest` leaves its shape as
    /// it is. An optional member can be absent with or without a condition.
    fn keeps_shape(&self, latest: &Self) -> bool {
        let (mut shape, latest) = (self.shape(), latest.shape());
        if shape.optional {
            shape.conditional = latest.conditional;
        }
        shape == latest
    }
}

/// What a member is, apart from its names, features and documentation.
#[derive(Default, PartialEq)]
pub(super) struct MemberShape {
    /// The Rust type of a field or of a variant's payload.
    ty: Option<String>,
    array: bool,
    optional: bool,
    /// Whether a field has a condition; that of a variant changes nothing.
    conditional: bool,
    flattened: bool,
}

impl Member for EnumVariant {
    const NOUN: &'static str = "value";
    const NAMESPACE: &'static str = "variants";
    const ALTERNATIVE: &'static str = "Alt";
    const LEGACY: &'static str = "Legacy";
    /// `NoneLegacyV8p2r2`: as `rustify_variant` spells it, which joins the
    /// words of underscores and lowers the letters after a digit.
    const SERIES: [&'static str; 3] = ["V", "p", "r"];

    fn name(&self) -> &str {
        &self.name
    }

    fn set_name(&mut self, name: String) {
        self.name = name;
    }

    fn meta(&self) -> &Metadata {
        &self.meta
    }

    fn meta_mut(&mut self) -> &mut Metadata {
        &mut self.meta
    }

    fn shape(&self) -> MemberShape {
        let ty = match &self.kind {
            EnumVariantKind::Tuple(ty) => Some(rustify_type(ty)),
            EnumVariantKind::Unit => None,
        };
        MemberShape { ty, array: self.array, ..MemberShape::default() }
    }

    fn take_shape(&mut self, latest: &Self) {
        self.kind = latest.kind.clone();
        self.array = latest.array;
    }

    fn rust_name(name: &str) -> String {
        rustify_variant(name)
    }
}

impl Member for StructField {
    const NOUN: &'static str = "member";
    const NAMESPACE: &'static str = "fields";
    const ALTERNATIVE: &'static str = "_alt";
    const LEGACY: &'static str = "_legacy";
    /// `type_legacy_v8_2_2`.
    const SERIES: [&'static str; 3] = ["_v", "_", "_"];

    fn name(&self) -> &str {
        &self.name
    }

    fn set_name(&mut self, name: String) {
        self.name = name;
    }

    fn meta(&self) -> &Metadata {
        &self.meta
    }

    fn meta_mut(&mut self) -> &mut Metadata {
        &mut self.meta
    }

    fn shape(&self) -> MemberShape {
        MemberShape {
            ty: Some(rustify_type(&self.r#type)),
            array: self.array,
            optional: self.optional,
            conditional: self.meta.condition().is_some(),
            flattened: self.flattened(),
        }
    }

    fn take_shape(&mut self, latest: &Self) {
        self.r#type = latest.r#type.clone();
        self.array = latest.array;
        self.optional = latest.optional;
    }

    fn rust_name(name: &str) -> String {
        rustify_field(name)
    }
}

/// Give each earlier shape or wire spelling of a member a member of its own,
/// named as [`legacy_names`] says. This comes after all merging, so that the
/// names never look like schema renames. A name collision in an enum is
/// reported before one in a struct.
pub(super) fn materialize_history(
    registry: &mut UnifiedRegistry,
    protocol: &'static str,
) -> Result<(), RegistryError> {
    let UnifiedRegistry { types, versions: releases, .. } = registry;
    for (key, value) in &mut *types {
        if let UnifiedType::Enum(value) = value {
            materialize_members(
                &mut value.ir.variants,
                &mut value.variant_versions,
                &value.variant_history,
                releases,
                protocol,
                key,
            )?;
        }
    }
    for (key, value) in types {
        if let UnifiedType::Struct(value) = value {
            materialize_members(
                &mut value.ir.fields,
                &mut value.field_versions,
                &value.field_history,
                releases,
                protocol,
                key,
            )?;
        }
    }
    Ok(())
}

fn materialize_members<M: Member>(
    members: &mut Vec<M>,
    versions: &mut BTreeMap<String, VersionRange>,
    history: &[(M, VersionRange)],
    releases: &[Version],
    protocol: &'static str,
    key: &str,
) -> Result<(), RegistryError> {
    let current = members.iter().map(|member| MemberRun {
        member,
        span: versions[member.name()].span(),
        history: None,
    });
    let earlier = history.iter().enumerate().map(|(index, (member, range))| {
        MemberRun { member, span: range.span(), history: Some(index) }
    });
    let runs: Vec<_> = current.chain(earlier).collect();
    for (index, name) in legacy_names(&runs, releases, protocol, key)? {
        let (earlier, range) = &history[index];
        let mut member = earlier.clone();
        member.meta_mut().set_wire_name(earlier.wire_name());
        member.set_name(name.clone());
        members.push(member);
        versions.insert(name, range.clone());
    }
    Ok(())
}

/// A run of releases in which a member has one shape and wire spelling:
/// the member of the merged IR (`history` `None`), or an earlier run of the
/// type's history.
struct MemberRun<'a, M> {
    member: &'a M,
    span: Span,
    history: Option<usize>,
}

impl<M: Member> MemberRun<'_, M> {
    /// Whether `other` is a run of the same shape and wire spelling.
    fn same(&self, other: &Self) -> bool {
        self.member.wire_name() == other.member.wire_name()
            && self.member.shape() == other.member.shape()
    }

    /// What the run is, for a collision's error.
    fn source(&self) -> String {
        let earlier = if self.history.is_some() { "the earlier " } else { "" };
        format!("{earlier}{} '{}'", M::NOUN, self.member.wire_name())
    }
}

/// The first release of each series among `releases`, which opens it: a
/// patch release that a later pin adds to an older series never does. A
/// registry without releases, as unit tests build one, takes every release
/// at which one of `runs` starts or ends.
fn series_openers<M>(
    releases: &[Version],
    runs: &[&MemberRun<M>],
) -> Vec<Version> {
    if releases.is_empty() {
        let mut bounds: BTreeSet<Version> =
            runs.iter().map(|run| run.span.since).collect();
        bounds.extend(runs.iter().filter_map(|run| run.span.until));
        return bounds.into_iter().collect();
    }
    let mut openers: Vec<Version> = Vec::new();
    for release in releases {
        if openers
            .last()
            .is_none_or(|last| (last.0, last.1) != (release.0, release.1))
        {
            openers.push(*release);
        }
    }
    openers
}

/// Name the historical runs of members, keyed by their place in the type's
/// history and in its order, so that adding a patch release of an older
/// series to the selection renames none.
///
/// The members that share a Rust name are named together. The series-level
/// history of that name is its shape in the release that opens each series
/// ([`series_openers`]); a change of shape there, or an absence, ends a run
/// of it. Those runs, but the one of the member that the IR has, are
/// numbered in release order, and the first run of releases of each takes
/// `{member}_legacy`, `{member}_legacy2` and so on. A run that opens no
/// series, which only patch releases have, and a later run of a
/// series-level run, which such a release interrupts, take the series of
/// their first release: `{member}_legacy_v{major}_{minor}`, then `_2`, `_3`
/// within one series (for variants `{Variant}LegacyV{major}p{minor}`, then
/// `r2`, `r3`). Where a member of the type holds one of the numbered
/// names, such as a QAPI member `foo-legacy` beside the earlier shapes of
/// `foo`, every run takes its series name; where one holds a series name
/// too, the clash is a [`RegistryError::NameCollision`].
fn legacy_names<M: Member>(
    runs: &[MemberRun<M>],
    releases: &[Version],
    protocol: &'static str,
    key: &str,
) -> Result<Vec<(usize, String)>, RegistryError> {
    // The Rust names of the type's members, each with what it is.
    let mut used = BTreeMap::new();
    // The runs of each Rust name, without the raw `r#` of a keyword.
    let mut stems: BTreeMap<String, Vec<&MemberRun<M>>> = BTreeMap::new();
    for run in runs {
        let name = M::rust_name(run.member.name());
        let stem = name.trim_start_matches("r#").to_owned();
        stems.entry(stem).or_default().push(run);
        if run.history.is_none() {
            used.insert(name, run.source());
        }
    }
    let mut names = Vec::new();
    for (stem, mut runs) in stems {
        if runs.iter().all(|run| run.history.is_none()) {
            continue;
        }
        runs.sort_by_key(|run| (run.span.since, run.history));
        // Each series-level run, as the runs that have its openers.
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut previous: Option<usize> = None;
        for opener in series_openers(releases, &runs) {
            let Some(index) =
                runs.iter().position(|run| run.span.contains(opener))
            else {
                previous = None;
                continue;
            };
            match (previous, groups.last_mut()) {
                (Some(before), Some(group))
                    if runs[before].same(runs[index]) =>
                {
                    if !group.contains(&index) {
                        group.push(index);
                    }
                }
                _ => groups.push(vec![index]),
            }
            previous = Some(index);
        }
        let mut numbered = BTreeMap::new();
        let historical = groups.iter().filter(|group| {
            group.iter().all(|index| runs[*index].history.is_some())
        });
        let legacy = stem + M::LEGACY;
        for (ordinal, group) in historical.enumerate() {
            let name = match ordinal {
                0 => legacy.clone(),
                _ => format!("{legacy}{}", ordinal + 1),
            };
            numbered.insert(group[0], name);
        }
        // A member of the type that holds one of the numbered names makes
        // every run of the name take its series name.
        if numbered.values().any(|name| used.contains_key(name)) {
            numbered.clear();
        }
        let mut series_numbers: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for (index, run) in runs.iter().enumerate() {
            let Some(history) = run.history else {
                continue;
            };
            let name = match numbered.remove(&index) {
                Some(name) => name,
                None => {
                    let (major, minor, _) = run.span.since;
                    let number =
                        series_numbers.entry((major, minor)).or_default();
                    *number += 1;
                    let [v, dot, nth] = M::SERIES;
                    let mut name = format!("{legacy}{v}{major}{dot}{minor}");
                    if *number > 1 {
                        name = format!("{name}{nth}{number}");
                    }
                    if let Some(first) = used.get(&name) {
                        return Err(RegistryError::NameCollision {
                            protocol,
                            namespace: format!("{} of {key}", M::NAMESPACE),
                            name,
                            first: first.clone(),
                            second: run.source(),
                        });
                    }
                    name
                }
            };
            debug_assert_eq!(M::rust_name(&name), name, "{key}");
            used.insert(name.clone(), run.source());
            names.push((history, name));
        }
    }
    names.sort();
    Ok(names)
}

/// Refuse a release in which a type changes between enum and struct, or
/// returns after its removal: one entry with one version range can describe
/// neither. Symbol planning gives each such run of releases its own name.
/// `tag` is the release being merged, and `tags` the first merged tag of each
/// earlier release.
pub(super) fn check_lifetime(
    registry: &UnifiedRegistry,
    protocol: &'static str,
    name: &str,
    enumeration: bool,
    tag: &str,
    tags: &BTreeMap<Version, String>,
) -> Result<(), RegistryError> {
    let (previous, range) = match registry.types.get(name) {
        None => return Ok(()),
        Some(UnifiedType::Enum(value)) => ("enum", &value.versions),
        Some(UnifiedType::Struct(value)) => ("struct", &value.versions),
    };
    let kind = if enumeration { "enum" } else { "struct" };
    if previous != kind {
        return Err(RegistryError::KindChanged {
            protocol,
            name: name.to_owned(),
            previous,
            kind,
            tag: tag.to_owned(),
        });
    }
    match range.until {
        Some(removed) => Err(RegistryError::Reappeared {
            protocol,
            name: name.to_owned(),
            removed: tags[&removed].clone(),
            tag: tag.to_owned(),
        }),
        None => Ok(()),
    }
}

/// Clean the documentation of an item that `version` introduces, and start its
/// range.
fn introduce(meta: &mut Metadata, version: Version) -> VersionRange {
    clean_docs(meta);
    let mut range = VersionRange::new(version);
    range.track_features(meta, version);
    range
}

/// [`introduce`] each member of a type that `version` introduces. A value that
/// an enum lists twice stays twice, which the inventory refuses.
fn introduce_members<M: Member>(
    members: &mut [M],
    version: Version,
) -> BTreeMap<String, VersionRange> {
    members
        .iter_mut()
        .map(|member| {
            (member.name().to_owned(), introduce(member.meta_mut(), version))
        })
        .collect()
}

/// Merge the members that a type has in `version`, its next merged release,
/// into `members`, those of the releases before it, whose ranges are in
/// `versions`.
///
/// A member has the type and the documentation of its newest release, and the
/// attributes of all its releases, but only the newest one's condition and
/// lifecycle features. Where a release changes its shape or spelling, or has
/// it again after an absence, the member starts a new range, and what it was
/// joins `history` with the earlier range.
fn merge_members<M: Member>(
    members: &mut Vec<M>,
    versions: &mut BTreeMap<String, VersionRange>,
    history: &mut Vec<(M, VersionRange)>,
    latest: &[M],
    version: Version,
) {
    for member in latest {
        let name = member.name();
        let index = members.iter().position(|old| old.name() == name);
        // The member of this Rust name is the same one, spelled otherwise.
        let index = index.or_else(|| {
            let rust_name = M::rust_name(name);
            members.iter().position(|old| M::rust_name(old.name()) == rust_name)
        });
        let Some(index) = index else {
            let mut member = member.clone();
            let range = introduce(member.meta_mut(), version);
            versions.insert(name.to_owned(), range);
            members.push(member);
            continue;
        };
        let old = &mut members[index];
        let renamed = old.name() != name;
        let mut range =
            versions.remove(old.name()).expect("every member has a range");
        if renamed || !old.keeps_shape(member) || range.until.is_some() {
            range.until.get_or_insert(version);
            history.push((old.clone(), range));
            range = VersionRange::new(version);
        }
        range.track_features(member.meta(), version);
        versions.insert(name.to_owned(), range);
        // A new spelling takes no attributes or documentation from the one
        // before. Nor do a flattened field, such as a gen:false command's
        // catch-all `arguments`, and a declared member of the same name from
        // each other: they are different fields.
        if renamed || old.flattened() != member.flattened() {
            *old = member.clone();
            clean_docs(old.meta_mut());
        } else {
            old.take_shape(member);
            merge_docs_from(old.meta_mut(), member.meta());
            refresh_current_attributes(old.meta_mut(), member.meta());
            old.meta_mut().add_missing(member.meta());
        }
    }
    for (name, range) in versions {
        if range.since < version && !latest.iter().any(|m| m.name() == name) {
            range.until.get_or_insert(version);
        }
    }
}

pub(super) fn merge_enum(
    registry: &mut UnifiedRegistry,
    name: &str,
    e: &Enum,
    version: Version,
) {
    if let Some(UnifiedType::Enum(existing)) = registry.types.get_mut(name) {
        let ir = &mut existing.ir;
        refresh_item(&mut ir.name, &mut ir.meta, &e.name, &e.meta);
        ir.meta.add_missing(&e.meta);
        existing.versions.track_features(&e.meta, version);
        merge_members(
            &mut ir.variants,
            &mut existing.variant_versions,
            &mut existing.variant_history,
            &e.variants,
            version,
        );
        return;
    }
    let mut ir = e.clone();
    let value = UnifiedEnum {
        versions: introduce(&mut ir.meta, version),
        variant_versions: introduce_members(&mut ir.variants, version),
        variant_history: Vec::new(),
        ir,
    };
    registry.types.insert(name.to_owned(), UnifiedType::Enum(value));
}

pub(super) fn merge_struct(
    registry: &mut UnifiedRegistry,
    name: &str,
    s: &Struct,
    version: Version,
) {
    if let Some(UnifiedType::Struct(existing)) = registry.types.get_mut(name) {
        let ir = &mut existing.ir;
        refresh_item(&mut ir.name, &mut ir.meta, &s.name, &s.meta);
        // Before the other new attributes: the flags join in an order of
        // their own.
        merge_flags(existing, &s.meta, version);
        merge_returns(existing, &s.meta, version);
        existing.ir.meta.add_missing(&s.meta);
        existing.versions.track_features(&s.meta, version);
        merge_members(
            &mut existing.ir.fields,
            &mut existing.field_versions,
            &mut existing.field_history,
            &s.fields,
            version,
        );
        return;
    }
    let mut ir = s.clone();
    let mut value = UnifiedStruct {
        versions: introduce(&mut ir.meta, version),
        field_versions: introduce_members(&mut ir.fields, version),
        field_history: Vec::new(),
        attr_versions: BTreeMap::new(),
        returns_history: Vec::new(),
        returns_enum: None,
        rust_since: None,
        alias: None,
        ir,
    };
    merge_flags(&mut value, &s.meta, version);
    merge_returns(&mut value, &s.meta, version);
    registry.types.insert(name.to_owned(), UnifiedType::Struct(value));
}

/// Mark every inline field on a cycle of inline references `boxed`: a value of
/// such a type would contain itself. A cycle can run through struct fields and
/// the payloads of enum variants, that is union branches and alternates;
/// arrays and boxed fields break it. Every inline field of a cycle is marked,
/// not only one per cycle.
pub(super) fn fix_recursive_types(registry: &mut UnifiedRegistry) {
    // Collect (type_name, field_name) pairs that need Box wrapping, then
    // apply mutations after releasing the immutable borrow on registry.
    let needs_box: BTreeSet<(String, String)> = {
        // Only inline references affect Rust size; Vec and Box already break
        // cycles.
        let mut deps: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (name, ut) in &registry.types {
            let mut referenced = BTreeSet::new();
            match ut {
                UnifiedType::Struct(us) => {
                    for field in &us.ir.fields {
                        if !field.array && !field.meta.has(Flag::Boxed) {
                            referenced.insert(rustify_type(&field.r#type));
                        }
                    }
                }
                UnifiedType::Enum(ue) => {
                    for variant in &ue.ir.variants {
                        if !variant.array
                            && let EnumVariantKind::Tuple(t) = &variant.kind
                        {
                            referenced.insert(rustify_type(t));
                        }
                    }
                }
            }
            deps.insert(name.clone(), referenced);
        }

        // Find types that are part of a cycle
        let mut result: BTreeSet<(String, String)> = BTreeSet::new();
        for (name, ut) in &registry.types {
            if let UnifiedType::Struct(us) = ut {
                for field in &us.ir.fields {
                    let referenced = rustify_type(&field.r#type);
                    if !field.array
                        && !field.meta.has(Flag::Boxed)
                        && is_reachable(
                            &referenced,
                            name,
                            &deps,
                            &mut BTreeSet::new(),
                        )
                    {
                        result.insert((name.clone(), field.name.clone()));
                    }
                }
            }
        }
        result
    };

    // Apply Box wrapping by setting a flag on the field
    for (type_name, field_name) in &needs_box {
        if let Some(UnifiedType::Struct(us)) = registry.types.get_mut(type_name)
        {
            for field in &mut us.ir.fields {
                if field.name == *field_name {
                    field.meta.set(Flag::Boxed);
                }
            }
        }
    }
}

/// Check if `target` is reachable from `start` through the dependency graph.
fn is_reachable<'a>(
    start: &'a str,
    target: &str,
    deps: &'a HashMap<String, BTreeSet<String>>,
    visited: &mut BTreeSet<&'a str>,
) -> bool {
    if start == target {
        return true;
    }
    if !visited.insert(start) {
        return false;
    }
    if let Some(refs) = deps.get(start) {
        for r in refs {
            if is_reachable(r, target, deps, visited) {
                return true;
            }
        }
    }
    false
}

/// Whether a type holds `version`: it is in its lifetime.
fn has_release(value: &UnifiedType, version: Version) -> bool {
    let range = match value {
        UnifiedType::Enum(value) => &value.versions,
        UnifiedType::Struct(value) => &value.versions,
    };
    range.span().contains(version)
}

/// The deepest nesting of struct members that [`same_on_the_wire`]
/// compares; deeper types must have one Rust name.
const WIRE_DEPTH: usize = 8;

/// Whether the type `left` in release `left_at` and `right` in `right_at`
/// are the same on the wire: one Rust type, or plain structs whose members
/// in those releases have the same wire names, optionality, arrays and
/// build conditions, and types that are the same on the wire in turn and
/// that `left_at` has.
///
/// A member type of another name must itself be available in `left_at`,
/// the earlier release. Coalescing carries `right` back over `left`'s
/// releases, while the member types it names keep their own lifetimes, so
/// a member type that `left_at` lacks would leave the carried-back type
/// naming something unavailable there and its replies would not decode.
fn same_on_the_wire(
    registry: &UnifiedRegistry,
    (left, left_at): (&str, Version),
    (right, right_at): (&str, Version),
    depth: usize,
) -> bool {
    if left == right {
        return true;
    }
    let (
        Some(UnifiedType::Struct(left_type)),
        Some(UnifiedType::Struct(right_type)),
    ) = (registry.types.get(left), registry.types.get(right))
    else {
        return false;
    };
    let plain = |value: &UnifiedStruct| {
        classify_type(&UnifiedType::Struct(value.clone()))
            == TypeCategory::DataType
            && value.attr_versions.is_empty()
            && !value.ir.fields.iter().any(Member::flattened)
    };
    if depth == 0
        || !plain(left_type)
        || !plain(right_type)
        || !has_release(&registry.types[left], left_at)
        || !has_release(&registry.types[right], right_at)
    {
        return false;
    }
    fn members(
        value: &UnifiedStruct,
        at: Version,
    ) -> BTreeMap<&str, &StructField> {
        value
            .ir
            .fields
            .iter()
            .filter(|field| {
                value
                    .field_versions
                    .get(&field.name)
                    .is_some_and(|range| range.span().contains(at))
            })
            .map(|field| (field.wire_name(), field))
            .collect()
    }
    let (left_members, right_members) =
        (members(left_type, left_at), members(right_type, right_at));
    left_members.len() == right_members.len()
        && left_members.iter().all(|(wire, left)| {
            right_members.get(wire).is_some_and(|right| {
                left.optional == right.optional
                    && left.array == right.array
                    && left.meta.condition().is_some()
                        == right.meta.condition().is_some()
                    && {
                        let (left, right) = (
                            rustify_type(&left.r#type),
                            rustify_type(&right.r#type),
                        );
                        left == right
                            || (registry.types.get(&right).is_some_and(
                                |member| has_release(member, left_at),
                            ) && same_on_the_wire(
                                registry,
                                (&left, left_at),
                                (&right, right_at),
                                depth - 1,
                            ))
                    }
            })
        })
}

/// Coalesce the wire-identical successors of a command's return types.
///
/// Take consecutive return types `A`, from release `a`, and `B`, from `b`,
/// where `B` is a struct that `b` introduces. Let `r` be the earliest release
/// at or after `a` such that `A` in every merged release of `[r, b)` is the
/// same on the wire as `B` in `b`, and `A` from `b` until its removal as
/// `B` in each of those releases. Where `r` is before `b`, `B` returns
/// from `r` and its Rust lifetime starts there, while its metadata keeps
/// QAPI's; `A`'s return type ends there, gone if `r` is `a`; and `A`'s
/// documentation says that it is the same on the wire as `B` from `r`.
/// `query-target` returns `TargetInfo` until 10.1 and `QemuTargetInfo`
/// from then, which is `TargetInfo` from 3.0, when its `arch` became a
/// `SysEmuTarget`.
///
/// A type that two coalescings would move or alias in two ways is a
/// [`RegistryError::CoalesceAmbiguous`].
///
/// Each pair of a command's return types coalesces by itself, the earlier
/// pair first: of `A`, `B` and `C` that are the same throughout, `B`
/// returns from `a` and `C` from `b`.
pub(super) fn coalesce_returns(
    registry: &mut UnifiedRegistry,
    protocol: &'static str,
) -> Result<(), RegistryError> {
    /// `successor`, the entry `index` of `command`'s return types as the
    /// merge left them, returns from `from` in place of `predecessor`.
    struct Coalescing {
        command: String,
        index: usize,
        predecessor: String,
        successor: String,
        from: Version,
    }
    let mut releases = registry.versions.clone();
    releases.sort();
    releases.dedup();
    let mut plans: Vec<Coalescing> = Vec::new();
    for (key, value) in &registry.types {
        let UnifiedType::Struct(command) = value else {
            continue;
        };
        for (index, pair) in command.returns_history.windows(2).enumerate() {
            let [(a, before), (b, after)] = pair else {
                unreachable!("windows of two")
            };
            let (before, before_array) =
                crate::metadata_emit::returns_element(before);
            let (after, after_array) =
                crate::metadata_emit::returns_element(after);
            let Some(UnifiedType::Struct(successor)) =
                registry.types.get(after)
            else {
                continue;
            };
            let Some(UnifiedType::Struct(predecessor)) =
                registry.types.get(before)
            else {
                continue;
            };
            if before_array != after_array || successor.versions.since != *b {
                continue;
            }
            let same = |at: Version, other: Version| {
                same_on_the_wire(
                    registry,
                    (before, at),
                    (after, other),
                    WIRE_DEPTH,
                )
            };
            // After `b`, the alias stands for `B` until `A`'s removal.
            let later = releases.iter().filter(|release| {
                *release >= b && predecessor.versions.span().contains(**release)
            });
            if !later.clone().all(|release| same(*release, *release)) {
                continue;
            }
            let mut from = *b;
            for release in releases
                .iter()
                .rev()
                .filter(|release| (*a..*b).contains(*release))
            {
                if !same(*release, *b) {
                    break;
                }
                from = *release;
            }
            if from < *b {
                plans.push(Coalescing {
                    command: key.clone(),
                    index: index + 1,
                    predecessor: before.to_owned(),
                    successor: after.to_owned(),
                    from,
                });
            }
        }
    }
    let describe = |plan: &Coalescing| {
        format!(
            "{} -> {} from {}",
            plan.predecessor,
            plan.successor,
            version_str(plan.from)
        )
    };
    for (index, plan) in plans.iter().enumerate() {
        for other in &plans[..index] {
            let moves = plan.successor == other.successor;
            let aliases = plan.predecessor == other.predecessor;
            if (moves || aliases)
                && (&plan.predecessor, &plan.successor, plan.from)
                    != (&other.predecessor, &other.successor, other.from)
            {
                return Err(RegistryError::CoalesceAmbiguous {
                    protocol,
                    name: if moves {
                        plan.successor.clone()
                    } else {
                        plan.predecessor.clone()
                    },
                    first: describe(other),
                    second: describe(plan),
                });
            }
        }
    }
    // The plans of a command follow the order of its return types, and
    // one that is applied takes entries away before those of the later
    // plans: as many as `removed` counts for the command.
    let mut removed = BTreeMap::<String, usize>::new();
    for Coalescing { command, index, predecessor, successor, from } in plans {
        if let Some(UnifiedType::Struct(value)) =
            registry.types.get_mut(&command)
        {
            let removed = removed.entry(command.clone()).or_default();
            let index = index - *removed;
            let entries = value.returns_history.len();
            value.returns_history[index].0 = from;
            if value.returns_history[index - 1].0 == from {
                value.returns_history.remove(index - 1);
            }
            value
                .returns_history
                .dedup_by(|later, earlier| later.1 == earlier.1);
            *removed += entries - value.returns_history.len();
        }
        if let Some(UnifiedType::Struct(value)) =
            registry.types.get_mut(&successor)
        {
            value.rust_since = Some(from);
        }
        if let Some(UnifiedType::Struct(value)) =
            registry.types.get_mut(&predecessor)
        {
            value.alias = Some((from, successor.clone()));
        }
        registry.coalesced.push((command, predecessor, successor, from));
    }
    Ok(())
}
