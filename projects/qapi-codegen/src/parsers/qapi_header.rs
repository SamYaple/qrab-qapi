use super::{
    common::{
        Malformed, QapiString, expression_text, in_releases, other_key,
        qstring, refused, take_keyed_dict, take_kv,
    },
    parser_version,
    qapi_cond::{QapiCond, take_cond},
    qapi_documentation::QapiDocumentation,
    qapi_features::{QapiFeatures, take_features},
};
use nom::{Parser, branch::alt, combinator::opt, error::Error};

/// What every definition has.
#[derive(Debug, Clone, Default)]
pub struct QapiHeader<'i> {
    pub name: QapiString<'i>,
    pub r#if: Option<QapiCond<'i>>,
    pub features: Option<QapiFeatures<'i>>,
    pub doc: Option<QapiDocumentation<'i>>,
    /// From 2.4, the entries that the grammar refused, for the validation.
    pub malformed: Malformed<'i>,
    /// The keys of the definition's expression, in their order there.
    pub keys: Vec<QapiString<'i>>,
    /// The definition's expression in its schema file, from `{` to `}`.
    pub text: &'i str,
}

impl<'i> QapiHeader<'i> {
    /// The header of a definition that no schema file has.
    pub(crate) fn named(name: &'i str) -> Self {
        Self { name: name.into(), ..Self::default() }
    }
}

/// Parse a definition with its documentation: an object that has the name
/// in `keyword`, and the keys that only its kind of definition has, which
/// `own_keys` reads.
pub(crate) fn take_definition<'i>(
    keyword: &'static str,
    mut own_keys: impl Parser<&'i str, Output = (), Error = Error<&'i str>>,
) -> impl Parser<&'i str, Output = QapiHeader<'i>, Error = Error<&'i str>> {
    move |input| {
        let (start, doc) = opt(QapiDocumentation::parse).parse(input)?;
        let mut header = QapiHeader { doc, ..Default::default() };
        let (rest, (_, keys)) = take_keyed_dict(alt((
            take_kv(keyword, qstring).map(|v| header.name = v),
            |input| own_keys.parse(input),
            in_releases((2, 4, 0).., take_cond).map(|v| header.r#if = v),
            in_releases((2, 4, 0).., take_features)
                .map(|v| header.features = Some(v)),
            other_key(&mut header.malformed),
        )))
        .parse(start)?;
        // From 2.4 the validation checks the name, whatever its value.
        let named = if parser_version() >= (2, 4, 0) {
            keys.iter().any(|key| key == keyword)
        } else {
            !header.name.is_empty()
        };
        if !named {
            return Err(refused(start));
        }
        header.keys = keys;
        header.text = expression_text(start, rest);
        Ok((rest, header))
    }
}

/// The `'data'` of a definition that must have it. From 2.4 the validation
/// refuses one without it.
pub(crate) fn required<T: Default>(
    input: &str,
    data: Option<T>,
) -> Result<T, nom::Err<Error<&str>>> {
    match data {
        None if parser_version() < (2, 4, 0) => Err(refused(input)),
        data => Ok(data.unwrap_or_default()),
    }
}
