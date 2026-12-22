use super::{
    common::{
        is_whitespace, line_ending, line_space0, lines, not_line_ending,
        refused,
    },
    parser_version,
};
use nom::{
    IResult, Parser,
    branch::alt,
    bytes::complete::{tag, tag_no_case, take_while},
    character::complete::space0,
    combinator::{eof, not, opt, peek, recognize},
    multi::{many0, many0_count},
    sequence::{delimited, preceded, terminated},
};

// ─── Shared helpers ────────────────────────────────────────────────

/// Whether a comment can name a definition or a member so, after `@`.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))
}

fn take_line_start(input: &str) -> IResult<&str, &str> {
    // Accept optional leading whitespace before # (some versions indent doc
    // blocks)
    recognize((line_space0, tag("#"), not(peek(tag("#"))), space0)).parse(input)
}

fn take_line_end(input: &str) -> IResult<&str, &str> {
    recognize((line_space0, line_ending)).parse(input)
}

/// Lines with a `#` alone.
fn take_empty_lines(input: &str) -> IResult<&str, usize> {
    many0_count((take_line_start, take_line_end)).parse(input)
}

/// Lines without a `#`.
fn take_blank_lines(input: &str) -> IResult<&str, usize> {
    many0_count(take_line_end).parse(input)
}

/// A line of text that starts with no tag.
fn take_line_continuation(input: &str) -> IResult<&str, &str> {
    let tagged = alt((
        tag("@"),
        tag_no_case("since"),
        tag_no_case("returns"),
        tag_no_case("errors"),
        tag_no_case("note"),
        tag_no_case("example"),
        tag_no_case("todo"),
        tag_no_case("features"),
    ));
    recognize((take_line_start, not(tagged), not_line_ending, line_ending))
        .parse(input)
}

/// The release in the last line of `desc` that names one after "Since".
pub(crate) fn extract_since_from_comment(desc: &[&str]) -> Option<String> {
    desc.iter().rev().find_map(|line| {
        let (word, rest) = line.trim().split_at_checked(5)?;
        if !word.eq_ignore_ascii_case("since") {
            return None;
        }
        let version = rest.strip_prefix(':').unwrap_or(rest);
        let version = version.trim().trim_end_matches('.');
        (!version.is_empty()).then(|| version.to_owned())
    })
}

// ─── QapiDocumentation ────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct QapiDocumentation<'i> {
    pub name: &'i str,
    pub description: Vec<&'i str>,
    /// Ordered prose and sections, excluding member descriptions and Since
    /// metadata.
    pub body: Vec<&'i str>,
    pub fields: Vec<(&'i str, Vec<&'i str>)>,
    pub features: Vec<(&'i str, Vec<&'i str>)>,
    pub since: Option<&'i str>,
    pub returns: Vec<&'i str>,
    pub errors: Vec<&'i str>,
    pub notes: Vec<&'i str>,
    pub examples: Vec<&'i str>,
    pub todos: Vec<&'i str>,
    /// The comment in its schema file, from its opening `##` to its end.
    pub text: &'i str,
}

fn documentation_line(input: &str) -> IResult<&str, &str> {
    let (input, _) =
        (line_space0, tag("#"), not(peek(tag("#"))), opt(tag(" ")))
            .parse(input)?;
    terminated(not_line_ending, line_ending).parse(input)
}

/// The closing line of a comment: `##`, before 2.9 with more `#` and spaces
/// allowed. There, a `##` line with text is an ordinary comment.
fn documentation_end(input: &str) -> IResult<&str, &str> {
    let more = |input| {
        if parser_version() < (2, 9, 0) {
            recognize((take_while(|c| c == '#'), line_space0)).parse(input)
        } else {
            Ok((input, ""))
        }
    };
    recognize((line_space0, tag("##"), more, peek(alt((line_ending, eof)))))
        .parse(input)
}

fn documentation_start(input: &str) -> IResult<&str, &str> {
    let ending =
        if parser_version() < (2, 9, 0) { take_line_end } else { line_ending };
    terminated(preceded(line_space0, tag("##")), ending).parse(input)
}

/// Where the text of a comment goes.
#[derive(Clone, Copy)]
enum Section {
    Description,
    /// The text of a member, by its index.
    Field(usize),
    /// The text of a feature, by its index.
    Feature(usize),
    Returns,
    Errors,
    Notes,
    Examples,
    Todos,
}

