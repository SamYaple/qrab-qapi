//! Resolve QEMU's implicit `ElementList` names to ordinary array references.
use crate::{
    MembersOrRef, QapiMember, QapiSchema, QapiSchemaToken, QapiString,
    QapiTypeRef, QapiVariant,
    unified::{
        SchemaContext, SchemaErrorKind, SchemaResult, definition, require,
    },
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Call `visitor` on the types of a definition's members or arguments, of its
/// branches and of its return value, in that order. A failure names the part.
/// None of them is an anonymous struct, which only releases before 4.0 have.
fn visit<'a>(
    token: &mut QapiSchemaToken<'a>,
    mut visitor: impl FnMut(&mut QapiTypeRef<'a>) -> SchemaResult,
) -> SchemaResult {
    let mut data = None;
    let mut members: &mut [QapiMember<'a>] = &mut [];
    let mut branches: &mut [QapiVariant<'a>] = &mut [];
    let mut returns = None;
    match token {
        QapiSchemaToken::Struct(value) => members = &mut value.data.0,
        QapiSchemaToken::Union(value) => {
            data = Some(&mut value.base);
            branches = &mut value.data.0;
        }
        QapiSchemaToken::Alternate(value) => branches = &mut value.data.0,
        QapiSchemaToken::Command(value) => {
            data = value.data.as_mut();
            returns = value.returns.as_mut();
        }
        QapiSchemaToken::Event(value) => data = value.data.as_mut(),
        _ => {}
    }
    if let Some(MembersOrRef::Members(fields)) = data {
        members = &mut fields.0;
    }
    for member in members {
        visitor(&mut member.r#type)
            .within(|| format!("member '{}'", member.name))?;
    }
    for branch in branches {
        visitor(&mut branch.r#type)
            .within(|| format!("branch '{}'", branch.name))?;
    }
    if let Some(returns) = returns {
        visitor(returns).within(|| "return type".into())?;
    }
    Ok(())
}

/// Resolve references to the `ElementList` names of arrays, which QEMU
/// accepts from 4.2: before, every array is spelled `[Element]`. The arrays of
/// the builtin types are predefined; another type's exists only where the
/// release spells it `[Element]` somewhere.
pub(crate) fn normalize<'a>(
    schemas: &mut [(&Path, QapiSchema<'a>)],
    sources: &[(PathBuf, String)],
) -> SchemaResult {
    if crate::parser_version() < (4, 2, 0) {
        return Ok(());
    }
    let mut aliases = HashMap::new();
    for element in crate::builtins::Builtins::current().types() {
        aliases.insert(format!("{element}List"), QapiString::Borrowed(element));
    }
    for token in schemas.iter_mut().flat_map(|(_, schema)| &mut schema.0) {
        visit(token, |value| {
            if let QapiTypeRef::ArrayRef(element) = value {
                aliases
                    .entry(format!("{element}List"))
                    .or_insert_with(|| element.clone());
            }
            Ok(())
        })?;
    }
    let resolve = |value: &mut QapiTypeRef<'a>| -> SchemaResult {
        let (name, array) = match &*value {
            QapiTypeRef::Ref(name) => (name.as_ref(), false),
            QapiTypeRef::ArrayRef(name) => (name.as_ref(), true),
            _ => return Ok(()),
        };
        if let Some(element) = aliases.get(name) {
            require(!array && !aliases.contains_key(element.as_ref()), || {
                SchemaErrorKind::NestedArray { name: name.to_owned() }
            })?;
            *value = QapiTypeRef::ArrayRef(element.clone());
        }
        Ok(())
    };
    for ((path, schema), (_, content)) in schemas.iter_mut().zip(sources) {
        for token in &mut schema.0 {
            visit(token, resolve)
                .in_definition(|| definition(token))
                .in_file(path)
                .at(|| crate::locate(content, token.definition_text()?))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members(
        version: (u32, u32, u32),
        text: &str,
    ) -> SchemaResult<Vec<(String, String)>> {
        crate::set_parser_version(version);
        let sources = [(PathBuf::from("a.json"), text.to_owned())];
        let mut schemas = vec![(
            Path::new("a.json"),
            crate::parse_schema(&sources[0].1).unwrap(),
        )];
        normalize(&mut schemas, &sources)?;
        let mut members = Vec::new();
        for token in &schemas[0].1.0 {
            if let QapiSchemaToken::Struct(value) = token {
                for field in &value.data.0 {
                    let shape = match &field.r#type {
                        QapiTypeRef::Ref(name) => name.to_string(),
                        QapiTypeRef::ArrayRef(name) => format!("[{name}]"),
                        _ => String::new(),
                    };
                    members.push((field.name.to_string(), shape));
                }
            }
        }
        Ok(members)
    }

    const LISTS: &str = "{'struct':'Item','data':{}}
        {'struct':'Holder','data':{'ints':'intList','nulls':'nullList','items':'ItemList',
         'direct':['Item']}}";

    #[test]
    fn element_list_names_are_arrays_from_4_2() {
        let shapes = |version| {
            members(version, LISTS)
                .unwrap()
                .into_iter()
                .map(|(_, shape)| shape)
                .collect::<Vec<_>>()
        };
        assert_eq!(shapes((4, 2, 0)), ["[int]", "[null]", "[Item]", "[Item]"]);
        assert_eq!(
            shapes((4, 1, 0)),
            ["intList", "nullList", "ItemList", "[Item]"]
        );
        let undeclared =
            members((4, 2, 0), "{'struct':'Holder','data':{'a':'ItemList'}}");
        assert_eq!(undeclared.unwrap(), [("a".into(), "ItemList".into())]);
    }

    #[test]
    fn arrays_of_arrays_are_refused() {
        for text in [
            "{'struct':'Holder','data':{'values':['intList']}}",
            "\n  {'struct':'Holder','data':{'direct':['intList'],'alias':'intListList'}}",
        ] {
            let error = members((4, 2, 0), text).unwrap_err();
            assert!(
                matches!(error.kind(), SchemaErrorKind::NestedArray { .. }),
                "{error}"
            );
            assert_eq!(error.file(), Some(Path::new("a.json")));
            assert_eq!(error.definition(), Some("struct 'Holder'"));
            let (line, column) =
                if text.starts_with('\n') { (2, 3) } else { (1, 1) };
            assert_eq!(
                (error.line(), error.column()),
                (Some(line), Some(column))
            );
        }
    }
}
