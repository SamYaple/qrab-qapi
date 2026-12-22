//! The pinned releases against the QEMU tree: the pins themselves, release
//! discovery and extraction, and every pinned schema parsed with its grammar.
//!
//! The pin test also reports the stable releases of the tree that the pins
//! lack, one suggested commit per tagging session. It fails on those up to
//! the newest pin, and with `QAPI_CODEGEN_ALL_PINS=1` on newer ones too;
//! `QAPI_CODEGEN_BLESS=1` writes them all into the lockfile:
//!
//! ```sh
//! cargo test --locked --release -p qrab-qapi-codegen --test schema_parsing \
//!     the_tree_has_exactly_the_pinned_releases -- --nocapture
//! ```

use qapi_codegen::{
    QapiSchemaToken, parse_schema_with_version, read_schema_with_version,
    versions::{
        PINNED_VERSIONS, PinnedVersion, TreeError, discover_qga_version_tags,
        discover_version_tags, extract_schema_from_tag, find_qga_schema_entry,
        find_schema_entry, parse_pinned_versions, parse_version_tag,
        parse_version_tag_full, verify_pinned_versions,
    },
};
use std::{
    collections::BTreeSet,
    fmt,
    path::{Path, PathBuf},
    process::Command,
};

fn qemu_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/qemu")
}

fn pins() -> Vec<PinnedVersion> {
    parse_pinned_versions(PINNED_VERSIONS).unwrap()
}

/// git in `dir`, whatever repository the environment names.
fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut git = Command::new("git");
    git.env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_COMMON_DIR")
        .arg("-C")
        .arg(dir)
        .args(args);
    git
}

/// Run git in `dir`, whatever repository the environment names.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = git_command(dir, args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

// ── Pin drift: the stable releases of a tree against the pins ──

/// Whether an unpinned release is older or newer than the newest pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A point release of an older series: only its pin line is new.
    Backport,
    /// Newer than every pin: it moves the baseline.
    Baseline,
}

/// A stable release of the tree that the pins lack.
#[derive(Debug)]
struct Unpinned {
    tag: String,
    /// The commit the tag peels to, which its pin line names.
    commit: String,
    kind: Kind,
    /// The release of the tree before it, pinned or not, that its schemas
    /// compare with.
    after: String,
    schema_changed: bool,
    /// When the tag was made, as Unix time and as an ISO 8601 date.
    created: i64,
    date: String,
}

/// What differs between the stable releases of a tree and the pins.
#[derive(Debug, Default)]
struct Drift {
    /// In tagging order.
    unpinned: Vec<Unpinned>,
    /// Pinned tags at another commit: (tag, pinned commit, tagged commit).
    moved: Vec<(String, String, String)>,
    /// Pinned tags that the tree lacks.
    absent: Vec<String>,
}

/// The paths of a QEMU tree that its schemas and their grammar come from.
const SCHEMA_PATHS: [&str; 4] =
    ["qapi", "qapi-schema.json", "qga/qapi-schema.json", "scripts/qapi"];

/// Tags made at most this many seconds apart form one tagging session, which
/// one commit pins: QEMU tags the stable releases of several series together.
const SESSION_GAP: i64 = 3600;

/// The commit that `tag` peels to in `repo`, if the tree has the tag.
fn peeled(repo: &Path, tag: &str) -> Option<String> {
    let name = format!("refs/tags/{tag}^{{commit}}");
    let output = git_command(repo, &["rev-parse", "-q", "--verify", &name])
        .output()
        .unwrap();
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).unwrap().trim().into())
}