/// What a line starts, with the text after its colon.
enum Tag<'i> {
    /// `@name:`, a feature's after `Features:` and a member's otherwise.
    Name(&'i str, &'i str),
    /// `Returns:` and the like.
    Section(Section, &'i str),
    Features,
    Since(&'i str),
}

impl<'i> Tag<'i> {
    /// Before 2.9 a word matches in any case, and `Since` needs no colon.
    fn read(line: &'i str, legacy: bool) -> Option<Self> {
        if legacy
            && let Some((word, text)) = line.split_at_checked(5)
            && word.eq_ignore_ascii_case("since")
            && text.starts_with(|c: char| c.is_ascii_whitespace())
        {
            return Some(Self::Since(text));
        }
        let (word, text) = line.split_once(':')?;
        if let Some(name) = word.strip_prefix('@') {
            return is_name(name).then_some(Self::Name(name, text));
        }
        // `Example::` is text that introduces a literal block.
        if text.starts_with(':') {
            return None;
        }
        let is = |tag: &str| {
            if legacy { word.eq_ignore_ascii_case(tag) } else { word == tag }
        };
        let section = if is("Returns") {
            Section::Returns
        // QEMU reads an Errors section from 9.0.
        } else if is("Errors") && parser_version() >= (9, 0, 0) {
            Section::Errors
        } else if is("Note") || is("Notes") {
            Section::Notes
        } else if is("Example") || is("Examples") {
            Section::Examples
        } else if is("TODO") {
            Section::Todos
        } else if is("Features") && text.trim().is_empty() {
            return Some(Self::Features);
        } else if is("Since") {
            return Some(Self::Since(text));
        } else {
            return None;
        };
        Some(Self::Section(section, text))
    }
}

impl<'i> QapiDocumentation<'i> {
    /// Before 2.9 headers permit an omitted colon and `## @Name` shorthand.
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let legacy = parser_version() < (2, 9, 0);
        let (start, _) = line_space0(input)?;
        let (mut rest, opening) =
            delimited(tag("##"), not_line_ending, line_ending).parse(start)?;
        let next_line = |input: &'i str| {
            preceded(take_blank_lines, documentation_line).parse(input)
        };
        let is_blank = |line: &str| line.trim_matches(is_whitespace).is_empty();
        let header = if legacy && !is_blank(opening) {
            opening
        } else if legacy || opening.is_empty() {
            loop {
                let (after, line) = next_line(rest)?;
                rest = after;
                if !is_blank(line) {
                    break line;
                }
            }
        } else {
            return Err(refused(input));
        };
        let name = header
            .trim_matches(is_whitespace)
            .strip_prefix('@')
            .and_then(|name| {
                name.strip_suffix(':').or_else(|| legacy.then_some(name))
            })
            .filter(|name| is_name(name))
            .ok_or_else(|| refused(input))?;
        let (rest, (lines, _)) =
            (many0(next_line), take_blank_lines).parse(rest)?;
        let rest = match documentation_end(rest) {
            Ok((rest, _)) => rest,
            // Before 2.9 any other line ends the comment too.
            Err(_) if legacy => rest,
            Err(error) => return Err(error),
        };
        let text = &start[..start.len() - rest.len()];
        let mut doc = Self { name, text, ..Self::default() };
        doc.parse_lines(&lines, legacy);
        Ok((rest, doc))
    }

    fn lines(&mut self, section: Section) -> &mut Vec<&'i str> {
        match section {
            Section::Description => &mut self.description,
            Section::Field(index) => &mut self.fields[index].1,
            Section::Feature(index) => &mut self.features[index].1,
            Section::Returns => &mut self.returns,
            Section::Errors => &mut self.errors,
            Section::Notes => &mut self.notes,
            Section::Examples => &mut self.examples,
            Section::Todos => &mut self.todos,
        }
    }

    /// Sort the comment's lines into its sections. The rules they must
    /// follow are checked as QEMU's parser reads them, in
    /// [`doc_comment`](super::doc_comment).
    fn parse_lines(&mut self, lines: &[&'i str], legacy: bool) {
        let dedented;
        let lines = if !legacy && parser_version() >= (11, 1, 0) {
            dedented = dedent_introduction(lines);
            &dedented[..]
        } else {
            lines
        };
        let mut section = Section::Description;
        // Whether a name is a feature's.
        let mut features = false;
        let mut previous_blank = true;
        for &line in lines {
            let indented = line.starts_with([' ', '\t']);
            let tag = if indented { None } else { Tag::read(line, legacy) };
            match tag {
                Some(Tag::Name(name, text)) => {
                    let text = vec![text.trim_start()];
                    if features {
                        section = Section::Feature(self.features.len());
                        self.features.push((name, text));
                        self.body.push(line);
                    } else {
                        section = Section::Field(self.fields.len());
                        self.fields.push((name, text));
                    }
                    previous_blank = false;
                }
                Some(Tag::Section(next, text)) => {
                    section = next;
                    features = false;
                    self.lines(section).push(text.trim_start());
                    self.body.push(line);
                    previous_blank = false;
                }
                Some(Tag::Features) => {
                    section = Section::Description;
                    features = true;
                    self.body.push(line);
                    previous_blank = true;
                }
                Some(Tag::Since(text)) => {
                    section = Section::Description;
                    features = false;
                    self.since = Some(text.trim().trim_end_matches('.'));
                    previous_blank = true;
                }
                None => {
                    // After a blank line, text that is not indented goes on
                    // with the description; before 2.9 not from a section
                    // such as `Returns:`.
                    let ends = match section {
                        Section::Description => false,
                        Section::Field(_) | Section::Feature(_) => true,
                        _ => !legacy,
                    };
                    if ends && previous_blank && !indented && !line.is_empty() {
                        section = Section::Description;
                        features = false;
                    }
                    if !matches!(section, Section::Field(_)) {
                        self.body.push(line);
                    }
                    self.lines(section).push(line);
                    previous_blank = line.trim().is_empty();
                }
            }
        }
        let members = self.fields.iter_mut().chain(&mut self.features);
        for lines in [
            &mut self.body,
            &mut self.description,
            &mut self.returns,
            &mut self.errors,
            &mut self.notes,
            &mut self.examples,
            &mut self.todos,
        ]
        .into_iter()
        .chain(members.map(|(_, lines)| lines))
        {
            let is_blank = |line: &&str| line.trim().is_empty();
            while lines.last().is_some_and(is_blank) {
                lines.pop();
            }
            let leading = lines.iter().take_while(|line| is_blank(line));
            lines.drain(..leading.count());
        }
    }
}

