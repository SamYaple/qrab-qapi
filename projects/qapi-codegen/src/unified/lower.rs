//! Per-release extraction, parsing and lowering to the Rust IR.

use super::{merge::Member, *};
use crate::{
    MembersOrRef, QapiAlternate, QapiCommand, QapiEvent, QapiStruct,
    QapiTypeRef, QapiUnion,
    symbols::{SYNTHESIZED, SchemaNames, implicit_tag, synthesized},
};
use std::{collections::HashSet, path::PathBuf};

/// Process a single version's schema through the IR pipeline, with symbols
/// planned for that version alone.
/// Returns maps of enum name → Enum IR and struct name → Struct IR.
#[cfg(test)]
pub(crate) fn process_version_schema(
    sources: &[(PathBuf, String)],
) -> SchemaResult<(HashMap<String, Enum>, HashMap<String, Struct>)> {
    let (mut symbols, used) = plan_version(sources)?;
    symbols.keep_predefined(&used);
    symbols.finish();
    process_version_schema_with_names(sources, &symbols, &used, &mut Vec::new())
}

/// Collect the symbols of one release, with every type that its era
/// predefines, and the predefined types that it uses.
fn plan_version(
    sources: &[(PathBuf, String)],
) -> SchemaResult<(SchemaNames, BTreeSet<&'static str>)> {
    let schemas = crate::builtins::parse_sources(
        sources,
        &crate::builtins::PREDEFINED.into(),
    )?;
    let used = crate::builtins::used_predefined(&schemas);
    let mut symbols = SchemaNames::default();
    for (_, schema) in &schemas {
        symbols.collect(schema);
    }
    Ok((symbols, used))
}

/// The warning for documentation that names another symbol than its
/// definition.
fn mislabeled(token: &QapiSchemaToken<'_>) -> Option<WarningKind> {
    let header = token.header()?;
    let documented = header.doc.as_ref()?.name;
    if documented.eq_ignore_ascii_case(&header.name) {
        return None;
    }
    Some(WarningKind::MislabeledDocumentation {
        definition: definition(token)?,
        documented: documented.to_owned(),
    })
}

/// Refuse two members of one object, such as `'a'` and `'*a'`, which the IR
/// cannot hold: in a struct, the inline base of a union, the inline
/// arguments of a command or event, or an anonymous struct among them.
fn distinct_members(token: &QapiSchemaToken<'_>) -> SchemaResult {
    fn duplicate(fields: &crate::QapiMembers<'_>) -> Option<String> {
        let mut names = HashSet::new();
        fields.iter().find_map(|field| {
            if !names.insert(field.name.as_ref()) {
                return Some(field.name.to_string());
            }
            match &field.r#type {
                QapiTypeRef::InlineStruct(inner) => duplicate(inner),
                _ => None,
            }
        })
    }
    let inline = |data: Option<&MembersOrRef<'_>>| match data {
        Some(MembersOrRef::Members(fields)) => duplicate(fields),
        _ => None,
    };
    let name = match token {
        QapiSchemaToken::Struct(value) => duplicate(&value.data),
        QapiSchemaToken::Union(value) => inline(Some(&value.base)),
        QapiSchemaToken::Command(value) => inline(value.data.as_ref()),
        QapiSchemaToken::Event(value) => inline(value.data.as_ref()),
        _ => None,
    };
    let Some(name) = name else { return Ok(()) };
    let version = crate::parser_version();
    // From 2.6 the validation refuses them as clashing members.
    debug_assert!(version < (2, 6, 0), "{name} is no clash");
    Err(if version < (2, 5, 0) {
        unsupported(Construct::DuplicateMember { name })
    } else {
        SchemaErrorKind::Crash { crash: Crash::OptionalTwin { name } }.into()
    })
}

/// Require a union's base to name a struct, with the kind that QEMU's
/// checks report otherwise.
fn base_kind(
    base: &MembersOrRef<'_>,
    kinds: &HashMap<String, SchemaItem>,
) -> Result<(), SchemaErrorKind> {
    match base {
        MembersOrRef::Unset => Ok(()),
        MembersOrRef::Members(_) => Err(SchemaErrorKind::AnonymousStruct),
        MembersOrRef::Ref(name) => match kinds.get(name.as_ref()) {
            Some(SchemaItem::Struct) => Ok(()),
            Some(kind) => Err(SchemaErrorKind::TypeNotAllowed {
                meta: kind.as_str(),
                reference: format!("'{name}'"),
            }),
            None => {
                Err(SchemaErrorKind::UnknownType { name: name.to_string() })
            }
        },
    }
}

