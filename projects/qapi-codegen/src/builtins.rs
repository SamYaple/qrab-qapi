//! QAPI definitions supplied implicitly by QEMU rather than schema files.
use crate::{
    MembersOrRef, QapiEnum, QapiEnumValue, QapiHeader, QapiMembers, QapiSchema,
    QapiSchemaToken, QapiStruct, QapiTypeRef, QapiVariant,
    schema_validation::Json,
    unified::{
        SchemaContext, SchemaError, SchemaErrorKind, SchemaResult, Version,
    },
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The definitions that QEMU predefines from 2.6, in every release.
pub(crate) const PREDEFINED: [&str; 2] = ["QType", "q_empty"];

/// The types that QEMU's generator predefines, which changed in four
/// releases: `builtin_types` and `_def_predefineds` in its `scripts/qapi.py`,
/// later in `scripts/qapi/schema.py`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Builtins {
    /// Before 2.4, which checks no names: the scalar types, and `visitor`,
    /// `dict` and `**` for untyped values.
    Untyped,
    /// 2.4: the scalar types, and `**`, the untyped value of a command whose
    /// code QEMU does not generate.
    Scalars,
    /// 2.5: `any` replaces `**`.
    Any,
    /// 2.6 to 2.9: also the enum `QType`, with distinct `qint` and `qfloat`
    /// numbers, and the empty struct `q_empty`.
    QType,
    /// From 2.10: also `null`, and `QType` has one `qnum` for all numbers.
    Null,
}

/// A builtin type of QAPI, and what stands for it in the generated code.
pub(crate) struct Builtin {
    name: &'static str,
    /// Its Rust type.
    pub rust_type: &'static str,
    /// Its variant of `Prim` in the generated metadata.
    pub prim: &'static str,
    /// The JSON type of its values, as QEMU told numbers apart until 2.9;
    /// `None` where they can be of any.
    pub json: Option<Json>,
    /// The first era that has it, and the first that no longer does.
    since: Builtins,
    until: Option<Builtins>,
}

/// What the types of untyped values have in common.
const UNTYPED: Builtin = Builtin::new("", "serde_json::Value", "Any", None);

/// The builtin types, each with its Rust type, its `Prim` and its JSON type.
const BUILTINS: &[Builtin] = &[
    Builtin::new("str", "String", "Str", Some(Json::String)),
    Builtin::new("number", "f64", "F64", Some(Json::Float)),
    Builtin::new("int", "i64", "I64", Some(Json::Integer)),
    Builtin::new("int8", "i8", "I8", Some(Json::Integer)),
    Builtin::new("int16", "i16", "I16", Some(Json::Integer)),
    Builtin::new("int32", "i32", "I32", Some(Json::Integer)),
    Builtin::new("int64", "i64", "I64", Some(Json::Integer)),
    Builtin::new("uint8", "u8", "U8", Some(Json::Integer)),
    Builtin::new("uint16", "u16", "U16", Some(Json::Integer)),
    Builtin::new("uint32", "u32", "U32", Some(Json::Integer)),
    Builtin::new("uint64", "u64", "U64", Some(Json::Integer)),
    Builtin::new("size", "u64", "U64", Some(Json::Integer)),
    Builtin::new("bool", "bool", "Bool", Some(Json::Bool)),
    // The untyped values of schemas before QEMU 2.5. They are lowercase;
    // `Visitor` and `Dict` may be types that a schema defines.
    Builtin { name: "visitor", until: Some(Builtins::Scalars), ..UNTYPED },
    Builtin { name: "dict", until: Some(Builtins::Scalars), ..UNTYPED },
    Builtin { name: "**", until: Some(Builtins::Any), ..UNTYPED },
    Builtin { name: "any", since: Builtins::Any, ..UNTYPED },
    Builtin {
        since: Builtins::Null,
        ..Builtin::new("null", "()", "Null", Some(Json::Null))
    },
];

impl Builtin {
    /// A type that every era has.
    const fn new(
        name: &'static str,
        rust_type: &'static str,
        prim: &'static str,
        json: Option<Json>,
    ) -> Self {
        let (since, until) = (Builtins::Untyped, None);
        Self { name, rust_type, prim, json, since, until }
    }

    /// The builtin type that some era calls `name`.
    pub(crate) fn named(name: &str) -> Option<&'static Self> {
        BUILTINS.iter().find(|builtin| builtin.name == name)
    }
}

