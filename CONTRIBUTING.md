# Contributing to qrab-qapi

Thank you for your interest in qrab-qapi. This guide covers the checks to
run, the rules for generated code, the pull request flow, commit signing and
the Developer Certificate of Origin (DCO) sign-off. qrab-qapi is a subproject
of [qrab](https://github.com/qrab-dev/qrab) and follows its governance and
contribution policies; this file adapts them to these crates. Everyone who
takes part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Reporting bugs and requesting features

Use this repository's GitHub issues and pick the bug report or feature
request template.

- For a bug, include the crate and its version or commit, the QEMU (or
  `qemu-ga`) version of the peer, what you did, what you expected and what
  happened. A minimal program or a QMP/QGA transcript helps most. Remove
  secrets, tokens and private addresses first.
- For a feature, describe the problem you want solved before the solution
  you have in mind. For a larger change, such as a new public API or a change
  to the generated representation, open an issue to agree on the design
  before writing the code.

**Do not report security vulnerabilities in public issues.** Follow
[SECURITY.md](SECURITY.md).

## Build and test

You need:

- A Rust toolchain from [rustup](https://rustup.rs/), Rust 1.88 or newer,
  with the `rustfmt` and `clippy` components. CI pins a stable toolchain,
  currently 1.97.1, in [.github/workflows/ci.yml](.github/workflows/ci.yml).
- Optionally [cargo-deny](https://github.com/EmbarkStudios/cargo-deny), for
  the dependency license check, and
  [cargo-semver-checks](https://github.com/obi1kenobi/cargo-semver-checks),
  for the API compatibility check.
- For generator work: Git, Python 3.14 or newer, and the `vendor/qemu`
  submodule with its release tags (see below).

The default workspace members (`qrab-qapi-core`, `qrab-qapi-macros`,
`qrab-qapi` and `qrab-qapi-protocol`) build from the checked-in generated sources and need
no QEMU source, Python, KVM, root privileges or network access. From the
repository root, these are the checks CI runs:

```sh
cargo xfmt --check
cargo clippy --locked --workspace --all-targets --no-deps -- -D warnings
cargo test --locked
cargo deny --locked check licenses
bash contrib/check-qapi.sh
```

Format with `cargo xfmt`, an alias in `.cargo/config.toml` for `cargo fmt`
with the repository's import style: the imports of each crate merged into
one `use`, and all of them sorted as one group. `rustfmt.toml` sets 80
columns, with rustfmt's widest heuristics for what fits them. CI checks the
formatting with `cargo xfmt --check`.

`contrib/check-qapi.sh` runs the checks that need the QEMU source:

- the generator tests
- the regeneration of QMP and QGA, compared byte for byte with the
  checked-in sources
- a `--schema-docs` regeneration, which may differ only in documentation
  lines, and the documentation of `qrab-qapi` built with it, which carries
  schema prose only with both the `schema-docs` feature and
  `QRAB_QAPI_SCHEMA_DOCS`
- strict Clippy on all five crates, the generated sources included, and
  on `qrab-qapi-protocol` without its default features, and the tests of
  the other crates
- the API documentation of all five crates, with warnings treated as errors

It needs the QEMU source, the `vendor/qemu` submodule, with the release
tags pinned in
[`projects/qapi-codegen/qemu-versions.lock`](projects/qapi-codegen/qemu-versions.lock),
fetched as [docs/codegen.md](docs/codegen.md#inputs) shows. CI gives it only
those tags; the scheduled `qemu-releases` workflow reports newer releases.

### Minimum Rust version and API compatibility

Two more jobs of the `ci` workflow check what a release promises. They
are not required checks.

- `msrv` type-checks every crate of the workspace, with all of its
  targets, on the oldest Rust the crates declare: `rust-version` in the
  root [Cargo.toml](Cargo.toml), currently 1.88. Raising it is a
  deliberate change of its own.

  ```sh
  rustup toolchain install 1.88 --profile minimal
  cargo +1.88 check --locked --workspace --all-targets
  ```

- `semver` runs `cargo-semver-checks` on the library crates through
  [`contrib/check-semver.sh`](contrib/check-semver.sh). It compares each
  crate with its last release in the history of the pull request's base:
  the crate's newest tag `<package>-v<version>`, or before it has one,
  `v0.1.0`, which released the first four crates together. A change that
  breaks a crate's public API since its last release fails unless the
  crate's version has the bump that the change needs: before 1.0, the
  minor version for a breaking change
  ([docs/versioning.md](docs/versioning.md) has the bump rule).
  `qrab-qapi-macros` is a proc-macro crate, which cargo-semver-checks
  cannot check, and `qrab-qapi` is checked without the `schema-docs`
  feature, which changes only the documentation. A crate that its last
  release does not have yet is skipped. cargo-semver-checks does not
  follow re-exports from other crates, so `qrab-qapi-core`'s own check
  covers the runtime that `qrab-qapi` re-exports. Nor does
  cargo-semver-checks detect every breaking change yet, such as a changed
  type of a public field or a new "removed in QEMU X" mark, so review the
  API as well. The script also fails changed generated sources whose
  generator or lock kept the released `qrab-qapi-codegen` version.

  ```sh
  cargo install --locked cargo-semver-checks@0.51.0
  bash contrib/check-semver.sh origin/main
  ```

Tests against real QEMU binaries are opt-in and not part of CI;
[docs/testing.md](docs/testing.md) explains how to run them. Run them when
you change protocol behaviour, and say in the pull request which QEMU
version you tested against.

## Generated sources are outputs

`projects/qapi/src/generated/` (QMP) and `projects/qapi/src/qga/` (QGA) are
generated by `qrab-qapi-codegen`. **Do not edit them by hand. Change the
parser, IR, generator or macros, then regenerate**:

```sh
cargo run --release --locked -p qrab-qapi-codegen -- vendor/qemu \
  --output-dir projects/qapi/src/generated
cargo run --release --locked -p qrab-qapi-codegen -- vendor/qemu --qga \
  --output-dir projects/qapi/src/qga
```

Commit the regenerated output together with the change that produced it, so
every commit passes the byte-for-byte check in `contrib/check-qapi.sh`.
Never commit output generated with `--schema-docs` or built with the
`schema-docs` feature and `QRAB_QAPI_SCHEMA_DOCS`: it contains QEMU's
GPL-2.0-or-later documentation text (see [NOTICE](NOTICE)). Generator
internals, the compatibility policy and the correctness rules are in
[docs/codegen.md](docs/codegen.md).

### New QEMU releases

Every stable QEMU release is pinned, and a new baseline's trees are
regenerated and committed with its pin, as
[docs/codegen.md](docs/codegen.md#new-qemu-releases) describes. Only the
Inputs of docs/codegen.md and the summary in [README.md](README.md) name
the baseline.

### Protocol changes

Target the current QEMU baseline in `qrab-qapi-protocol` changes;
compatibility work for older peers is deferred. Keep the protocol tests
self-contained: they use the bounded mock servers and must not need KVM,
systemd, a guest image or network downloads. [docs/protocol.md](docs/protocol.md)
describes the client behaviour that tests and changes must preserve.

## Dependencies and licensing

The crates are licensed under the [Apache License 2.0](LICENSE) and the
documentation under [CC-BY-4.0](LICENSE-docs). Contributions are accepted
under the same licenses.

New Cargo dependencies must use a license on the
[CNCF allowed third-party license list](https://github.com/cncf/foundation/blob/main/policies-guidance/allowed-third-party-license-policy.md).
`cargo deny --locked check licenses` enforces this with [deny.toml](deny.toml);
do not widen its allow list. A dependency that needs a license exception is
discussed in an issue first.

## Pull request flow

Every change to `main` goes through a pull request, including the
maintainers' own changes. The rules are the qrab project's; its
[review policy](https://github.com/qrab-dev/qrab/blob/main/docs/contributing-review.md)
has the details and the reasoning.

1. **Fork and branch.** Fork `qrab-dev/qrab-qapi` and make your change on a
   branch of your fork, based on the current `main`. Every change comes from
   a fork, the maintainers' own included: no branch other than `main` is
   pushed to this repository.
2. **Sign off every commit** (see below). Signing commits is optional (see
   [Signing commits](#signing-commits)).
3. **Open a pull request** against `main`. Fill in the template: what the
   change does, why, and how you tested it. Keep a pull request to one
   logical change; split unrelated fixes into separate pull requests.
4. **Pass CI.** The `ci` workflow runs the required jobs `fmt`, `clippy`,
   `test`, `cargo-deny` and `check-qapi`, and the `DCO` check verifies every
   commit's sign-off. `check-qapi` needs the QEMU source and takes longer
   than the others. The `msrv` and `semver` jobs (see
   [above](#minimum-rust-version-and-api-compatibility)) run as well. The
   branch must sit on top of the current `main`, so that `main` can be
   fast-forwarded to it.
5. **Get a code owner's review.** A maintainer listed in
   [.github/CODEOWNERS](.github/CODEOWNERS) must approve the latest push, and
   every review thread must be resolved. Pushing new commits dismisses
   earlier approvals.
6. **Land.** GitHub's merge button is not used. Once the pull request is
   approved and every check is green, a maintainer fast-forwards `main` to
   its head with a push authenticated by their hardware security key.
   GitHub marks the pull request merged, and `main` holds exactly the
   commits that were reviewed and tested, with the same SHAs. `main` keeps a
   linear history: merge commits, force pushes and deletion are refused for
   everyone, maintainers included.

Because `main` is fast-forwarded to your branch, each commit lands on `main`
exactly as it is on the branch. Make every commit build and pass the
checks, and tidy the series (squash fixups, reword messages) before it
lands. Address review feedback with new commits or by amending; either is
fine, as long as every commit is signed off. When `main` moves before your
pull request lands, rebase your branch onto it and push again; the new head
needs a fresh approval. Maintainers do not push to your branch. If your
pull request has fallen behind, a maintainer may instead land your commits
rebased onto `main` in a pull request of their own: your authorship,
message and sign-off stay, the maintainer becomes the committer and signs
them, and your pull request is closed with a link to it.

## Signing commits

Signing your commits is optional. If you sign them, use an SSH or GPG key
that you have added to your GitHub account as a signing key
(`git commit -S`, or set `commit.gpgsign`), so that GitHub shows each commit
as Verified; GitHub's guide to
[commit signature verification](https://docs.github.com/en/authentication/managing-commit-signature-verification)
explains the setup. A pull request whose commits carry a signature GitHub
cannot verify does not land; drop or fix such a signature.

The coding agents commit under a maintainer's name. Every commit with that
maintainer as author or committer, and every commit of a pull request that
an app opened, carries that maintainer's security-key signature, which no
agent can make. That includes your commits when a maintainer rebases them.

A signature records who committed a change; the `Signed-off-by` line is your
DCO certification. They are separate, and the DCO sign-off is required
either way.

## Developer Certificate of Origin

qrab-qapi uses the [Developer Certificate of Origin](https://developercertificate.org/)
(DCO) instead of a contributor license agreement. By signing off a commit you
certify that you wrote the change or otherwise have the right to submit it
under the project's licenses.

Sign off by adding a `Signed-off-by` line with your real name and an email
address you can be reached at:

```text
Signed-off-by: Jane Doe <jane@example.com>
```

`git commit -s` adds the line for you. To sign off commits you already made:

```sh
git commit --amend -s --no-edit        # the last commit
git rebase --signoff main              # every commit on your branch
```

Commits made in the GitHub web editor must also be signed off. The `DCO`
check fails on any commit without a sign-off, and a pull request cannot merge
until it passes.

## Commit messages

Commit messages follow the 50/72 rules. The maintainers hold their own
commits to them strictly; for contributions they are recommended.

- Write the subject in the imperative mood ("Add guest-ssh to the QGA
  client", not "Added" or "Adds"), at most 50 characters, starting with an
  uppercase letter, with no trailing period and no `area:` prefix.
- Leave a blank line, then a body that explains what changed and why. The
  diff shows how; the body records the reasoning a reviewer or a later
  reader needs. For a generator change, say what changed in the generated
  output.
- Wrap the body at 72 columns. Only a line that holds a single unbreakable
  token, such as a long URL, path or command, may be longer; put it on a
  line of its own, optionally indented or after a `- ` bullet.
- Use no tabs, trailing whitespace or Markdown `#` headings (git drops lines
  starting with `#` as comments when you edit a message).
- Reference related issues in the body (`Fixes #123`).
- End with your `Signed-off-by` line. The trailers, the `Key: value` lines
  of the last paragraph, are exempt from the 72-column limit.

## AI-assisted contributions

Much of qrab and qrab-qapi is written with coding agents, and AI-assisted
contributions are welcome under the same rules as any other:

- The person who submits a change is responsible for it. Review what a tool
  generated, test it, and make sure you have the right to submit it before
  you sign off. The DCO sign-off is yours, not the tool's.
- Mention significant AI assistance in the pull request description.
- The qrab project's own agents push to a fork and open pull requests as the
  `qrab-dev-agent[bot]` GitHub App, never with a maintainer's credentials.
  Their pull requests take the same path as yours: CI, the DCO check and
  approval by a human code owner. Their commits are signed, and landed, only
  by a maintainer's security key.
- Automated reviewers may leave advisory comments, but they are not code
  owners and never replace the human approval.

The reasons for this policy are in qrab's
[review policy](https://github.com/qrab-dev/qrab/blob/main/docs/contributing-review.md#reviewing-agent-authored-changes).

## Governance

qrab-qapi is governed by the qrab project. Roles, decision making and how to
become a reviewer or maintainer are described in qrab's
[GOVERNANCE.md](https://github.com/qrab-dev/qrab/blob/main/GOVERNANCE.md);
this repository's [GOVERNANCE.md](GOVERNANCE.md) and
[MAINTAINERS.md](MAINTAINERS.md) point there and list who maintains these
crates.
