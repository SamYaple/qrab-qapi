use super::{
    common::{
        Malformed, QapiString, malformed_type, other_key, qstring, qtag,
        refused, take_keyed_dict,
    },
    parser_version,
    qapi_cond::{QapiCond, take_cond},
    qapi_features::{QapiFeatures, take_features},
    qapi_type_ref::{QapiTypeRef, take_type_ref},
};
use nom::{IResult, Parser, branch::alt, sequence::separated_pair};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QapiMember<'i> {
    pub name: QapiString<'i>,
    pub optional: bool,
    pub r#type: QapiTypeRef<'i>,
    pub r#if: Option<QapiCond<'i>>,
    pub features: Option<QapiFeatures<'i>>,
    /// The keys of its dictionary form, in their order in the source;
    /// `None` for the short form.
    pub keys: Option<Vec<QapiString<'i>>>,
    /// From 2.4, the values that the grammar refused, for the validation:
    /// the type of the short form is its `type`.
    pub malformed: Malformed<'i>,
}

impl<'i> QapiMember<'i> {
    /// MEMBER = STRING : TYPE-REF
    ///        | STRING : { 'type': TYPE-REF,
    ///                     '*if': COND,
    ///                     '*features': FEATURES }
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let (rest, mut member) = alt((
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
        if member.name.starts_with('*') {
            member.optional = true;
            member.name = match member.name {
                QapiString::Borrowed(value) => {
                    QapiString::Borrowed(&value[1..])
                }
                QapiString::Owned(value) => {
                    QapiString::Owned(value[1..].to_owned())
                }
            };
        }
        // From 2.4 the validation refuses an empty name.
        if member.name.is_empty() && parser_version() < (2, 4, 0) {
            return Err(refused(input));
        }
        Ok((rest, member))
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
            take_features.map(|v| s.features = Some(v)),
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

    const VALID_INPUTS: [&str; 4] = [
        "'name':'type'",
        "'name':['type']",
        "'name':{'if':'CONFIG_OPTION', 'type': ['sometype'], 'features': ['yes']}",
        "'name':{'if':'CONFIG_OPTION', 'type': 'sometype', 'features': [{'name':'yes', 'if': 'CONFIG_MAP'}]}",
    ];

    #[test]
    fn test_valid() {
        for input in VALID_INPUTS {
            let result = QapiMember::parse(input);
            match result {
                Ok((remaining, _)) => {
                    assert_eq!(remaining, "");
                }
                _ => panic!("Failed to parse: ```\n{input}\n```"),
            }
        }
    }
}