/// Where a definition is, for the errors in it.
struct Place<'a> {
    label: Option<String>,
    file: &'a Path,
    /// The file's text and the definition's, unless QEMU predefines it.
    text: Option<(&'a str, &'a str)>,
}

impl<'a> Place<'a> {
    fn of(
        token: &QapiSchemaToken<'a>,
        file: &'a Path,
        content: Option<&'a str>,
    ) -> Self {
        let text = match token {
            QapiSchemaToken::Unsupported(text) => Some(*text),
            _ => token.definition_text(),
        };
        Self { label: definition(token), file, text: content.zip(text) }
    }

    /// Name this place in an error, unless the error names an inner one
    /// already. Only an error looks for the line and column.
    fn locate<T>(
        &self,
        result: Result<T, impl Into<SchemaError>>,
    ) -> SchemaResult<T> {
        let position = || {
            let (content, text) = self.text?;
            crate::locate(content, text)
        };
        result
            .in_definition(|| self.label.clone())
            .in_file(self.file)
            .at(position)
    }
}

/// The error for structs that cannot follow their bases, which are undefined
/// or form a cycle. QEMU accepts both before 2.4; from 2.4 the validation
/// refuses them.
fn unresolved_bases(structs: &[(Place<'_>, QapiStruct<'_>)]) -> SchemaResult {
    let pairs: Vec<(String, String)> = structs
        .iter()
        .map(|(_, value)| {
            let base = value.base.as_deref().unwrap_or_default();
            (value.header.name.to_string(), base.to_owned())
        })
        .collect();
    debug_assert!(crate::parser_version() < (2, 4, 0), "{pairs:?}");
    let bases: HashMap<&str, &str> =
        pairs.iter().map(|(name, base)| (&**name, &**base)).collect();
    // A chain of these bases that comes back to where it started.
    let cyclic = pairs.iter().position(|(start, _)| {
        let mut name = start.as_str();
        (0..bases.len()).any(|_| {
            name = bases.get(name).copied().unwrap_or_default();
            name == start
        })
    });
    let construct = match cyclic {
        Some(index) => Construct::BaseCycle { name: pairs[index].0.clone() },
        None => Construct::UndefinedBases { pending: pairs },
    };
    let (place, _) = &structs[cyclic.unwrap_or(0)];
    place.locate(Err(unsupported(construct)))
}

/// Before 2.4 QEMU checks no type reference but a union's base (from 2.0)
/// and event data (from 2.1), so a schema whose definitions use a type
/// that it does not define is valid; the IR cannot represent one. The
/// first such reference of a member, branch, argument or return type, in
/// the order of the files and their definitions, is
/// [`Construct::UndefinedType`]; bases that are no struct are
/// [`Construct::UndefinedBases`] and [`Construct::UnionBase`].
fn undefined_types(
    definitions: &[(Place<'_>, QapiSchemaToken<'_>)],
    kinds: &HashMap<String, SchemaItem>,
) -> SchemaResult {
    let builtins = crate::builtins::Builtins::current();
    // QEMU defines a tag enum for each union.
    let tags: HashSet<_> = definitions
        .iter()
        .filter_map(|(_, token)| match token {
            QapiSchemaToken::Union(value) => {
                Some(implicit_tag(&value.header.name))
            }
            _ => None,
        })
        .collect();
    for (place, token) in definitions {
        for name in crate::builtins::references(token) {
            let defined = builtins.defines(name)
                || kinds.contains_key(name)
                || tags.contains(name);
            place.locate(require(defined, || {
                let name = name.to_owned();
                unsupported(Construct::UndefinedType { name })
            }))?;
        }
    }
    Ok(())
}

/// The names that the definitions so far have taken.
#[derive(Default)]
struct Namespace {
    commands: HashSet<String>,
    events: HashSet<String>,
    /// The type names, each with the definition that takes it: a simple
    /// union takes that of its tag enum as well.
    types: HashMap<String, String>,
}

