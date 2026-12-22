use super::{
    common::{QapiString, in_releases, nullable, qstring, take_kv, take_list},
    qapi_enum_value::QapiEnumValue,
    qapi_header::{QapiHeader, required, take_definition},
};
use nom::{IResult, Parser, branch::alt};

#[derive(Debug, Clone, Default)]
pub struct QapiEnum<'i> {
    pub header: QapiHeader<'i>,
    pub data: Vec<QapiEnumValue<'i>>,
    pub prefix: Option<QapiString<'i>>,
}

impl<'i> QapiEnum<'i> {
    /// ENUM = { 'enum': STRING,
    ///          'data': [ ENUM-VALUE, ... ],
    ///          '*prefix': STRING,
    ///          '*if': COND,
    ///          '*features': FEATURES }
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let (mut data, mut prefix) = (None, None);
        let own_keys = alt((
            take_kv("data", take_list(QapiEnumValue::parse))
                .map(|v| data = Some(v)),
            in_releases((2, 4, 0).., take_kv("prefix", nullable(qstring)))
                .map(|v| prefix = v),
        ));
        let (rest, header) = take_definition("enum", own_keys).parse(input)?;
        Ok((rest, Self { header, data: required(input, data)?, prefix }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_INPUTS: [&str; 1] = [
        "{ 'enum': 'Qcow2CompressionType', 'data': [ 'zlib', { 'name': 'zstd', 'if': 'CONFIG_ZSTD' } ] }",
    ];

    #[test]
    fn empty_enum_retains_required_data_key() {
        let (remaining, value) =
            QapiEnum::parse("{ 'enum': 'Empty', 'data': [] }").unwrap();
        assert!(remaining.is_empty());
        assert!(value.data.is_empty());
        // From 2.4 the validation refuses a missing 'data'.
        let (_, value) =
            QapiEnum::parse("{ 'enum': 'MissingData', 'other': [] }").unwrap();
        assert_eq!(value.header.keys, ["enum", "other"]);
        crate::set_parser_version((2, 3, 0));
        assert!(QapiEnum::parse("{ 'enum': 'MissingData' }").is_err());
        crate::set_parser_version((11, 1, 3));
    }

    #[test]
    fn test_valid() {
        for input in VALID_INPUTS {
            let result = QapiEnum::parse(input);
            match result {
                Ok((remaining, _)) => {
                    assert_eq!(remaining, "");
                }
                _ => panic!("Failed to parse: ```\n{input}\n```"),
            }
        }
    }
}