fn drift(repo: &Path, pins: &[PinnedVersion]) -> Drift {
    let mut drift = Drift::default();
    for pin in pins {
        match peeled(repo, &pin.tag) {
            None => drift.absent.push(pin.tag.clone()),
            Some(found) if found != pin.commit => {
                drift.moved.push((pin.tag.clone(), pin.commit.clone(), found))
            }
            Some(_) => {}
        }
    }
    let full = |tag: &str| parse_version_tag_full(tag).unwrap();
    let newest = full(&pins.last().unwrap().tag);
    let tags = discover_qga_version_tags(repo).unwrap();
    let known: BTreeSet<_> =
        tags.iter().map(|tag| (full(tag), tag.as_str())).collect();
    for tag in &tags {
        if pins.iter().any(|pin| pin.tag == *tag) {
            continue;
        }
        let version = full(tag);
        let Some((_, after)) = known.range(..(version, "")).next_back() else {
            continue;
        };
        let changed = git_command(repo, &["diff", "--quiet"])
            .args([format!("refs/tags/{after}"), format!("refs/tags/{tag}")])
            .arg("--")
            .args(SCHEMA_PATHS)
            .status()
            .unwrap();
        let created = git(
            repo,
            &[
                "for-each-ref",
                "--format=%(creatordate:unix) %(creatordate:iso-strict)",
                &format!("refs/tags/{tag}"),
            ],
        );
        let (created, date) = created.split_once(' ').unwrap();
        drift.unpinned.push(Unpinned {
            tag: tag.clone(),
            commit: peeled(repo, tag).unwrap(),
            kind: if version > newest {
                Kind::Baseline
            } else {
                Kind::Backport
            },
            after: (*after).into(),
            schema_changed: match changed.code() {
                Some(0) => false,
                Some(1) => true,
                _ => panic!("git diff {after} {tag}: {changed}"),
            },
            created: created.parse().unwrap(),
            date: date.into(),
        });
    }
    drift.unpinned.sort_by_key(|release| (release.created, full(&release.tag)));
    drift
}

impl Drift {
    /// The unpinned releases by tagging session, in tagging order, each in
    /// release order: one "Pin QEMU X and Y" commit and PR each.
    fn sessions(&self) -> Vec<Vec<&Unpinned>> {
        let mut sessions: Vec<Vec<&Unpinned>> = Vec::new();
        for release in &self.unpinned {
            match sessions.last_mut() {
                Some(session)
                    if release.created - session.last().unwrap().created
                        <= SESSION_GAP =>
                {
                    session.push(release)
                }
                _ => sessions.push(vec![release]),
            }
        }
        for session in &mut sessions {
            session.sort_by_key(|release| {
                parse_version_tag_full(&release.tag).unwrap()
            });
        }
        sessions
    }

    /// Whether the pins cover the tree up to the newest pin, which is all
    /// that CI requires: newer releases are found by this report.
    fn covers_pinned_era(&self) -> bool {
        self.moved.is_empty()
            && self.absent.is_empty()
            && self
                .unpinned
                .iter()
                .all(|release| release.kind == Kind::Baseline)
    }
}

impl fmt::Display for Drift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.unpinned.is_empty() {
            writeln!(f, "Releases the pins lack, one commit per session:")?;
        }
        for session in self.sessions() {
            let versions: Vec<_> = session
                .iter()
                .map(|release| release.tag.trim_start_matches('v'))
                .collect();
            let (last, rest) = versions.split_last().unwrap();
            let names = match rest {
                [] => last.to_string(),
                _ => format!("{} and {last}", rest.join(", ")),
            };
            writeln!(f, "  \"Pin QEMU {names}\", tagged {}:", session[0].date)?;
            for release in session {
                let kind = match release.kind {
                    Kind::Backport => "backport",
                    Kind::Baseline => "baseline",
                };
                let schema = if release.schema_changed {
                    "changed"
                } else {
                    "unchanged"
                };
                writeln!(
                    f,
                    "    {} {} {kind} after {}, schema {schema}",
                    release.tag, release.commit, release.after
                )?;
            }
        }
        for (tag, pinned, found) in &self.moved {
            writeln!(
                f,
                "Moved: {tag} is pinned at {pinned}, tagged at {found}"
            )?;
        }
        for tag in &self.absent {
            writeln!(f, "Absent: the tree has no tag {tag}; fetch its tags")?;
        }
        Ok(())
    }
}