impl Namespace {
    /// Take the names of a definition, unless the IR could not tell it apart
    /// from another one or from a builtin. QEMU accepts that before 2.4,
    /// when it has no namespace of definitions; from 2.4 the validation
    /// refuses it.
    fn take(&mut self, token: &QapiSchemaToken<'_>) -> SchemaResult {
        let Some(name) = token.definition_name().map(str::to_owned) else {
            return Ok(());
        };
        let before_2_4 = crate::parser_version() < (2, 4, 0);
        // Commands and events whose C names clash are valid: the symbol plan
        // gives each its own Rust name. Two of one name are not.
        let names = match token {
            QapiSchemaToken::Command(_) => Some(&mut self.commands),
            QapiSchemaToken::Event(_) => Some(&mut self.events),
            _ => None,
        };
        if let Some(names) = names {
            return require(names.insert(name.clone()), || {
                debug_assert!(before_2_4, "{name} is no duplicate");
                unsupported(Construct::SharedName { name })
            });
        }
        if before_2_4 && crate::builtins::Builtins::current().reserves(&name) {
            return Err(unsupported(Construct::BuiltinName { name }));
        }
        let tag = match token {
            QapiSchemaToken::Union(value)
                if !value.legacy_alternate && value.discriminator.is_none() =>
            {
                Some(implicit_tag(&name))
            }
            _ => None,
        };
        for symbol in std::iter::once(name.clone()).chain(tag) {
            if let Some(previous) =
                self.types.insert(symbol.clone(), name.clone())
            {
                debug_assert!(before_2_4, "{symbol} is no duplicate");
                return Err(unsupported(Construct::SharedTypeName {
                    symbol,
                    previous,
                    name,
                }));
            }
        }
        Ok(())
    }

    /// Whether a type is the tag enum of a simple union.
    fn is_implicit_tag(&self, name: &str) -> bool {
        self.types.get(name).is_some_and(|definition| definition != name)
    }
}

/// The lowering of one release. References resolve by exact QAPI names before
/// the items get the Rust names by which the releases are merged.
struct Lowering<'a> {
    symbols: &'a SchemaNames,
    /// What each declared type is.
    kinds: HashMap<String, SchemaItem>,
    namespace: Namespace,
    /// The Rust names that are taken, for the anonymous structs.
    names: HashSet<String>,
    /// The items lowered so far, by their names in the IR: a QAPI name, or
    /// one that is [`synthesized`].
    enums: HashMap<String, Enum>,
    structs: HashMap<String, Struct>,
    warnings: &'a mut Vec<WarningKind>,
}

