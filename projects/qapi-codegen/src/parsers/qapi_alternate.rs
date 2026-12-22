use super::{
    common::{in_releases, take_kv},
    qapi_header::{QapiHeader, take_definition},
    qapi_variants::QapiVariants,
};
use nom::{IResult, Parser};

#[derive(Debug, Clone, Default)]
pub struct QapiAlternate<'i> {
    pub header: QapiHeader<'i>,
    pub data: QapiVariants<'i>,
}

impl<'i> QapiAlternate<'i> {
    /// ALTERNATE = { 'alternate': STRING,
    ///               'data': ALTERNATIVES,
    ///               '*if': COND,
    ///               '*features': FEATURES }
    ///
    /// From 2.4: the generators of earlier releases skip it.
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let mut data = QapiVariants::default();
        let own_keys = take_kv("data", QapiVariants::parse).map(|v| data = v);
        let (rest, header) =
            in_releases((2, 4, 0).., take_definition("alternate", own_keys))
                .parse(input)?;
        Ok((rest, Self { header, data }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_INPUTS: [&str; 5] = [
        "{'alternate':'SOMENAME','data':{'membername':'membertype'}}",
        "{ 'alternate': 'SOMENAME', 'data': {'membername':{'if':'CONFIG_OPTION', 'type': ['sometype']}}, 'features': ['yes']}",
        "{'alternate': 'SOMENAME', 'data':{'membername':'membertype'}, 'if':{'not':'CONFIG_VALUE'}}",
        "{'alternate': 'SOMENAME', 'data':{'membername':'membertype'}}",
        "{'alternate': 'SOMENAME', 'data':{'membername':{'type':'membertype'}}}",
    ];

    #[test]
    fn test_valid() {
        for input in VALID_INPUTS {
            let result = QapiAlternate::parse(input);
            match result {
                Ok((remaining, _)) => {
                    assert_eq!(remaining, "");
                }
                _ => panic!("Failed to parse: ```\n{input}\n```"),
            }
        }
    }
}