/// From 11.1, QEMU reads an indented block right after the `@symbol:`
/// line as the definition's introduction, as it reads the text of a
/// member's description, and strips its indentation: the block's first
/// line sets it, and the block ends at a line indented less. QEMU 11.2
/// writes most introductions so. Left indented, the block would read as
/// literal text.
fn dedent_introduction<'i>(lines: &[&'i str]) -> Vec<&'i str> {
    let indentation =
        |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let mut lines = lines.to_vec();
    let Some(first) = lines.iter().position(|line| !line.trim().is_empty())
    else {
        return lines;
    };
    let indent = indentation(lines[first]);
    if indent == 0 {
        return lines;
    }
    for line in &mut lines[first..] {
        if line.trim().is_empty() {
            continue;
        }
        if indentation(line) < indent {
            break;
        }
        *line = &line[indent..];
    }
    lines
}

// ─── QapiSectionDocumentation ─────────────────────────────────────

#[derive(Debug, Clone)]
pub struct QapiSectionDocumentation<'i> {
    pub name: &'i str,
    pub description: Vec<&'i str>,
}

impl<'i> QapiSectionDocumentation<'i> {
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        // Section docs start with "= Section Name" or similar
        let name = delimited(
            (take_line_start, tag("="), space0),
            not_line_ending,
            line_ending,
        );
        let description = recognize(many0_count(take_line_continuation));
        let (rest, (name, _, description)) = delimited(
            (documentation_start, take_empty_lines),
            (name, take_empty_lines, description),
            (take_empty_lines, documentation_end),
        )
        .parse(input)?;
        let description = lines(description).collect();
        Ok((rest, Self { name: name.trim(), description }))
    }
}

// ─── QapiFreeformDoc ──────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct QapiFreeformDoc<'i> {
    pub text: &'i str,
}