impl Builtins {
    pub(crate) fn of(version: Version) -> Self {
        if version < (2, 4, 0) {
            Self::Untyped
        } else if version < (2, 5, 0) {
            Self::Scalars
        } else if version < (2, 6, 0) {
            Self::Any
        } else if version < (2, 10, 0) {
            Self::QType
        } else {
            Self::Null
        }
    }

    /// The era of the release being lowered.
    pub(crate) fn current() -> Self {
        Self::of(crate::parser_version())
    }

    /// The names of the builtin types of this era.
    pub(crate) fn types(self) -> impl Iterator<Item = &'static str> {
        BUILTINS
            .iter()
            .filter(move |builtin| {
                builtin.since <= self
                    && builtin.until.is_none_or(|until| self < until)
            })
            .map(|builtin| builtin.name)
    }

    /// Whether `name` is a builtin type of this era.
    pub(crate) fn defines(self, name: &str) -> bool {
        self.types().any(|builtin| builtin == name)
    }

    /// Whether no definition may take `name`: a builtin type, or `QType`.
    /// QEMU checks no names before 2.4, but there too a definition of a
    /// builtin's name could not be told apart from the builtin.
    pub(crate) fn reserves(self, name: &str) -> bool {
        self.defines(name) || self >= Self::QType && name == "QType"
    }

    /// The definitions of `names` that QEMU makes in every release of this
    /// era.
    fn predefined(
        self,
        names: &BTreeSet<&str>,
    ) -> Vec<QapiSchemaToken<'static>> {
        if self < Self::QType {
            return Vec::new();
        }
        let values: &[&'static str] = if self == Self::QType {
            &[
                "none", "qnull", "qint", "qstring", "qdict", "qlist", "qfloat",
                "qbool",
            ]
        } else {
            &["none", "qnull", "qnum", "qstring", "qdict", "qlist", "qbool"]
        };
        let tokens = [
            QapiSchemaToken::Enum(QapiEnum {
                header: QapiHeader::named("QType"),
                prefix: Some("QTYPE".into()),
                data: values
                    .iter()
                    .map(|&name| QapiEnumValue {
                        name: name.into(),
                        ..Default::default()
                    })
                    .collect(),
            }),
            QapiSchemaToken::Struct(QapiStruct {
                header: QapiHeader::named("q_empty"),
                ..Default::default()
            }),
        ];
        tokens
            .into_iter()
            .filter(|token| {
                token.definition_name().is_some_and(|name| names.contains(name))
            })
            .collect()
    }
}