/// The lockfile `lock` with a pin line for each release, at its place in
/// release order; every other line is kept as it is.
fn insert_pins(lock: &str, releases: &[&Unpinned]) -> String {
    let pin_version = |line: &str| {
        let line = line.split('#').next().unwrap();
        line.split_ascii_whitespace().next().and_then(parse_version_tag_full)
    };
    let mut lines: Vec<String> = lock.lines().map(String::from).collect();
    for release in releases {
        let version = parse_version_tag_full(&release.tag).unwrap();
        let at = lines
            .iter()
            .position(|line| pin_version(line).is_some_and(|pin| pin > version))
            .or_else(|| {
                let last = lines.iter().rposition(|l| pin_version(l).is_some());
                last.map(|last| last + 1)
            })
            .unwrap_or(lines.len());
        lines.insert(at, format!("{} {}", release.tag, release.commit));
    }
    lines.join("\n") + "\n"
}

/// The grammar of the newest pin, which vendor/qemu must be checked out at:
/// the working-tree test below reads its files.
fn baseline() -> (u32, u32, u32) {
    let pin = pins().pop().unwrap();
    assert_eq!(
        git(&qemu_root(), &["rev-parse", "HEAD"]),
        pin.commit,
        "vendor/qemu is not checked out at {}",
        pin.tag
    );
    parse_version_tag(&pin.tag).unwrap()
}

/// What a schema defines.
#[derive(Debug, Default)]
struct Summary {
    definitions: usize,
    events: usize,
    alternates: usize,
    pragmas: usize,
    conditional: usize,
    simple_unions: usize,
}