impl Lowering<'_> {
    /// The planned Rust name of a type that the schema declares.
    fn type_name(&self, name: &str) -> Option<String> {
        self.kinds.contains_key(name).then(|| self.symbols.type_name(name))
    }

    /// Lower a definition that needs no other one lowered before it.
    fn independent(&mut self, token: QapiSchemaToken<'_>) -> SchemaResult {
        let version = crate::parser_version();
        let value = match token {
            QapiSchemaToken::Struct(value) => return self.add_struct(value),
            // Before 2.4 the generators read an enum value written as an
            // object loosely.
            QapiSchemaToken::Enum(value)
                if version < (2, 4, 0)
                    && value.data.iter().any(|value| value.dictionary) =>
            {
                return Err(unsupported(Construct::Expression));
            }
            QapiSchemaToken::Enum(value) => process_enum(value),
            // 2.5 checks an alternate's branches against its implicit tag
            // member, `type`.
            QapiSchemaToken::Alternate(value)
                if ((2, 5, 0)..(2, 6, 0)).contains(&version)
                    && value.data.0.iter().any(|b| b.name == "type") =>
            {
                let crash = Crash::AlternateTypeBranch;
                return Err(SchemaErrorKind::Crash { crash }.into());
            }
            QapiSchemaToken::Alternate(value) => process_alternate(value)?,
            // A legacy alternate's generators ignore its base, which QEMU
            // checks from 2.0 like any union's.
            QapiSchemaToken::Union(mut value) => {
                let base = std::mem::take(&mut value.base);
                if version >= (2, 0, 0) {
                    base_kind(&base, &self.kinds)?;
                }
                process_alternate(QapiAlternate::try_from(value)?)?
            }
            QapiSchemaToken::Unsupported(_) => {
                return Err(unsupported(Construct::Expression));
            }
            _ => return Ok(()),
        };
        self.enums.insert(value.name.clone(), value);
        Ok(())
    }

    /// Lower a struct whose base is lowered, and the anonymous structs of
    /// its members.
    fn add_struct(&mut self, value: QapiStruct<'_>) -> SchemaResult {
        let (processed, extracted) =
            process_struct(value, &self.structs, &mut self.names)?;
        for value in std::iter::once(processed).chain(extracted) {
            self.structs.insert(value.name.clone(), value);
        }
        Ok(())
    }

    /// Lower the structs that have a base, each after its base, which may
    /// follow it, including across include files.
    fn derived_structs(
        &mut self,
        mut pending: Vec<(Place<'_>, QapiStruct<'_>)>,
    ) -> SchemaResult {
        while !pending.is_empty() {
            let count = pending.len();
            let mut waiting = Vec::new();
            for (place, value) in pending {
                let base = value.base.as_deref().unwrap_or_default();
                if self.structs.contains_key(base) {
                    place.locate(self.add_struct(value))?;
                } else {
                    waiting.push((place, value));
                }
            }
            if waiting.len() == count {
                return unresolved_bases(&waiting);
            }
            pending = waiting;
        }
        Ok(())
    }

    /// Lower a flat or simple union.
    fn union(&mut self, value: QapiUnion<'_>) -> SchemaResult {
        // Before 2.0 QEMU does not resolve a union's base, which the IR takes
        // only from a struct.
        if crate::parser_version() < (2, 0, 0)
            && let MembersOrRef::Ref(base) = &value.base
            && self.kinds.get::<str>(base) != Some(&SchemaItem::Struct)
        {
            let base = base.to_string();
            return Err(unsupported(Construct::UnionBase { base }));
        }
        if let Some(discriminator) = value.discriminator.as_deref() {
            self.check_discriminator(&value, discriminator)?;
        }
        let name = &value.header.name;
        let root = self.symbols.type_name(name);
        let branch = synthesized(&self.symbols.role(&format!("{root}Branch")));
        let tag = synthesized(&self.symbols.type_name(&implicit_tag(name)));
        let (mut union, branches, tags) =
            process_union(value, &self.structs, &self.enums)?;
        for field in &mut union.fields {
            if field.meta.has(Flag::Flatten) {
                field.r#type.clone_from(&branch);
            } else if tags.is_some() && field.meta.has(Flag::Discriminator) {
                field.r#type.clone_from(&tag);
            }
        }
        if let Some(tags) = tags {
            self.enums.insert(tag.clone(), Enum { name: tag, ..tags });
        }
        self.enums.insert(branch.clone(), Enum { name: branch, ..branches });
        self.structs.insert(union.name.clone(), union);
        Ok(())
    }

    /// Check that a flat union's discriminator is one that the IR can
    /// represent, and that its branches are values of it.
    fn check_discriminator(
        &mut self,
        union: &QapiUnion<'_>,
        discriminator: &str,
    ) -> SchemaResult {
        let version = crate::parser_version();
        let field = self.discriminator(union, discriminator)?;
        let discriminator = discriminator.to_owned();
        // QEMU accepts them before 2.0; from 2.0 the validation refuses them.
        if field.optional || field.array {
            debug_assert!(version < (2, 0, 0), "{discriminator}");
            return Err(unsupported(Construct::DiscriminatorShape {
                discriminator,
            }));
        }
        let discriminator_type = field.r#type;
        // A simple union's tag enum, which the IR does not name for other
        // definitions: QEMU fails on it from 2.0 to 4.1 and accepts it from
        // 4.2.
        if version >= (2, 0, 0)
            && self.namespace.is_implicit_tag(&discriminator_type)
        {
            return Err(if version < (4, 2, 0) {
                let crash = Crash::ImplicitTagDiscriminator { discriminator };
                SchemaErrorKind::Crash { crash }.into()
            } else {
                unsupported(Construct::ImplicitTagDiscriminator {
                    discriminator,
                    discriminator_type,
                })
            });
        }
        if let Some(tags) = self.enums.get(&discriminator_type) {
            for branch in &union.data.0 {
                let known =
                    tags.variants.iter().any(|tag| tag.name == branch.name);
                require(known || version < (2, 0, 0), || {
                    SchemaErrorKind::UnknownBranch {
                        branch: branch.name.to_string(),
                        discriminator_type: discriminator_type.clone(),
                    }
                })?;
            }
        } else if version < (2, 0, 0) {
            self.warnings.push(WarningKind::NonEnumDiscriminator {
                union: union.header.name.to_string(),
                discriminator,
                discriminator_type,
            });
        } else {
            return Err(SchemaErrorKind::DiscriminatorNotEnum {
                discriminator,
                discriminator_type,
            }
            .into());
        }
        Ok(())
    }

    /// The member of a flat union's base that its discriminator names.
    fn discriminator(
        &self,
        union: &QapiUnion<'_>,
        discriminator: &str,
    ) -> Result<StructField, LowerError> {
        let name = &union.header.name;
        let field = match &union.base {
            MembersOrRef::Ref(base) => {
                let base = lookup_struct(&self.structs, name, base)?;
                let mut fields = base.fields.iter();
                fields.find(|field| field.name == discriminator).cloned()
            }
            MembersOrRef::Members(members) => members
                .iter()
                .find(|member| member.name == discriminator)
                .map(|member| process_member(member.clone(), name))
                .transpose()?,
            MembersOrRef::Unset => None,
        };
        field.ok_or_else(|| LowerError::MissingDiscriminator {
            union: name.to_string(),
            discriminator: discriminator.to_owned(),
        })
    }

    /// QEMU takes an alternate as boxed arguments until 4.1 (boxed arrives
    /// in 2.7); from 4.2 the validation refuses them.
    fn refuse_boxed_alternate(
        &self,
        boxed: Option<bool>,
        data: &Option<MembersOrRef<'_>>,
    ) -> SchemaResult {
        if boxed == Some(true)
            && let Some(MembersOrRef::Ref(name)) = data
            && self.kinds.get::<str>(name) == Some(&SchemaItem::Alternate)
        {
            debug_assert!(
                crate::parser_version() < (4, 2, 0),
                "{name} is boxed"
            );
            let name = name.to_string();
            return Err(unsupported(Construct::BoxedAlternate { name }));
        }
        Ok(())
    }

    fn event(&mut self, value: QapiEvent<'_>) -> SchemaResult {
        self.refuse_boxed_alternate(value.boxed, &value.data)?;
        let name = synthesized(&self.symbols.event_name(&value.header.name));
        let event = process_event(value, &self.structs)?;
        self.structs.insert(name.clone(), Struct { name, ..event });
        Ok(())
    }

    /// The Rust names that the plan or an item so far has taken for data.
    fn occupied(&self) -> HashSet<String> {
        let items = self.structs.keys().chain(self.enums.keys());
        let items = items.map(|name| match name.strip_prefix(SYNTHESIZED) {
            Some(name) => name.to_owned(),
            None => self.type_name(name).unwrap_or_else(|| rustify_name(name)),
        });
        self.symbols.data_symbols().into_iter().chain(items).collect()
    }

    /// Lower a command, whose Rust name joins those in `occupied`.
    fn command(
        &mut self,
        value: QapiCommand<'_>,
        occupied: &mut HashSet<String>,
    ) -> SchemaResult {
        self.refuse_boxed_alternate(value.boxed, &value.data)?;
        // 2.4 accepts an anonymous struct as the return type alone.
        if ((2, 4, 0)..(2, 5, 0)).contains(&crate::parser_version())
            && matches!(value.returns, Some(QapiTypeRef::InlineStruct(_)))
        {
            let member = "returns".into();
            return Err(unsupported(Construct::AnonymousStruct { member }));
        }
        let data = match &value.data {
            Some(MembersOrRef::Ref(name)) => Some(name.to_string()),
            _ => None,
        };
        let returns = match &value.returns {
            Some(QapiTypeRef::Ref(name)) => self.type_name(name),
            Some(QapiTypeRef::ArrayRef(name)) => {
                self.type_name(name).map(|name| format!("Vec<{name}>"))
            }
            _ => None,
        };
        let name = value.header.name.to_string();
        let mut command = process_command(value, &self.structs)?;
        let request = self.symbols.command_name(&name);
        if request != rustify_name(&name) {
            command.meta.set_wire_name(&name);
            command.name = request;
        }
        if let Some(returns) = returns {
            command.meta.set_returns(&returns);
        }
        let mut key = rustify_name(&command.name);
        // A command and its data struct can rustify to one identifier
        // (blockdev-snapshot-sync / BlockdevSnapshotSync): a single entry
        // represents both, the struct with the command's attributes. With
        // two (netdev_add / Netdev) the command gets an entry of its own.
        if let Some(data) = data
            && !self.symbols.separate_request(&name)
            && key == rustify_name(&data)
            && let Some(existing) = self.structs.get_mut(&data)
        {
            merge_command_attrs_onto(&command, existing);
            return Ok(());
        }
        // A command and its *response* can rustify to the same identifier
        // (guest-file-read / GuestFileRead, guest-exec / GuestExec). Preserve
        // the data type and give the request an explicit Command suffix.
        // Otherwise Returns resolves to the request itself and decoding
        // silently loses response fields or fails on missing arguments.
        if occupied.contains(&key) {
            command.meta.set_wire_name(&command.name);
            let root = self.symbols.command_root(&name);
            command.name = self.symbols.role(&format!("{root}Command"));
            key = rustify_name(&command.name);
            // The plan gives that name to nothing else, nor do the extracted
            // types take it.
            assert!(
                !occupied.contains(&key),
                "{key} is planned for the command alone"
            );
        }
        command.name = synthesized(&key);
        occupied.insert(key);
        self.structs.insert(command.name.clone(), command);
        Ok(())
    }

    /// The items by their Rust names.
    fn finish(mut self) -> (HashMap<String, Enum>, HashMap<String, Struct>) {
        self.symbols.rewrite_types(
            self.kinds.keys(),
            &mut self.enums,
            &mut self.structs,
        );
        let count = self.enums.len() + self.structs.len();
        let enums: HashMap<_, _> = self
            .enums
            .into_values()
            .map(|value| (rustify_name(&value.name), value))
            .collect();
        let structs: HashMap<_, _> = self
            .structs
            .into_values()
            .map(|value| (rustify_name(&value.name), value))
            .collect();
        // The plan names every item of a release apart; a clash here would
        // drop an item, so it is a generator bug, which fails the release.
        assert!(
            enums.len() + structs.len() == count
                && enums.keys().all(|name| !structs.contains_key(name)),
            "two items of one release have one Rust name"
        );
        (enums, structs)
    }
}

