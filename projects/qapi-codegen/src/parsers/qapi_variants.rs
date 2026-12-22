use super::{common::take_dict, qapi_variant::QapiVariant, vec_newtype};
use nom::{IResult, Parser};

/// The branches of a union, or the alternatives of an alternate.
#[derive(Debug, Clone, Default)]
pub struct QapiVariants<'i>(pub Vec<QapiVariant<'i>>);
impl<'i> QapiVariants<'i> {
    /// BRANCHES = { BRANCH, ... }
    /// ALTERNATIVES = { ALTERNATIVE, ... }
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        take_dict(QapiVariant::parse).map(Self).parse(input)
    }
}
vec_newtype!(QapiVariants, QapiVariant<'i>);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::qapi_type_ref::QapiTypeRef;

    #[test]
    fn test_no_variants() {
        let (rem, v) = QapiVariants::parse("{}").unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.len(), 0);
    }

    #[test]
    fn test_single_branch() {
        let (rem, b) = QapiVariants::parse("{ 'variant-a': 'TypeA' }").unwrap();
        assert_eq!(rem, "");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].name, "variant-a");
        assert_eq!(b[0].r#type, QapiTypeRef::Ref("TypeA".into()));
    }

    #[test]
    fn test_multiple_branches() {
        let input = "{ 'a': 'TypeA', 'b': ['TypeB'], 'c': 'TypeC' }";
        let (rem, b) = QapiVariants::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(b.len(), 3);
        assert_eq!(b[1].r#type, QapiTypeRef::ArrayRef("TypeB".into()));
    }

    #[test]
    fn test_branch_with_condition() {
        let input = "{ 'x': { 'type': 'TypeX', 'if': 'CONFIG_X' } }";
        let (rem, b) = QapiVariants::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(b.len(), 1);
        assert!(b[0].r#if.is_some());
    }

    #[test]
    fn test_single_alternative() {
        let (rem, a) = QapiVariants::parse("{ 'str-val': 'str' }").unwrap();
        assert_eq!(rem, "");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "str-val");
        assert_eq!(a[0].r#type, QapiTypeRef::Ref("str".into()));
    }

    #[test]
    fn test_multiple_alternatives() {
        let input =
            "{ 'str-val': 'str', 'int-val': 'int', 'array-val': ['bool'] }";
        let (rem, a) = QapiVariants::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(a.len(), 3);
        assert_eq!(a[2].r#type, QapiTypeRef::ArrayRef("bool".into()));
    }

    #[test]
    fn test_alternative_with_condition() {
        let input = "{ 'data': { 'type': 'str', 'if': 'CONFIG_X' } }";
        let (rem, a) = QapiVariants::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(a.len(), 1);
        assert!(a[0].r#if.is_some());
    }

    #[test]
    fn test_invalid_input() {
        assert!(QapiVariants::parse("not_valid").is_err());
    }
}