impl<'i> QapiFreeformDoc<'i> {
    pub(crate) fn parse(input: &'i str) -> IResult<&'i str, Self> {
        let (lines, _) = documentation_start(input)?;
        // Named documentation must reach its definition parser.
        let (first, _) = take_empty_lines(lines)?;
        if documentation_line(first).is_ok_and(|(_, line)| {
            line.trim_start_matches(is_whitespace).starts_with('@')
        }) {
            return Err(refused(input));
        }
        let line = (take_line_start, not_line_ending, line_ending);
        let (rest, _) = (many0_count(line), documentation_end).parse(lines)?;
        Ok((rest, Self { text: &input[..input.len() - rest.len()] }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::set_parser_version;

    #[test]
    fn section_tags_match_case_sensitively_from_2_9() {
        let input =
            "##\n# @Example:\n#\n# returns: text\n#\n# errors: text\n##\n";
        set_parser_version((11, 1, 3));
        let (_, doc) = QapiDocumentation::parse(input).unwrap();
        assert!(doc.returns.is_empty() && doc.errors.is_empty());
        assert_eq!(doc.description, ["returns: text", "", "errors: text"]);
        let input =
            input.replace("returns", "Returns").replace("errors", "Errors");
        let (_, doc) = QapiDocumentation::parse(&input).unwrap();
        assert_eq!((doc.returns, doc.errors), (vec!["text"], vec!["text"]));
        // Before 2.9 comments had no grammar: any case names a section.
        set_parser_version((2, 8, 0));
        let (_, doc) = QapiDocumentation::parse(
            "##\n# @Example:\n#\n# RETURNS: text\n##\n",
        )
        .unwrap();
        assert_eq!(doc.returns, ["text"]);
    }

    #[test]
    fn a_legacy_hash_line_with_text_is_a_comment() {
        // Before 2.9 QEMU read every `#` line as a comment.
        for input in ["##\n#\n## text\n", "##\n# = Section\n## text\n##\n"] {
            crate::parse_schema_with_version(input, (2, 8, 0)).unwrap();
        }
    }

    #[test]
    fn legacy_docs_allow_bare_blank_lines_and_triple_hash_terminators() {
        set_parser_version((1, 6, 0));
        let input = "##\n# @Example\n# first paragraph\n\n# continuation\n###\n{ 'type': 'Example', 'data': {} }";
        let (remaining, doc) = QapiDocumentation::parse(input).unwrap();
        assert!(remaining.starts_with("\n{ 'type'"));
        assert_eq!(doc.description, ["first paragraph", "continuation"]);
    }

    #[test]
    fn errors_sections_begin_in_9_0() {
        let input = "##\n# @Example:\n#\n# Errors: failure details\n##\n{ 'struct': 'Example', 'data': {} }";
        set_parser_version((8, 2, 0));
        let (_, doc) = QapiDocumentation::parse(input).unwrap();
        assert!(doc.errors.is_empty());
        assert!(doc.description.contains(&"Errors: failure details"));
        set_parser_version((9, 0, 0));
        let (_, doc) = QapiDocumentation::parse(input).unwrap();
        assert_eq!(doc.errors, ["failure details"]);
    }

    #[test]
    fn block_boundaries_sections_and_literal_indentation_are_preserved() {
        set_parser_version((11, 1, 3));
        let input = concat!(
            "##\n# @Example:\n#\n# # Heading\n#\n",
            "# @member: first line\n#     indented continuation\n#\n",
            "# Features:\n# @flag: feature text\n#\n",
            "# Returns: inline result\n#\n# Errors: failure details\n#\n",
            "# Example::\n#\n#     # literal comment\n#     @not-a-field: value\n#\n",
            "# Since: 11.0\n##\n{ 'struct': 'Example', 'data': {} }",
        );
        let (remaining, doc) = QapiDocumentation::parse(input).unwrap();
        assert!(remaining.starts_with("\n{ 'struct'"));
        assert_eq!(doc.fields.len(), 1);
        assert_eq!(doc.fields[0].0, "member");
        assert_eq!(
            doc.fields[0].1,
            ["first line", "    indented continuation"]
        );
        assert_eq!(doc.features, [("flag", vec!["feature text"])]);
        assert_eq!(doc.returns, ["inline result"]);
        assert_eq!(doc.errors, ["failure details"]);
        assert_eq!(doc.since, Some("11.0"));
        assert!(doc.body.contains(&"# Heading"));
        assert!(doc.body.contains(&"    # literal comment"));
        assert!(doc.body.contains(&"    @not-a-field: value"));
        assert!(!doc.body.iter().any(|line| line.starts_with("@member:")));
    }

    #[test]
    fn an_indented_introduction_is_prose_from_11_1() {
        let input = concat!(
            "##\n# @add_client:\n",
            "#     Allow client connections for VNC, Spice and socket based\n",
            "#     character devices.\n#\n",
            "#         literal, indented further\n#\n",
            "# If the FD is not a socket, the command will fail.\n#\n",
            "#     Indented after a paragraph: literal again.\n#\n",
            "# @fdname: file descriptor name\n#\n# Since: 0.14\n##\n",
            "{ 'command': 'add_client', 'data': { 'fdname': 'str' } }",
        );
        set_parser_version((11, 1, 0));
        let (_, doc) = QapiDocumentation::parse(input).unwrap();
        assert_eq!(
            doc.description,
            [
                "Allow client connections for VNC, Spice and socket based",
                "character devices.",
                "",
                "    literal, indented further",
                "",
                "If the FD is not a socket, the command will fail.",
                "",
                "    Indented after a paragraph: literal again.",
            ]
        );
        assert_eq!(doc.fields, [("fdname", vec!["file descriptor name"])]);
        // Before 11.1 the block stays as QEMU read it: indented text.
        set_parser_version((11, 0, 0));
        let (_, doc) = QapiDocumentation::parse(input).unwrap();
        assert_eq!(
            doc.description[0],
            "    Allow client connections for VNC, Spice and socket based"
        );
    }

    #[test]
    fn test_doc_basic() {
        set_parser_version((10, 2, 0));
        let input = "##\n# @StatusInfo:\n#\n# Status info.\n#\n# @running: whether the VM is running\n#\n# Since: 0.14\n##";
        let result = QapiDocumentation::parse(input);
        match result {
            Ok((rem, doc)) => {
                assert_eq!(rem, "");
                assert_eq!(doc.name, "StatusInfo");
                assert!(!doc.fields.is_empty());
            }
            Err(e) => panic!("Doc parse failed: {}", e),
        }
    }

    #[test]
    fn test_doc_optional_colon_before_2_9() {
        set_parser_version((2, 5, 0));
        let input =
            "##\n# @ErrorClass\n#\n# QEMU error classes\n#\n# Since: 1.2\n##";
        let result = QapiDocumentation::parse(input);
        match result {
            Ok((rem, doc)) => {
                assert_eq!(rem, "");
                assert_eq!(doc.name, "ErrorClass");
            }
            Err(e) => panic!("Doc parse failed: {}", e),
        }
    }

    #[test]
    fn test_doc_shorthand_before_2_9() {
        set_parser_version((2, 5, 0));
        let input =
            "## @ACPISlotType\n#\n# @DIMM: memory slot\n#\n# Since: 2.1\n##";
        let result = QapiDocumentation::parse(input);
        match result {
            Ok((rem, doc)) => {
                assert_eq!(rem, "");
                assert_eq!(doc.name, "ACPISlotType");
                assert!(!doc.fields.is_empty(), "Should have field @DIMM");
            }
            Err(e) => panic!("Doc shorthand parse failed: {}", e),
        }
    }

    #[test]
    fn test_freeform_doc() {
        set_parser_version((10, 2, 0));
        let input = "##\n# Some free text\n# More text\n##";
        let result = QapiFreeformDoc::parse(input);
        match result {
            Ok((rem, _)) => assert_eq!(rem, ""),
            Err(e) => panic!("Freeform doc parse failed: {}", e),
        }
    }

    #[test]
    fn test_freeform_not_confused_with_doc() {
        set_parser_version((10, 2, 0));
        // This starts with @Name — should NOT parse as freeform
        let input = "##\n# @SomeName:\n# desc\n##";
        let result = QapiFreeformDoc::parse(input);
        assert!(result.is_err(), "Freeform should reject @Name blocks");
    }

    #[test]
    fn test_doc_indented_block() {
        set_parser_version((3, 0, 0));
        let input = " ##\n # @DisplayGLMode:\n #\n # Display OpenGL mode.\n #\n # @off: Disable OpenGL (default).\n #\n # Since: 3.0\n #\n ##";
        let result = QapiDocumentation::parse(input);
        match result {
            Ok((rem, doc)) => {
                assert_eq!(rem, "");
                assert_eq!(doc.name, "DisplayGLMode");
                assert!(!doc.fields.is_empty(), "Should have field @off");
            }
            Err(e) => panic!("Indented doc block should parse: {}", e),
        }
    }
}