/// Lower one release with the predefined types of `predefined`, adding the
/// quirks it tolerates to `warnings`. A schema with several faults fails with
/// the first one, so the order of the steps and of their checks is behaviour.
pub(super) fn process_version_schema_with_names(
    sources: &[(PathBuf, String)],
    symbols: &SchemaNames,
    predefined: &BTreeSet<&str>,
    warnings: &mut Vec<WarningKind>,
) -> SchemaResult<(HashMap<String, Enum>, HashMap<String, Struct>)> {
    let schemas = crate::builtins::parse_sources(sources, predefined)?;
    crate::schema_validation::validate(&schemas, sources)?;
    // The predefined types, which come last, are in no file.
    let contents = sources.iter().map(|(_, content)| Some(content.as_str()));
    let definitions: Vec<_> = schemas
        .into_iter()
        .zip(contents.chain([None]))
        .flat_map(|((path, schema), content)| {
            schema
                .0
                .into_iter()
                .map(move |token| (Place::of(&token, path, content), token))
        })
        .collect();
    let kinds = definitions
        .iter()
        .filter_map(|(_, token)| match token.kind()? {
            SchemaItem::Command | SchemaItem::Event => None,
            kind => Some((token.definition_name()?.to_owned(), kind)),
        })
        .collect();
    if crate::parser_version() < (2, 4, 0) {
        undefined_types(&definitions, &kinds)?;
    }
    let mut lowering = Lowering {
        symbols,
        kinds,
        namespace: Namespace::default(),
        names: symbols.names.clone(),
        enums: HashMap::new(),
        structs: HashMap::new(),
        warnings,
    };
    // Definitions that refer to others wait for those.
    let (mut structs, mut unions) = (Vec::new(), Vec::new());
    let (mut events, mut commands) = (Vec::new(), Vec::new());
    for (place, token) in definitions {
        lowering.warnings.extend(mislabeled(&token));
        place.locate(lowering.namespace.take(&token))?;
        place.locate(distinct_members(&token))?;
        match token {
            QapiSchemaToken::Struct(value) if value.base.is_some() => {
                structs.push((place, value));
            }
            QapiSchemaToken::Union(value) if !value.legacy_alternate => {
                unions.push((place, value));
            }
            QapiSchemaToken::Event(value) => events.push((place, value)),
            QapiSchemaToken::Command(value) => commands.push((place, value)),
            token => place.locate(lowering.independent(token))?,
        }
    }
    lowering.derived_structs(structs)?;
    for (place, value) in unions {
        place.locate(lowering.union(value))?;
    }
    for (place, value) in events {
        place.locate(lowering.event(value))?;
    }
    let mut occupied = lowering.occupied();
    for (place, value) in commands {
        place.locate(lowering.command(value, &mut occupied))?;
    }
    Ok(lowering.finish())
}

