use super::{
    common::{in_releases, nullable, qbool, take_kv},
    qapi_header::{QapiHeader, take_definition},
    qapi_members::MembersOrRef,
};
use nom::{IResult, Parser, branch::alt};

#[derive(Debug, Clone, Default)]
pub struct QapiEvent<'i> {
    pub header: QapiHeader<'i>,
    pub data: Option<MembersOrRef<'i>>,
    pub boxed: Option<bool>,
}

impl<'i> QapiEvent<'i> {
    /// EVENT = { 'event': STRING,
    ///           (
    ///           '*data': ( MEMBERS | STRING ),
    ///           |
    ///           'data': STRING,
    ///           'boxed': true,
    ///           )
    ///           '*if': COND,
    ///           '*features': FEATURES }
    ///
    /// The generators of releases before 2.1 have no events and skip them.
    /// The validation refuses a boxed event without a type.
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let (mut data, mut boxed) = (None, None);
        let own_keys = alt((
            take_kv("data", nullable(MembersOrRef::parse)).map(|v| data = v),
            in_releases((2, 4, 0).., take_kv("boxed", qbool))
                .map(|v| boxed = Some(v)),
        ));
        let (rest, header) =
            in_releases((2, 1, 0).., take_definition("event", own_keys))
                .parse(input)?;
        Ok((rest, Self { header, data, boxed }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_INPUTS: [&str; 1] = [r#"{ 'event': 'BLOCK_IMAGE_CORRUPTED',
  'data': { 'device'     : 'str',
            '*node-name' : 'str',
            'msg'        : 'str',
            '*offset'    : 'int',
            '*size'      : 'int',
            'fatal'      : 'bool' } }"#];

    #[test]
    fn test_valid() {
        for input in VALID_INPUTS {
            let result = QapiEvent::parse(input);
            match result {
                Ok((remaining, _)) => {
                    assert_eq!(remaining, "");
                }
                _ => panic!("Failed to parse: ```\n{input}\n```"),
            }
        }
    }
}
