# Changelog

All notable changes to `qrab-qapi-core` are recorded here, newest first.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the version numbers follow the policy in the repository's
`docs/versioning.md`.

## Unreleased

- The package ships `LICENSE-docs`, the CC-BY-4.0 licence that
  `NOTICE` cites for the documentation and that no package held
  before.

## 0.1.1

- `VersionParseError`'s message quotes at most 512 bytes of the refused
  version, with a count of the bytes left out, instead of the whole
  string, which a guest agent chooses and can make as long as a reply.
- `parse_qga_version` splits a version into at most five parts, so a
  version of a million dots no longer becomes a million slices. It
  accepts and refuses the same strings as before.
- A hidden `Bounded`, which formats those messages, and which
  `qrab-qapi` 0.2.1 and `qrab-qapi-protocol` 0.2.2 use for theirs.

## 0.1.0

The first release, with the runtime that `qrab-qapi` 0.1.0 held itself.
`qrab-qapi` re-exports it at the same paths.

- The traits `QapiCommand`, `PreconfigSafe` and `QapiEvent`.
- The version contexts: `with_version`, `set_qemu_version`,
  `scoped_qemu_version`, `qemu_version`, and `to_value` with its
  `EncodeError`.
- `unavailable_error` and `unavailable_type_message`, which a hand-written
  `Serialize` or `Deserialize` of a version-gated value reports. In
  `qrab-qapi` 0.1.0 they were hidden helpers of its `#[qapi]` attribute.
- `parse_qga_version` and its `VersionParseError`.