/// Read a schema and its includes and parse them with `version`'s grammar.
fn parse_tree(
    entry: &Path,
    version: (u32, u32, u32),
) -> Result<Summary, String> {
    let sources = read_schema_with_version(entry, Some(version))
        .map_err(|error| error.to_string())?;
    let mut summary = Summary::default();
    for (path, content) in &sources {
        let schema = parse_schema_with_version(content, version)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        for token in schema.iter() {
            match token {
                QapiSchemaToken::Struct(value) => {
                    summary.conditional +=
                        usize::from(value.header.r#if.is_some())
                }
                QapiSchemaToken::Command(value) => {
                    summary.conditional +=
                        usize::from(value.header.r#if.is_some())
                }
                QapiSchemaToken::Union(value) => {
                    summary.simple_unions +=
                        usize::from(value.discriminator.is_none())
                }
                QapiSchemaToken::Event(_) => summary.events += 1,
                QapiSchemaToken::Alternate(_) => summary.alternates += 1,
                QapiSchemaToken::Pragma(_) => {
                    summary.pragmas += 1;
                    continue;
                }
                QapiSchemaToken::Enum(_) => {}
                _ => continue,
            }
            summary.definitions += 1;
        }
    }
    Ok(summary)
}

/// What one pinned release's QMP schema defines.
fn release(tag: &str) -> Summary {
    let version = parse_version_tag(tag).unwrap();
    let schemas = extract_schema_from_tag(&qemu_root(), tag).unwrap();
    let entry = find_schema_entry(schemas.path()).unwrap();
    parse_tree(&entry, version).unwrap()
}

// ── The checked-out baseline ──

#[test]
fn the_checked_out_baseline_parses() {
    let version = baseline();
    let root = qemu_root();
    let qmp = find_schema_entry(&root).unwrap();
    assert!(qmp.ends_with("qapi/qapi-schema.json"));
    let qga = find_qga_schema_entry(&root).unwrap();
    assert!(qga.ends_with("qga/qapi-schema.json"));
    let files = read_schema_with_version(&qmp, Some(version)).unwrap().len();
    assert!(files > 10, "expected more than 10 QMP schema files, got {files}");
    let count = parse_tree(&qmp, version).unwrap().definitions;
    assert!(count > 500, "expected more than 500 QMP definitions, got {count}");
    let count = parse_tree(&qga, version).unwrap().definitions;
    assert!(count > 50, "expected more than 50 QGA definitions, got {count}");
}

// ── The pins ──

#[test]
fn the_tree_has_exactly_the_pinned_releases_at_their_commits() {
    let repo = qemu_root();
    let pins = pins();
    let drift = drift(&repo, &pins);
    eprint!("{drift}");
    if std::env::var_os("QAPI_CODEGEN_BLESS").is_some() {
        assert!(drift.moved.is_empty() && drift.absent.is_empty(), "{drift}");
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("qemu-versions.lock");
        let lock = std::fs::read_to_string(&path).unwrap();
        let releases: Vec<_> = drift.unpinned.iter().collect();
        std::fs::write(&path, insert_pins(&lock, &releases)).unwrap();
        return;
    }
    // CI fetches every tag, so only releases up to the newest pin fail it;
    // QAPI_CODEGEN_ALL_PINS=1 requires the newer ones too.
    let strict = std::env::var_os("QAPI_CODEGEN_ALL_PINS").is_some();
    assert!(
        drift.covers_pinned_era() && (!strict || drift.unpinned.is_empty()),
        "{drift}Set QAPI_CODEGEN_BLESS=1 to pin every release it lacks."
    );
    verify_pinned_versions(&repo, &pins).unwrap();
    // Newer tags in the tree are releases the pins do not cover yet.
    let newest = parse_version_tag_full(&pins.last().unwrap().tag).unwrap();
    let pinned_era = |tags: Vec<String>| {
        tags.into_iter()
            .filter(|tag| parse_version_tag_full(tag).unwrap() <= newest)
            .collect::<Vec<_>>()
    };
    // Discovery orders the four-component tags of old releases numerically,
    // as the lockfile does.
    let all: Vec<_> = pins.iter().map(|pin| pin.tag.clone()).collect();
    assert_eq!(pinned_era(discover_qga_version_tags(&repo).unwrap()), all);
    let qmp: Vec<_> = pins
        .iter()
        .filter(|pin| parse_version_tag(&pin.tag).unwrap() >= (1, 0, 0))
        .map(|pin| pin.tag.clone())
        .collect();
    assert_eq!(qmp.first().map(String::as_str), Some("v1.0"));
    assert_eq!(pinned_era(discover_version_tags(&repo).unwrap()), qmp);
}

#[test]
fn every_pinned_release_parses_with_its_grammar() {
    let repo = qemu_root();
    let pins = pins();
    verify_pinned_versions(&repo, &pins).unwrap();
    let (mut qmp, mut qga) = (0, 0);
    let mut failures = Vec::new();
    for pin in &pins {
        let version = parse_version_tag(&pin.tag).unwrap();
        let schemas = extract_schema_from_tag(&repo, &pin.tag).unwrap();
        for (protocol, entry, parsed) in [
            ("QMP", find_schema_entry(schemas.path()), &mut qmp),
            ("QGA", find_qga_schema_entry(schemas.path()), &mut qga),
        ] {
            let Some(entry) = entry else { continue };
            match parse_tree(&entry, version) {
                Ok(_) => *parsed += 1,
                Err(error) => {
                    failures.push(format!("{} {protocol}: {error}", pin.tag))
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // The QMP schema starts with 1.0, the guest agent's with 0.15.
    let qmp_era = pins
        .iter()
        .filter(|pin| parse_version_tag(&pin.tag).unwrap() >= (1, 0, 0))
        .count();
    assert_eq!(qmp, qmp_era);
    assert_eq!(qga, pins.len());
}

#[test]
fn pins_are_checked_in_the_named_tree_only() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("qemu");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let tree = git(&repo, &["mktree"]);
    let commit = git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit-tree",
            &tree,
            "-m",
            "fixture",
        ],
    );
    git(&repo, &["update-ref", "refs/tags/v11.1.3", &commit]);
    let pin = |tag: &str, commit: &str| {
        let [pin]: [PinnedVersion; 1] =
            parse_pinned_versions(&format!("{tag} {commit}"))
                .unwrap()
                .try_into()
                .unwrap();
        pin
    };
    verify_pinned_versions(&repo, &[pin("v11.1.3", &commit)]).unwrap();
    assert!(matches!(
        verify_pinned_versions(&repo, &[pin("v11.1.3", &"0".repeat(40))]),
        Err(TreeError::MovedRelease { tag, found, .. }) if tag == "v11.1.3" && found == commit
    ));
    assert!(matches!(
        verify_pinned_versions(&repo, &[pin("v11.2.0", &commit)]),
        Err(TreeError::MissingRelease { tag }) if tag == "v11.2.0"
    ));
    // An empty directory in a tree, such as an uninitialized submodule, is
    // not that tree.
    let empty = repo.join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert!(matches!(
        verify_pinned_versions(&empty, &[pin("v11.1.3", &commit)]),
        Err(TreeError::Failed { command: "rev-parse", .. })
    ));
    assert!(matches!(
        verify_pinned_versions(
            &dir.path().join("missing"),
            &[pin("v11.1.3", &commit)]
        ),
        Err(TreeError::Repository { .. })
    ));
    // Only release tags are extracted, and a release without schemas is empty.
    let schemas = extract_schema_from_tag(&repo, "v11.1.3").unwrap();
    assert_eq!(std::fs::read_dir(schemas.path()).unwrap().count(), 0);
    for name in ["HEAD", "--output=x", "v11.2.0"] {
        assert!(
            matches!(
                extract_schema_from_tag(&repo, name),
                Err(TreeError::MissingRelease { .. })
            ),
            "{name}"
        );
    }
}

#[test]
fn drift_reports_and_pins_the_releases_by_tagging_session() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("qemu");
    std::fs::create_dir_all(repo.join("qapi")).unwrap();
    git(&repo, &["init", "-q"]);
    let at = |date: &str, args: &[&str]| {
        let output = git_command(&repo, args)
            .envs([("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date)])
            .envs([("GIT_AUTHOR_NAME", "T"), ("GIT_COMMITTER_NAME", "T")])
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    let commit = |schema: &str, other: &str, date: &str| {
        std::fs::write(repo.join("qapi/qapi-schema.json"), schema).unwrap();
        std::fs::write(repo.join("README"), other).unwrap();
        git(&repo, &["add", "-A"]);
        at(date, &["commit", "-qm", "release"]);
        git(&repo, &["rev-parse", "HEAD"])
    };
    let tag = |name: &str, date: &str| {
        at(date, &["tag", "-a", "-m", name, name]);
    };
    let day = |n: u32, time: &str| format!("2026-11-{n:02}T{time}Z");
    // v1.0.0 and v1.1.0 pinned, v1.1.0 at the wrong commit; v1.0.1 a
    // backport with the schema of v1.0.0; v2.0.0 the newest pin; v2.0.1 a
    // new baseline tagged with v1.0.1, and v2.0.2 a day later; v1.2.0
    // pinned but not in the tree, and an rc that is not a release.
    let v100 = commit("{}", "a", &day(1, "10:00:00"));
    tag("v1.0.0", &day(1, "10:00:00"));
    let v101 = commit("{}", "b", &day(2, "10:00:00"));
    let v110 = commit("{ 'a': 1 }", "b", &day(3, "10:00:00"));
    tag("v1.1.0", &day(3, "10:00:00"));
    let v200 = commit("{ 'a': 2 }", "b", &day(4, "10:00:00"));
    tag("v2.0.0", &day(4, "10:00:00"));
    let v201 = commit("{ 'a': 3 }", "b", &day(5, "10:00:00"));
    git(&repo, &["checkout", "-q", &v101]);
    tag("v1.0.1", &day(28, "10:00:00"));
    git(&repo, &["checkout", "-q", &v201]);
    tag("v2.0.1", &day(28, "10:00:16"));
    tag("v2.1.0-rc0", &day(28, "10:00:30"));
    let v202 = commit("{ 'a': 3 }", "c", &day(29, "10:00:00"));
    tag("v2.0.2", &day(29, "10:00:00"));
    let lock = format!(
        "# header\nv1.0.0 {v100}\nv1.1.0 {}\nv1.2.0 {v110}\nv2.0.0 {v200}\n",
        "0".repeat(40)
    );
    let pins = parse_pinned_versions(&lock).unwrap();
    let drift = drift(&repo, &pins);
    let report = drift.to_string();
    assert_eq!(drift.moved, [("v1.1.0".into(), "0".repeat(40), v110)]);
    assert_eq!(drift.absent, ["v1.2.0"]);
    assert!(!drift.covers_pinned_era());
    let sessions: Vec<Vec<_>> = drift
        .sessions()
        .iter()
        .map(|session| {
            session
                .iter()
                .map(|r| {
                    (r.tag.as_str(), r.kind, r.after.as_str(), r.schema_changed)
                })
                .collect()
        })
        .collect();
    assert_eq!(
        sessions,
        [
            vec![
                ("v1.0.1", Kind::Backport, "v1.0.0", false),
                ("v2.0.1", Kind::Baseline, "v2.0.0", true),
            ],
            vec![("v2.0.2", Kind::Baseline, "v2.0.1", false)],
        ]
    );
    assert!(report.contains("\"Pin QEMU 1.0.1 and 2.0.1\""), "{report}");
    assert!(report.contains("\"Pin QEMU 2.0.2\""), "{report}");
    assert!(
        report.contains(&format!(
            "v1.0.1 {v101} backport after v1.0.0, schema unchanged"
        )),
        "{report}"
    );
    let releases: Vec<_> = drift.unpinned.iter().collect();
    let written = insert_pins(&lock, &releases);
    assert!(written.starts_with("# header\n"));
    let tags: Vec<_> = parse_pinned_versions(&written)
        .unwrap()
        .into_iter()
        .map(|pin| (pin.tag, pin.commit))
        .collect();
    assert_eq!(
        tags.iter().map(|(tag, _)| tag.as_str()).collect::<Vec<_>>(),
        ["v1.0.0", "v1.0.1", "v1.1.0", "v1.2.0", "v2.0.0", "v2.0.1", "v2.0.2"]
    );
    assert!(tags.contains(&("v2.0.2".into(), v202)));
}

// ── Grammar eras ──

#[test]
fn release_1_1_schema_uses_the_type_keyword() {
    let count = release("v1.1.0").definitions;
    assert!(count > 30, "expected more than 30 definitions, got {count}");
}

#[test]
fn release_2_1_schema_has_events_across_included_files() {
    let version = parse_version_tag("v2.1.0").unwrap();
    let schemas = extract_schema_from_tag(&qemu_root(), "v2.1.0").unwrap();
    let entry = find_schema_entry(schemas.path()).unwrap();
    assert!(read_schema_with_version(&entry, Some(version)).unwrap().len() > 1);
    assert!(parse_tree(&entry, version).unwrap().events > 0);
}

#[test]
fn release_2_5_schema_has_alternates() {
    assert!(release("v2.5.0").alternates > 0);
}

#[test]
fn release_4_0_schema_has_pragmas_and_conditions() {
    let summary = release("v4.0.0");
    assert!(summary.pragmas > 0 && summary.conditional > 0, "{summary:?}");
}

#[test]
fn release_10_2_schema_has_only_flat_unions() {
    let summary = release("v10.2.0");
    assert_eq!(summary.simple_unions, 0);
    assert!(summary.definitions > 500, "{summary:?}");
}
