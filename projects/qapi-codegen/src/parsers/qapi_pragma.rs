use super::{
    common::{
        QapiString, in_releases, qbool, qstring, take_dict, take_kv, take_list,
    },
    parser_version,
};
use nom::{IResult, Parser, branch::alt};

/// A `pragma` directive, from QEMU 2.9. Each field is `None` when the
/// directive does not set it.
#[derive(Debug, Clone, Default)]
pub struct QapiPragma<'i> {
    /// `doc-required`: every definition needs a documentation comment.
    pub doc_required: Option<bool>,
    /// `command-name-exceptions` (from 6.0): commands whose names may use `_`.
    pub command_name_exceptions: Option<Vec<QapiString<'i>>>,
    /// `command-returns-exceptions` (from 6.0), `returns-whitelist` before:
    /// commands that may return any type.
    pub command_returns_exceptions: Option<Vec<QapiString<'i>>>,
    /// `documentation-exceptions` (from 9.0): definitions whose members need
    /// no documentation.
    pub documentation_exceptions: Option<Vec<QapiString<'i>>>,
    /// `member-name-exceptions` (from 6.0), `name-case-whitelist` before:
    /// definitions whose member names need not be lowercase.
    pub member_name_exceptions: Option<Vec<QapiString<'i>>>,
}

impl<'i> QapiPragma<'i> {
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let mut pragma = Self::default();
        let names = |key| take_kv(key, take_list(qstring));
        let (returns, members) = if parser_version() < (6, 0, 0) {
            ("returns-whitelist", "name-case-whitelist")
        } else {
            ("command-returns-exceptions", "member-name-exceptions")
        };
        let setting = alt((
            take_kv("doc-required", qbool)
                .map(|v| pragma.doc_required = Some(v)),
            names(returns).map(|v| pragma.command_returns_exceptions = Some(v)),
            names(members).map(|v| pragma.member_name_exceptions = Some(v)),
            in_releases((6, 0, 0).., names("command-name-exceptions"))
                .map(|v| pragma.command_name_exceptions = Some(v)),
            in_releases((9, 0, 0).., names("documentation-exceptions"))
                .map(|v| pragma.documentation_exceptions = Some(v)),
        ));
        // Not `{}`, which has no such key.
        let directive = take_dict(take_kv("pragma", take_dict(setting)))
            .map_opt(|mut directives| directives.pop());
        let (rest, _) = in_releases((2, 9, 0).., directive).parse(input)?;
        Ok((rest, pragma))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::set_parser_version;

    #[test]
    fn empty_pragma_is_valid_but_missing_pragma_is_not() {
        set_parser_version((11, 1, 3));
        assert_eq!(QapiPragma::parse("{ 'pragma': {} }").unwrap().0, "");
        assert!(QapiPragma::parse("{}").is_err());
    }

    #[test]
    fn duplicate_pragma_keys_are_rejected() {
        set_parser_version((11, 1, 3));
        for input in [
            "{ 'pragma': { 'doc-required': true, 'doc-required': false } }",
            "{ 'pragma': {}, 'pragma': {} }",
            "{ 'pragma': { 'member-name-exceptions': [], 'member-name-exceptions': ['X'] } }",
        ] {
            assert!(QapiPragma::parse(input).is_err(), "accepted {input}");
        }
    }

    #[test]
    fn test_valid() {
        set_parser_version((10, 2, 0));
        let input = r#"{ 'pragma': {
            'command-name-exceptions': ['add_client'],
            'command-returns-exceptions': ['human-monitor-command'],
            'documentation-exceptions': ['AbortWrapper'],
            'member-name-exceptions': ['ACPISlotType'] } }"#;
        let (rem, _) = QapiPragma::parse(input).unwrap();
        assert_eq!(rem, "");
    }

    #[test]
    fn test_old_keys_accepted_before_6_0() {
        set_parser_version((3, 0, 0));
        let input = "{ 'pragma': { 'returns-whitelist': ['human-monitor-command'], 'name-case-whitelist': ['ACPISlotType'] } }";
        let (rem, _) = QapiPragma::parse(input).unwrap();
        assert_eq!(rem, "");
    }

    #[test]
    fn test_old_keys_rejected_from_6_0() {
        set_parser_version((10, 2, 0));
        let input = "{ 'pragma': { 'returns-whitelist': ['test'] } }";
        let result = QapiPragma::parse(input);
        assert!(result.is_err(), "Old pragma keys should be rejected from 6.0");
    }

    #[test]
    fn pragma_keys_follow_their_releases() {
        for (version, key, accepted) in [
            ((2, 8, 0), "'doc-required': true", false),
            ((2, 9, 0), "'doc-required': true", true),
            ((5, 2, 0), "'member-name-exceptions': []", false),
            ((5, 2, 0), "'name-case-whitelist': []", true),
            ((6, 0, 0), "'member-name-exceptions': []", true),
            ((8, 2, 0), "'documentation-exceptions': []", false),
            ((9, 0, 0), "'documentation-exceptions': []", true),
        ] {
            set_parser_version(version);
            let input = format!("{{ 'pragma': {{ {key} }} }}");
            assert_eq!(
                QapiPragma::parse(&input).is_ok(),
                accepted,
                "{version:?} {key}"
            );
        }
        set_parser_version((9, 0, 0));
        let (_, pragma) = QapiPragma::parse(
            "{ 'pragma': { 'doc-required': true, 'documentation-exceptions': ['A'] } }",
        )
        .unwrap();
        assert_eq!(pragma.doc_required, Some(true));
        assert_eq!(pragma.documentation_exceptions, Some(vec!["A".into()]));
    }

    #[test]
    fn test_doc_required() {
        set_parser_version((10, 2, 0));
        let input = "{ 'pragma': { 'doc-required': true } }";
        let (rem, _) = QapiPragma::parse(input).unwrap();
        assert_eq!(rem, "");
    }
}
