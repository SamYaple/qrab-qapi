use super::{
    common::{
        Malformed, QapiString, malformed_type, other_key, qstring, qtag,
        refused, take_keyed_dict,
    },
    parser_version,
    qapi_cond::{QapiCond, take_cond},
    qapi_type_ref::{QapiTypeRef, take_type_ref},
};
use nom::{IResult, Parser, branch::alt, sequence::separated_pair};

/// A named type reference with an optional condition.
/// Used for both union branches and alternate alternatives in the QAPI schema.
#[derive(Debug, Clone, Default)]
pub struct QapiVariant<'i> {
    pub name: QapiString<'i>,
    pub r#type: QapiTypeRef<'i>,
    pub r#if: Option<QapiCond<'i>>,
    /// The keys of its dictionary form, in their order in the source;
    /// `None` for the short form.
    pub keys: Option<Vec<QapiString<'i>>>,
    /// From 2.4, the values that the grammar refused, for the validation:
    /// the type of the short form is its `type`.
    pub malformed: Malformed<'i>,
}

impl<'i> QapiVariant<'i> {
    /// STRING : TYPE-REF
    /// | STRING : { 'type': TYPE-REF, '*if': COND }
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let (rest, variant) = alt((
            separated_pair(qstring, qtag(":"), QapiTypeRef::parse)
                .map(|(name, r#type)| Self { name, r#type, ..Self::default() }),
            Self::dictionary_form,
            malformed_type.map(|(name, malformed)| Self {
                name,
                malformed,
                ..Self::default()
            }),
        ))
        .parse(input)?;
        // From 2.4 the validation refuses an empty name.
        if variant.name.is_empty() && parser_version() < (2, 4, 0) {
            return Err(refused(input));
        }
        Ok((rest, variant))
    }

    fn dictionary_form(input: &'i str) -> IResult<&'i str, Self> {
        // From 2.4 to 3.1 a dictionary is an anonymous struct, which the
        // validation refuses.
        if ((2, 4, 0)..(4, 0, 0)).contains(&parser_version()) {
            return Err(refused(input));
        }
        let (rest, (name, _)) = (qstring, qtag(":")).parse(input)?;
        let mut s = Self { name, ..Self::default() };
        // The validation refuses a dictionary without 'type'.
        let (rest, (_, keys)) = take_keyed_dict(alt((
            take_type_ref.map(|v| s.r#type = v),
            take_cond.map(|v| s.r#if = v),
            other_key(&mut s.malformed),
        )))
        .parse(rest)?;
        s.keys = Some(keys);
        Ok((rest, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_string_type() {
        let (rem, v) = QapiVariant::parse("'branch-name': 'SomeType'").unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "branch-name");
        assert_eq!(v.r#type, QapiTypeRef::Ref("SomeType".into()));
        assert!(v.r#if.is_none());
    }

    #[test]
    fn test_simple_array_type() {
        let (rem, v) = QapiVariant::parse("'items': ['ItemType']").unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "items");
        assert_eq!(v.r#type, QapiTypeRef::ArrayRef("ItemType".into()));
    }

    #[test]
    fn test_complex_with_condition() {
        let input = "'branch-name': { 'type': 'SomeType', 'if': 'CONFIG_X' }";
        let (rem, v) = QapiVariant::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "branch-name");
        assert_eq!(v.r#type, QapiTypeRef::Ref("SomeType".into()));
        assert!(v.r#if.is_some());
    }

    #[test]
    fn test_complex_array_with_condition() {
        let input = "'data': { 'type': ['MyType'], 'if': 'CONFIG_Y' }";
        let (rem, v) = QapiVariant::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "data");
        assert_eq!(v.r#type, QapiTypeRef::ArrayRef("MyType".into()));
        assert!(v.r#if.is_some());
    }

    #[test]
    fn test_whitespace_tolerance() {
        let input = " 'name' : 'Type' ";
        let (_, v) = QapiVariant::parse(input).unwrap();
        assert_eq!(v.name, "name");
        assert_eq!(v.r#type, QapiTypeRef::Ref("Type".into()));
    }

    #[test]
    fn test_missing_name_fails() {
        assert!(QapiVariant::parse("").is_err());
    }

    #[test]
    fn test_missing_type_fails() {
        assert!(QapiVariant::parse("'name':").is_err());
    }

    #[test]
    fn test_invalid_format() {
        assert!(QapiVariant::parse("not_valid").is_err());
    }

    #[test]
    fn test_valid() {
        for input in [
            "'name':'type'",
            "'name':['type']",
            "'name':{'if':'CONFIG_OPTION', 'type': ['sometype']}",
            " 'name' : { 'if' : 'CONFIG_OPTION' , 'type' : 'sometype' }",
        ] {
            assert_eq!(QapiVariant::parse(input).unwrap().0, "", "{input}");
        }
    }
}
