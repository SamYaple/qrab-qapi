use super::{
    common::{
        Malformed, QapiString, malformed_name, other_key, qstring, refused,
        take_keyed_dict, take_kv,
    },
    parser_version,
    qapi_cond::{QapiCond, take_cond},
    qapi_features::{QapiFeatures, take_features},
};
use nom::{IResult, Parser, branch::alt};

#[derive(Debug, Clone, Default)]
pub struct QapiEnumValue<'i> {
    pub name: QapiString<'i>,
    pub r#if: Option<QapiCond<'i>>,
    pub features: Option<QapiFeatures<'i>>,
    /// Written as an object, `{ 'name': ... }`, which QEMU reads from 4.0:
    /// from 2.4 to 3.1 it requires a string name.
    pub dictionary: bool,
    /// The keys of its dictionary form, in their order in the source.
    pub keys: Vec<QapiString<'i>>,
    /// From 2.4, the values that the grammar refused, for the validation:
    /// a value that is neither a string nor an object is its `name`.
    pub malformed: Malformed<'i>,
}

impl<'i> QapiEnumValue<'i> {
    /// ENUM-VALUE = STRING
    ///            | { 'name': STRING,
    ///                '*if': COND,
    ///                '*features': FEATURES }
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let (rest, value) = alt((
            qstring.map(|name| Self { name, ..Self::default() }),
            Self::dictionary_form,
            malformed_name
                .map(|malformed| Self { malformed, ..Self::default() }),
        ))
        .parse(input)?;
        // From 2.4 the validation refuses a dictionary without 'name', and
        // from 2.6 an empty name, on which QEMU fails.
        if value.dictionary
            && value.name.is_empty()
            && parser_version() < (2, 4, 0)
        {
            return Err(refused(input));
        }
        Ok((rest, value))
    }

    fn dictionary_form(input: &'i str) -> IResult<&'i str, Self> {
        let mut s = Self { dictionary: true, ..Self::default() };
        let (rest, (_, keys)) = take_keyed_dict(alt((
            take_kv("name", qstring).map(|v| s.name = v),
            take_cond.map(|v| s.r#if = v),
            take_features.map(|v| s.features = Some(v)),
            other_key(&mut s.malformed),
        )))
        .parse(input)?;
        s.keys = keys;
        Ok((rest, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_string() {
        let (rem, v) = QapiEnumValue::parse("'my-value'").unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "my-value");
        assert!(v.r#if.is_none());
        assert!(v.features.is_none());
    }

    #[test]
    fn test_dict_name_only() {
        let (rem, v) = QapiEnumValue::parse("{ 'name': 'my-value' }").unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "my-value");
        assert!(v.r#if.is_none());
        assert!(v.features.is_none());
    }

    #[test]
    fn test_dict_with_condition() {
        let input = "{ 'name': 'my-value', 'if': 'CONFIG_X' }";
        let (rem, v) = QapiEnumValue::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "my-value");
        assert!(v.r#if.is_some());
    }

    #[test]
    fn test_dict_with_features() {
        let input = "{ 'name': 'my-value', 'features': ['deprecated'] }";
        let (rem, v) = QapiEnumValue::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "my-value");
        assert!(v.features.is_some());
    }

    #[test]
    fn test_dict_with_all_fields() {
        let input = "{ 'name': 'my-value', 'if': 'CONFIG_X', 'features': ['deprecated'] }";
        let (rem, v) = QapiEnumValue::parse(input).unwrap();
        assert_eq!(rem, "");
        assert_eq!(v.name, "my-value");
        assert!(v.r#if.is_some());
        assert!(v.features.is_some());
    }

    #[test]
    fn test_empty_name_is_kept_for_the_validation() {
        crate::set_parser_version((11, 1, 3));
        assert_eq!(QapiEnumValue::parse("''").unwrap().1.name, "");
    }

    #[test]
    fn legacy_empty_enum_values_do_not_allow_missing_dictionary_names() {
        crate::set_parser_version((2, 5, 0));
        assert_eq!(QapiEnumValue::parse("''").unwrap().1.name, "");
        // The validation refuses a dictionary for its name.
        assert!(QapiEnumValue::parse("{}").unwrap().1.dictionary);
        crate::set_parser_version((2, 3, 0));
        assert!(QapiEnumValue::parse("{ 'if': 'CONFIG_X' }").is_err());
        crate::set_parser_version((11, 1, 3));
    }

    #[test]
    fn dictionaries_keep_their_keys_for_the_validation() {
        let (_, value) = QapiEnumValue::parse("{ 'if': 'CONFIG_X' }").unwrap();
        assert_eq!(value.name, "");
        assert_eq!(value.keys, ["if"]);
        let (_, value) =
            QapiEnumValue::parse("{ 'name': 'val', 'unknown': 'x' }").unwrap();
        assert_eq!(value.keys, ["name", "unknown"]);
    }

    #[test]
    fn test_invalid_input_fails() {
        assert!(QapiEnumValue::parse("not_valid").is_err());
    }

    #[test]
    fn values_of_read_keys_are_kept_from_2_4() {
        let (_, value) = QapiEnumValue::parse("{ 'name': ['val'] }").unwrap();
        assert_eq!(value.malformed[0].1.text, "['val']");
        let (_, value) = QapiEnumValue::parse("true").unwrap();
        assert_eq!(value.malformed[0].0, "name");
        crate::set_parser_version((2, 3, 0));
        assert!(QapiEnumValue::parse("{ 'name': ['val'] }").is_err());
        crate::set_parser_version((11, 1, 3));
    }
}
