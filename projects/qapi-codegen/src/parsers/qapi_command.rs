use super::{
    common::{in_releases, nullable, qbool, qstring, take_kv},
    qapi_header::{QapiHeader, take_definition},
    qapi_members::MembersOrRef,
    qapi_type_ref::QapiTypeRef,
};
use nom::{IResult, Parser, branch::alt};

#[derive(Debug, Clone, Default)]
pub struct QapiCommand<'i> {
    pub header: QapiHeader<'i>,
    pub data: Option<MembersOrRef<'i>>,
    pub boxed: Option<bool>,
    pub returns: Option<QapiTypeRef<'i>>,
    pub success_response: Option<bool>,
    pub r#gen: Option<bool>,
    pub allow_oob: Option<bool>,
    pub allow_preconfig: Option<bool>,
    pub coroutine: Option<bool>,
}

impl<'i> QapiCommand<'i> {
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let mut s = Self::default();
        // Before 2.4 a flag is a string, such as `'gen': 'no'`.
        let flag = |input: &'i str| {
            let text = in_releases(..(2, 4, 0), qstring);
            alt((qbool, text.map(|text| !matches!(&*text, "no" | "false"))))
                .parse(input)
        };
        let own_keys = alt((
            take_kv("data", nullable(MembersOrRef::parse)).map(|v| s.data = v),
            take_kv("returns", nullable(QapiTypeRef::parse))
                .map(|v| s.returns = v),
            in_releases((1, 1, 0).., take_kv("success-response", flag))
                .map(|v| s.success_response = Some(v)),
            in_releases((1, 1, 0).., take_kv("gen", flag))
                .map(|v| s.r#gen = Some(v)),
            in_releases((2, 4, 0).., take_kv("boxed", qbool))
                .map(|v| s.boxed = Some(v)),
            in_releases((2, 4, 0).., take_kv("allow-oob", qbool))
                .map(|v| s.allow_oob = Some(v)),
            in_releases((2, 4, 0).., take_kv("allow-preconfig", qbool))
                .map(|v| s.allow_preconfig = Some(v)),
            in_releases((2, 4, 0).., take_kv("coroutine", qbool))
                .map(|v| s.coroutine = Some(v)),
        ));
        let (rest, header) =
            take_definition("command", own_keys).parse(input)?;
        s.header = header;
        Ok((rest, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::set_parser_version;

    #[test]
    fn test_valid() {
        set_parser_version((10, 2, 0));
        let input = r#"{ 'command': 'block-set-write-threshold',
  'data': { 'node-name': 'str', 'write-threshold': 'uint64' },
  'allow-preconfig': true }"#;
        let (rem, cmd) = QapiCommand::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(cmd.header.name, "block-set-write-threshold");
    }

    #[test]
    fn test_gen_string_accepted_before_2_4() {
        set_parser_version((1, 1, 0));
        let input =
            "{ 'command': 'query-name', 'returns': 'NameInfo', 'gen': 'no' }";
        let (rem, cmd) = QapiCommand::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(cmd.header.name, "query-name");
        assert_eq!(cmd.r#gen, Some(false));
    }

    #[test]
    fn test_gen_string_rejected_from_2_4() {
        set_parser_version((10, 2, 0));
        let input = "{ 'command': 'test', 'gen': 'no' }";
        // Kept for the validation, which refuses the flag's value.
        let (_, command) = QapiCommand::parse(input).unwrap();
        assert_eq!(command.r#gen, None);
        assert_eq!(command.header.malformed[0].0, "gen");
        set_parser_version((2, 3, 0));
        assert_eq!(QapiCommand::parse(input).unwrap().1.r#gen, Some(false));
    }

    #[test]
    fn test_gen_bool_accepted_from_2_4() {
        set_parser_version((10, 2, 0));
        let input = "{ 'command': 'test', 'gen': false }";
        let (rem, cmd) = QapiCommand::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(cmd.r#gen, Some(false));
    }
}