/// Result of extracting and parsing a single version's schema.
pub(super) struct VersionResult {
    pub(super) tag: String,
    pub(super) version: Version,
    /// The release's place in tag order, four-component tags included.
    pub(super) order: (u32, u32, u32, u32),
    /// Hash of the raw schema content (for dedup of identical patch releases).
    pub(super) schema_hash: u64,
    pub(super) enums: HashMap<String, Enum>,
    pub(super) structs: HashMap<String, Struct>,
    pub(super) warnings: Vec<Warning>,
}

/// A member as its type declares it: its IR name, and whether it is a
/// flattened field, which has no name of its own on the wire.
type MemberId = (String, bool);

fn member_id(member: &impl Member) -> MemberId {
    (member.name().to_owned(), member.flattened())
}

/// The members of a type that have one Rust name.
#[derive(Default)]
struct Namesakes {
    /// Each one once, those of newer releases first.
    members: Vec<MemberId>,
    /// Whether one release has two of them.
    clash: bool,
}

/// The names, by type, of the members that give up their Rust name because
/// another member of the same release has it too. `types` has those of newer
/// releases first. The first member of a Rust name keeps it, one on the wire
/// before a flattened field, and each other one gets the first of its
/// alternatives that no member of the type has.
fn alternative_names<'a, M: Member + 'a>(
    types: impl Iterator<Item = (&'a String, &'a Vec<M>)>,
) -> HashMap<String, HashMap<MemberId, String>> {
    let mut owners: BTreeMap<_, BTreeMap<String, Namesakes>> = BTreeMap::new();
    for (owner, members) in types {
        let namesakes = owners.entry(owner).or_default();
        let mut release = HashSet::new();
        for member in members {
            let rust_name = M::rust_name(member.name());
            let group = namesakes.entry(rust_name.clone()).or_default();
            group.clash |= !release.insert(rust_name);
            let id = member_id(member);
            if !group.members.contains(&id) {
                group.members.push(id);
            }
        }
    }
    let alternatives = |namesakes: BTreeMap<String, Namesakes>| {
        let mut used: HashSet<_> = namesakes.keys().cloned().collect();
        let mut names = HashMap::new();
        for (rust_name, mut group) in namesakes {
            if !group.clash {
                continue;
            }
            group.members.sort_by_key(|(_, flattened)| *flattened);
            let base =
                rust_name.trim_start_matches("r#").to_owned() + M::ALTERNATIVE;
            for id in group.members.into_iter().skip(1) {
                let take = |name: &str| used.insert(M::rust_name(name));
                names.insert(id, first_free(base.clone(), take));
            }
        }
        names
    };
    owners
        .into_iter()
        .map(|(owner, namesakes)| (owner.clone(), alternatives(namesakes)))
        .collect()
}

