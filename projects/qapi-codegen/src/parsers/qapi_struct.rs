use super::{
    common::{QapiString, in_releases, nullable, qstring, take_kv},
    parser_version,
    qapi_header::{QapiHeader, required, take_definition},
    qapi_members::QapiMembers,
};
use nom::{IResult, Parser, branch::alt};

#[derive(Debug, Clone, Default)]
pub struct QapiStruct<'i> {
    pub header: QapiHeader<'i>,
    pub data: QapiMembers<'i>,
    pub base: Option<QapiString<'i>>,
}

impl<'i> QapiStruct<'i> {
    /// Before 2.4 the keyword is `'type'`: those generators ignore an
    /// expression with the later `'struct'`.
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let keyword =
            if parser_version() < (2, 4, 0) { "type" } else { "struct" };
        let (mut data, mut base) = (None, None);
        let own_keys = alt((
            take_kv("data", QapiMembers::parse).map(|v| data = Some(v)),
            in_releases((1, 7, 0).., take_kv("base", nullable(qstring)))
                .map(|v| base = v),
        ));
        let (rest, header) = take_definition(keyword, own_keys).parse(input)?;
        Ok((rest, Self { header, data: required(input, data)?, base }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::set_parser_version;

    const VALID_INPUTS: [&str; 4] = [
        "{'struct':'SOMENAME','data':{'membername':'membertype'}}",
        "{ 'struct': 'SOMENAME', 'data': {'membername':{'if':'CONFIG_OPTION', 'type': ['sometype'], 'features': ['yes']}}}",
        "{'struct': 'SOMENAME', 'data':{'membername':'membertype'}, 'if':{'not':'CONFIG_VALUE'}}",
        "{'struct': 'SOMENAME', 'data':{'membername':'membertype'}, 'base':'SOMETHING'}",
    ];

    #[test]
    fn data_is_required_even_when_empty() {
        for version in [(1, 0, 0), (11, 1, 3)] {
            set_parser_version(version);
            let keyword = if version < (2, 4, 0) { "type" } else { "struct" };
            // From 2.4 the validation refuses a missing 'data'.
            let missing = format!("{{ '{keyword}': 'MissingData' }}");
            assert_eq!(
                QapiStruct::parse(&missing).is_err(),
                version < (2, 4, 0)
            );
            assert_eq!(
                QapiStruct::parse(&format!(
                    "{{ '{keyword}': 'Empty', 'data': {{}} }}"
                ))
                .unwrap()
                .0,
                ""
            );
        }
    }

    #[test]
    fn test_valid() {
        set_parser_version((10, 2, 0));
        for input in VALID_INPUTS {
            let result = QapiStruct::parse(input);
            match result {
                Ok((remaining, _)) => assert_eq!(remaining, ""),
                _ => panic!("Failed to parse: ```\n{input}\n```"),
            }
        }
    }

    #[test]
    fn test_type_keyword_accepted_before_2_4() {
        set_parser_version((2, 0, 0));
        let input = "{ 'type': 'NameInfo', 'data': {'*name': 'str'} }";
        let result = QapiStruct::parse(input);
        match result {
            Ok((remaining, s)) => {
                assert_eq!(remaining, "");
                assert_eq!(s.header.name, "NameInfo");
            }
            Err(e) => panic!("2.0 should accept 'type': {}", e),
        }
    }

    #[test]
    fn test_struct_keyword_defines_no_struct_before_2_4() {
        set_parser_version((2, 3, 0));
        let input = "{ 'struct': 'NameInfo', 'data': {'*name': 'str'} }";
        assert!(QapiStruct::parse(input).is_err());
        let schema = crate::parse_schema(input).unwrap();
        assert!(matches!(schema.0[..], [crate::QapiSchemaToken::Comment(_)]));
    }

    #[test]
    fn test_type_keyword_rejected_from_2_4() {
        set_parser_version((10, 2, 0));
        let input = "{ 'type': 'NameInfo', 'data': {'*name': 'str'} }";
        let result = QapiStruct::parse(input);
        assert!(result.is_err(), "'type' should be rejected from 2.4");
    }
}
