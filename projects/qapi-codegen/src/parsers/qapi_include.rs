use super::common::{
    QapiString, expression_text, in_releases, qstring, qtag, take_kv,
};
use nom::{IResult, Parser, sequence::delimited};

/// An include directive.
#[derive(Debug, Clone)]
pub struct QapiInclude<'i> {
    /// The file it names, relative to its own.
    pub file: QapiString<'i>,
    /// The directive in its schema file, from `{` to `}`.
    pub text: &'i str,
}

impl<'i> QapiInclude<'i> {
    /// INCLUDE = { 'include': STRING }, from 2.1: earlier releases skip it.
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let directive =
            delimited(qtag("{"), take_kv("include", qstring), qtag("}"));
        let (rest, file) = in_releases((2, 1, 0).., directive).parse(input)?;
        Ok((rest, Self { file, text: expression_text(input, rest) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_INPUTS: [&str; 3] = [
        "{'include':'path/to/file.json'}",
        "{ 'include' : '../file.json' }",
        r#"{ # comment
            'include' : # comment
            '../file.json' # comemnt
        }"#,
    ];

    #[test]
    fn test_valid() {
        for input in VALID_INPUTS {
            let result = QapiInclude::parse(input);
            match result {
                Ok((remaining, _)) => {
                    assert_eq!(remaining, "");
                }
                _ => panic!("Failed to parse: ```\n{input}\n```"),
            }
        }
    }
}