/// Give the members of `names` those names, and keep their own ones as their
/// wire names.
fn rename_members<M: Member>(
    members: &mut [M],
    names: &HashMap<MemberId, String>,
) {
    for member in members {
        if let Some(name) = names.get(&member_id(member)) {
            let wire = member.name().to_owned();
            member.meta_mut().keep_wire_name(&wire);
            member.set_name(name.clone());
        }
    }
}

/// Give the members of a type that one Rust name would join, such as `type`
/// and `Type`, names of their own, the same ones in every release.
pub(super) fn normalize_member_names(versions: &mut [VersionResult]) {
    let mut newest_first: Vec<_> = versions.iter().collect();
    newest_first.sort_by_key(|version| std::cmp::Reverse(version.order));
    let structs = newest_first.iter().flat_map(|version| &version.structs);
    let fields =
        alternative_names(structs.map(|(owner, s)| (owner, &s.fields)));
    let enums = newest_first.iter().flat_map(|version| &version.enums);
    let variants =
        alternative_names(enums.map(|(owner, e)| (owner, &e.variants)));
    for version in versions {
        for (owner, value) in &mut version.structs {
            rename_members(&mut value.fields, &fields[owner]);
        }
        for (owner, value) in &mut version.enums {
            rename_members(&mut value.variants, &variants[owner]);
        }
    }
}

/// Bound concurrent git processes and parser workers even on hosts with large
/// CPU counts. Keep input order so errors and merges are reproducible.
pub(super) fn parse_versions<T: Send>(
    tags: &[&str],
    parse: impl Fn(&str) -> Result<T, RegistryError> + Sync,
) -> Result<Vec<T>, RegistryError> {
    let workers =
        std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let mut results = Vec::with_capacity(tags.len());
    for batch in tags.chunks(workers) {
        // Join every worker before returning: a worker left running when the
        // scope ends would make its panic the caller's.
        let batch: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|tag| {
                    let parse = &parse;
                    (*tag, scope.spawn(move || parse(tag)))
                })
                .collect();
            handles
                .into_iter()
                .map(|(tag, handle)| {
                    handle.join().unwrap_or_else(|_| {
                        Err(RegistryError::WorkerPanicked {
                            tag: tag.to_owned(),
                        })
                    })
                })
                .collect()
        });
        for result in batch {
            results.push(result?);
        }
    }
    Ok(results)
}

