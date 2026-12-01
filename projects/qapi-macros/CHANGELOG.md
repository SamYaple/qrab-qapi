# Changelog

All notable changes to `qrab-qapi-macros` are recorded here, newest first.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the version numbers follow the policy in the repository's
`docs/versioning.md`.

## 0.2.0

A new minor because `qrab-qapi` 0.2.1 adopts it: the expansion uses
items of `qrab-qapi`'s hidden `__private` module that 0.2.1 adds, and
`qrab-qapi` requires this crate exactly (docs/versioning.md).

- Unions and structs with flattened bases read the JSON object member by
  member and keep only the members that the type, its bases and its
  branches name: the others are parsed and dropped. They read the whole
  object into a `serde_json::Value` tree before, unknown members
  included, and a union copied it twice more for its branch. A union
  now hands its object to the branch instead of copying it.
- Member names and string enum values are read without an allocation
  each when the deserializer can lend the text, as `serde_json` does
  for text without escapes.
- The decode errors that quote a peer's value, an alternate that no
  variant accepts and a flattened struct given no object, show it
  escaped and bounded.

## 0.1.0

The first release.

- The `#[qapi(...)]` attribute of the types that `qrab-qapi-codegen`
  generates for `qrab-qapi`. It expands string enums, alternates, the enums
  of union branches, structs with their flattened bases and unions, and
  command and event types into Serde implementations that check the QEMU
  version lifetime of each type and member against the peer's version, and
  implements `QapiCommand` and `QapiEvent` for commands and events.
- A type or member that the newest pinned release no longer has, or
  deprecates, gets Rust `#[deprecated]` with a note naming the release.
