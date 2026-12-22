use super::{
    common::{QapiString, in_releases, nullable, qstring, qtag, take_kv},
    parser_version,
    qapi_header::{QapiHeader, required, take_definition},
    qapi_members::MembersOrRef,
    qapi_variants::QapiVariants,
};
use nom::{IResult, Parser, branch::alt};

#[derive(Debug, Clone, Default)]
pub struct QapiUnion<'i> {
    pub header: QapiHeader<'i>,
    pub data: QapiVariants<'i>,
    pub base: MembersOrRef<'i>,
    /// Named for flat unions; absent for simple unions and legacy alternates.
    pub discriminator: Option<QapiString<'i>>,
    /// An empty discriminator object denoted an untagged alternate.
    pub legacy_alternate: bool,
}

impl<'i> QapiUnion<'i> {
    /// Before 1.6 the generators know only simple unions, and ignore the
    /// `'base'` and `'discriminator'` of later releases. The validation
    /// refuses a simple union from 6.2.
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let mut s = Self::default();
        let mut data = None;
        let own_keys = alt((
            take_kv("data", QapiVariants::parse).map(|v| data = Some(v)),
            in_releases(
                (1, 6, 0)..,
                take_kv("base", nullable(MembersOrRef::parse)),
            )
            .map(|v| s.base = v.unwrap_or_default()),
            in_releases(
                (1, 6, 0)..,
                take_kv("discriminator", nullable(qstring)),
            )
            .map(|v| s.discriminator = v),
            // Historical untagged alternate syntax.
            in_releases(
                (1, 6, 0)..(6, 2, 0),
                take_kv("discriminator", (qtag("{"), qtag("}"))),
            )
            .map(|_| s.legacy_alternate = true),
        ));
        let (rest, header) = take_definition("union", own_keys).parse(input)?;
        s.header = header;
        s.data = required(input, data)?;
        // Before 2.4 an empty discriminator names none: a simple union.
        if parser_version() < (2, 4, 0) {
            s.discriminator = s.discriminator.filter(|name| !name.is_empty());
        }
        Ok((rest, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::set_parser_version;

    #[test]
    fn flat_unions_allow_implicit_empty_payloads_but_require_data() {
        for version in [(2, 1, 0), (6, 2, 0), (11, 1, 3)] {
            set_parser_version(version);
            let prefix = "{ 'union': 'EmptyPayload', 'base': {'kind': 'Kind'}, 'discriminator': 'kind'";
            // From 2.4 the validation refuses a missing 'data'.
            let missing = format!("{prefix} }}");
            assert_eq!(
                QapiUnion::parse(&missing).is_err(),
                version < (2, 4, 0)
            );
            let input = format!("{prefix}, 'data': {{}} }}");
            let (remaining, value) = QapiUnion::parse(&input).unwrap();
            assert!(remaining.is_empty());
            assert!(value.data.is_empty());
        }
    }

    #[test]
    fn empty_discriminator_is_distinct_from_simple_union_and_rejects_nonempty_objects()
     {
        set_parser_version((1, 7, 0));
        let (_, alternate) = QapiUnion::parse(
            "{ 'union': 'Ref', 'discriminator': {}, 'data': {'reference':'str'} }",
        )
        .unwrap();
        assert!(alternate.legacy_alternate);
        let (_, tagged) =
            QapiUnion::parse("{ 'union': 'Ref', 'data': {'reference':'str'} }")
                .unwrap();
        assert!(!tagged.legacy_alternate);
        assert!(
            QapiUnion::parse(
                "{ 'union': 'Ref', 'discriminator': {'ignored'}, 'data': {'reference':'str'} }"
            )
            .is_err()
        );
        // Before 2.4 the lowering checks a legacy alternate's base, from
        // 2.4 the validation.
        let legacy = "{ 'union': 'Ref', 'discriminator': {}, 'base': 'Base', 'data': {'reference':'str'} }";
        assert!(QapiUnion::parse(legacy).unwrap().1.legacy_alternate);
        set_parser_version((2, 4, 0));
        assert!(QapiUnion::parse(legacy).unwrap().1.legacy_alternate);
    }

    #[test]
    fn test_flat_union() {
        set_parser_version((10, 2, 0));
        let input = "{'union':'SOMENAME', 'discriminator': 'testdiscrim', 'base': 'testbase', 'data':{'branchname':'branchtype'}}";
        let (rem, u) = QapiUnion::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(u.header.name, "SOMENAME");
        assert_eq!(u.discriminator, Some("testdiscrim".into()));
    }

    #[test]
    fn a_simple_union_from_6_2_keeps_its_keys_for_the_validation() {
        set_parser_version((10, 2, 0));
        let input = "{ 'union': 'Test', 'data': { 'a': 'TypeA' } }";
        let (_, value) = QapiUnion::parse(input).unwrap();
        assert_eq!(value.header.keys, ["union", "data"]);
    }

    #[test]
    fn test_simple_union_accepted_before_6_2() {
        set_parser_version((2, 0, 0));
        let input = "{ 'union': 'BlockdevAction', 'data': { 'blockdev-snapshot-sync': 'BlockdevSnapshot' } }";
        let (rem, u) = QapiUnion::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(u.header.name, "BlockdevAction");
        assert!(u.discriminator.is_none());
        assert_eq!(u.base, MembersOrRef::Unset);
    }

    #[test]
    fn test_empty_discriminator_from_1_6() {
        set_parser_version((1, 6, 0));
        let input = "{ 'union': 'BlockdevRef', 'discriminator': {}, 'data': { 'definition': 'BlockdevOptions', 'reference': 'str' } }";
        let (rem, u) = QapiUnion::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(u.header.name, "BlockdevRef");
        assert!(u.discriminator.is_none());
        assert!(u.legacy_alternate);
    }

    #[test]
    fn unions_before_1_6_ignore_the_keys_of_later_releases() {
        set_parser_version((1, 5, 0));
        for input in [
            "{ 'union': 'U', 'discriminator': {}, 'data': { 'a': 'str' } }",
            "{ 'union': 'U', 'base': 'B', 'discriminator': 'kind', 'data': { 'a': 'str' } }",
            "{ 'union': 'U', 'data': { 'a': 'str' }, 'if': 'CONFIG_X', 'gen': [ 'any', { } ] }",
        ] {
            let (rem, u) = QapiUnion::parse(input).unwrap();
            assert_eq!(rem, "", "{input}");
            assert!(
                u.discriminator.is_none()
                    && !u.legacy_alternate
                    && u.header.r#if.is_none()
            );
            assert_eq!(u.base, MembersOrRef::Unset);
            assert_eq!(u.data.len(), 1);
        }
        set_parser_version((1, 6, 0));
        let (_, flat) = QapiUnion::parse(
            "{ 'union': 'U', 'base': 'B', 'discriminator': 'kind', 'data': { 'a': 'str' } }",
        )
        .unwrap();
        assert_eq!(flat.discriminator, Some("kind".into()));
        assert_eq!(flat.base, MembersOrRef::Ref("B".into()));
    }

    #[test]
    fn test_flat_union_accepted_before_6_2() {
        set_parser_version((3, 0, 0));
        let input = "{'union': 'TestUnion', 'discriminator': 'type', 'base': 'TestBase', 'data': {'a': 'TypeA'}}";
        let (rem, u) = QapiUnion::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(u.discriminator, Some("type".into()));
    }
}