/// The names of the types that a definition refers to in its members or
/// arguments, its branches and its return type, in that order. The members of
/// an anonymous struct take its place, and a base is not among them.
pub(crate) fn references<'t>(token: &'t QapiSchemaToken<'_>) -> Vec<&'t str> {
    fn of_type<'t>(value: &'t QapiTypeRef<'_>) -> Vec<&'t str> {
        match value {
            QapiTypeRef::Ref(name) | QapiTypeRef::ArrayRef(name) => vec![name],
            QapiTypeRef::InlineStruct(fields) => of_members(fields),
            QapiTypeRef::Unset => Vec::new(),
        }
    }
    fn of_members<'t>(fields: &'t QapiMembers<'_>) -> Vec<&'t str> {
        fields.0.iter().flat_map(|field| of_type(&field.r#type)).collect()
    }
    fn of_arguments<'t>(data: Option<&'t MembersOrRef<'_>>) -> Vec<&'t str> {
        match data {
            // An empty name counts as none.
            Some(MembersOrRef::Ref(name)) if !name.is_empty() => vec![name],
            Some(MembersOrRef::Members(fields)) => of_members(fields),
            _ => Vec::new(),
        }
    }
    fn of_branches<'t>(
        branches: &'t [QapiVariant<'_>],
    ) -> impl Iterator<Item = &'t str> {
        branches.iter().flat_map(|branch| of_type(&branch.r#type))
    }

    match token {
        QapiSchemaToken::Struct(value) => of_members(&value.data),
        QapiSchemaToken::Union(value) => {
            let mut names = match &value.base {
                MembersOrRef::Members(fields) => of_members(fields),
                _ => Vec::new(),
            };
            names.extend(of_branches(&value.data.0));
            names
        }
        QapiSchemaToken::Alternate(value) => {
            of_branches(&value.data.0).collect()
        }
        QapiSchemaToken::Command(value) => {
            let mut names = of_arguments(value.data.as_ref());
            names.extend(value.returns.iter().flat_map(of_type));
            names
        }
        QapiSchemaToken::Event(value) => of_arguments(value.data.as_ref()),
        _ => Vec::new(),
    }
}

/// The [`PREDEFINED`] definitions that the schemas refer to.
pub(crate) fn used_predefined(
    schemas: &[(&Path, QapiSchema<'_>)],
) -> BTreeSet<&'static str> {
    let mut names = BTreeSet::new();
    for token in schemas.iter().flat_map(|(_, schema)| &schema.0) {
        let base = match token {
            QapiSchemaToken::Struct(value) => value.base.as_deref(),
            QapiSchemaToken::Union(value) => match &value.base {
                MembersOrRef::Ref(base) => Some(base.as_ref()),
                _ => None,
            },
            _ => None,
        };
        names.extend(references(token).into_iter().chain(base));
    }
    PREDEFINED.into_iter().filter(|name| names.contains(name)).collect()
}

/// Parse a release's schema files and add the predefined definitions of
/// `predefined` that the release's generator makes. A selection of releases
/// defines a predefined type in every release of its era once one release
/// uses it, as QEMU does, rather than only in the releases that use it. The
/// validation checks the definitions' names.
pub(crate) fn parse_sources<'s>(
    sources: &'s [(PathBuf, String)],
    predefined: &BTreeSet<&str>,
) -> SchemaResult<Vec<(&'s Path, QapiSchema<'s>)>> {
    let mut schemas = sources
        .iter()
        .map(|(path, content)| {
            let schema = crate::parse_schema(content)
                .map_err(|error| {
                    let position = (error.line, error.column);
                    SchemaError::from(SchemaErrorKind::Parse(error))
                        .at(Some(position))
                })
                .in_file(path)?;
            Ok((path.as_path(), schema))
        })
        .collect::<SchemaResult<Vec<_>>>()?;
    crate::schema_docs::resolve_legacy(&mut schemas);
    crate::arrays::normalize(&mut schemas, sources)?;
    let predefined = Builtins::current().predefined(predefined);
    if !predefined.is_empty() {
        schemas.push((
            Path::new("<predefined QAPI types>"),
            QapiSchema(predefined),
        ));
    }
    Ok(schemas)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builtin_types_follow_each_era() {
        for (version, builtins) in [
            ((2, 3, 0), &["visitor", "dict", "**"][..]),
            ((2, 4, 0), &["size", "**"]),
            ((2, 5, 0), &["any"]),
            ((2, 10, 0), &["any", "null"]),
        ] {
            let era = Builtins::of(version);
            for builtin in builtins {
                assert!(era.defines(builtin), "{version:?} {builtin}");
            }
        }
        for (version, other) in [
            ((2, 4, 0), "dict"),
            ((2, 4, 0), "any"),
            ((2, 5, 0), "**"),
            ((2, 9, 0), "null"),
        ] {
            assert!(
                !Builtins::of(version).defines(other),
                "{version:?} {other}"
            );
        }
    }

    #[test]
    fn qtype_and_the_empty_struct_are_predefined_from_2_6() {
        let predefined = |version| -> (Vec<String>, Vec<String>) {
            crate::set_parser_version(version);
            let schemas = parse_sources(&[], &PREDEFINED.into()).unwrap();
            let tokens: Vec<_> =
                schemas.iter().flat_map(|(_, schema)| &schema.0).collect();
            let names = tokens
                .iter()
                .filter_map(|token| token.definition_name().map(str::to_owned))
                .collect();
            let values = tokens
                .iter()
                .find_map(|token| match token {
                    QapiSchemaToken::Enum(value)
                        if value.header.name == "QType" =>
                    {
                        Some(
                            value
                                .data
                                .iter()
                                .map(|v| v.name.to_string())
                                .collect(),
                        )
                    }
                    _ => None,
                })
                .unwrap_or_default();
            (names, values)
        };
        assert_eq!(predefined((2, 5, 0)), (vec![], vec![]));
        let (names, values) = predefined((2, 6, 0));
        assert_eq!(names, ["QType", "q_empty"]);
        assert_eq!(
            values,
            [
                "none", "qnull", "qint", "qstring", "qdict", "qlist", "qfloat",
                "qbool"
            ]
        );
        let (names, values) = predefined((2, 10, 0));
        assert_eq!(names, ["QType", "q_empty"]);
        assert_eq!(
            values,
            ["none", "qnull", "qnum", "qstring", "qdict", "qlist", "qbool"]
        );
    }
}