/// The schema files of one release, as extracted from its tag.
pub(super) struct VersionSources {
    pub(super) tag: String,
    pub(super) version: Version,
    pub(super) order: (u32, u32, u32, u32),
    pub(super) schema_hash: u64,
    pub(super) sources: Vec<(std::path::PathBuf, String)>,
}

pub(super) fn extract_version_sources(
    qemu_repo: &Path,
    tag: &str,
    protocol: Protocol,
) -> Result<Option<VersionSources>, RegistryError> {
    let order = parse_version_tag_full(tag)
        .ok_or_else(|| RegistryError::Tag { tag: tag.into() })?;
    let version = (order.0, order.1, order.2);
    let tmpdir = extract_schema_from_tag(qemu_repo, tag)
        .map_err(|source| RegistryError::Extract { tag: tag.into(), source })?;
    let entry = match protocol {
        Protocol::Qmp => find_schema_entry(tmpdir.path()),
        Protocol::Qga => find_qga_schema_entry(tmpdir.path()),
    };
    let schema_entry = match entry {
        Some(entry) => entry,
        None if version < protocol.first_release() => return Ok(None),
        None => {
            return Err(RegistryError::MissingEntry {
                tag: tag.into(),
                protocol: protocol.name(),
            });
        }
    };
    let sources = crate::read_schema_with_version(&schema_entry, Some(version))
        .map_err(|source| RegistryError::Read {
            tag: tag.into(),
            source: tmpdir.label_error(source),
        })?;
    // merge_releases skips a release whose hash equals the previous one's.
    // Identical files lower differently across a change of the predefined
    // types or of the string grammar, so the hash covers both.
    let schema_hash = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        crate::builtins::Builtins::of(version).hash(&mut hasher);
        crate::parsers::common::StringRules::of(version).hash(&mut hasher);
        if protocol == Protocol::Qga {
            hasher.write(b"qga");
        }
        for (path, content) in &sources {
            path.file_name().hash(&mut hasher);
            content.hash(&mut hasher);
        }
        hasher.finish()
    };
    Ok(Some(VersionSources {
        tag: tag.into(),
        version,
        order,
        schema_hash,
        sources: sources
            .into_iter()
            .map(|(path, content)| (tmpdir.label(&path), content))
            .collect(),
    }))
}

pub(super) fn load_versions(
    qemu_repo: &Path,
    tags: &[&str],
    protocol: Protocol,
) -> Result<Vec<VersionResult>, RegistryError> {
    let extracted = parse_versions(tags, |tag| {
        extract_version_sources(qemu_repo, tag, protocol)
    })?;
    lower_versions(tags, extracted.into_iter().flatten().collect())
}

/// Plan the symbols of every release of `sources`, then lower each with
/// them, in the order of `tags`.
pub(super) fn lower_versions(
    tags: &[&str],
    sources: Vec<VersionSources>,
) -> Result<Vec<VersionResult>, RegistryError> {
    let by_tag: HashMap<_, _> =
        sources.iter().map(|source| (source.tag.as_str(), source)).collect();
    let plans = parse_versions(tags, |tag| {
        let Some(source) = by_tag.get(tag) else {
            return Ok(None);
        };
        crate::set_parser_version(source.version);
        plan_version(&source.sources)
            .map(Some)
            .map_err(|source| RegistryError::Schema { tag: tag.into(), source })
    })?;
    let mut symbols = SchemaNames::default();
    let mut used = BTreeSet::new();
    for (plan, predefined) in plans.into_iter().flatten() {
        symbols.merge(plan);
        used.extend(predefined);
    }
    symbols.keep_predefined(&used);
    symbols.finish();
    let results = parse_versions(tags, |tag| {
        let Some(source) = by_tag.get(tag) else {
            return Ok(None);
        };
        crate::set_parser_version(source.version);
        let mut warnings = Vec::new();
        let (enums, structs) = process_version_schema_with_names(
            &source.sources,
            &symbols,
            &used,
            &mut warnings,
        )
        .map_err(|source| RegistryError::Schema { tag: tag.into(), source })?;
        Ok(Some(VersionResult {
            tag: source.tag.clone(),
            version: source.version,
            order: source.order,
            schema_hash: source.schema_hash,
            enums,
            structs,
            warnings: warnings
                .into_iter()
                .map(|kind| Warning { tag: source.tag.clone(), kind })
                .collect(),
        }))
    })?;
    let mut results: Vec<_> = results.into_iter().flatten().collect();
    normalize_member_names(&mut results);
    Ok(results)
}
