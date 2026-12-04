# Testing

The default workspace members (`qrab-qapi-core`, `qrab-qapi-macros`,
`qrab-qapi` and `qrab-qapi-protocol`) build from the checked-in generated sources. Their tests
need no QEMU checkout, Python, KVM, root privileges or network:

```sh
cargo test --locked
cargo clippy --locked -p qrab-qapi-macros -p qrab-qapi -p qrab-qapi-protocol --all-targets \
  --no-deps -- -D warnings
```

The timeout fault tests use Tokio's test clock or short explicit deadlines.

The tests of `qrab-qapi-protocol` run every kind of client in one build: in
this workspace its tests turn on all of its features. The mock-session tests
drive the Tokio clients. `tests/blocking.rs` and `tests/async_io.rs` drive
the blocking and the async-io clients against scripted peers on socket
pairs, the async-io ones on smol with an executor per test, so that a busy
driver cannot delay another test's deadline. `tests/connect.rs` connects
each kind of client to a listener whose backlog is full, and to an abstract
socket name. `tests/deadlines.rs` floods each kind of client from a thread
that sends until the client closes, and checks that its handshake, its calls
and its wait for an event still return at their deadline.

Each test target names the features it needs (`required-features`), since
the published package has no workspace to turn them on. There,
`cargo test --all-features` runs them all, and any other feature set runs
the targets that it can build.

## Generator and regeneration check

Parser and generator changes have a separate check:

```sh
bash contrib/check-qapi.sh
```

It requires Git, Python 3.14 or newer (the oracle tests import old releases'
Python 2 lexers, which parse only since PEP 758) and the initialized
`vendor/qemu` submodule with the release tags pinned in
`projects/qapi-codegen/qemu-versions.lock`. It runs strict Clippy
on all five crates, the generated sources included, and on
`qrab-qapi-protocol` with no feature and with each of its features alone,
compares
definition coverage with QEMU's own parser, tests the generator, and
regenerates QMP and QGA to verify the checked-in outputs byte for byte. It also
builds the API documentation with warnings treated as errors, in both the
default and the `schema-docs` mode.

For an explicit scan of every schema-era stable release tag present in
`vendor/qemu` up to the pinned baseline, independent of the normal locked input
selection:

```sh
cargo test --locked --release -p qrab-qapi-codegen --test mirrored_releases \
  -- --ignored --nocapture
```

It lowers QMP inputs from 1.0 and QGA inputs from 0.15, including historical
four-component release tags.

## Live QEMU smoke tests

The default suite leaves the real-QEMU smoke tests ignored. Run them
explicitly against an installed binary, or a locally built current release:

```sh
QRAB_TEST_QEMU=/path/to/qemu-system-x86_64 \
  cargo test --locked -p qrab-qapi-protocol --test live_qemu -- --ignored --nocapture
```

It uses `-machine none -accel tcg` and a temporary QMP socket: no KVM, guest
image, network download or root privileges. It checks the greeting, typed
query-version/query-status, query-commands against generated metadata, typed
query-qmp-schema decoding, concurrent and OOB commands, the refusal of a
command that QEMU did not list, and clean quit. Both compact and pretty monitor output are tested through `-mon`.
If the binary advertises QEMU 11.1's `monitor-qmp` object, the same checks
also run through that frontend. A second test starts QEMU with
`--preconfig`: the command list arrives before the machine exists, and with
`probe_commands` off QEMU itself refuses an unknown command.

Two more tests of the same file run the blocking and the async-io client
against a QEMU started paused (`-S`): the version, the command list, a
descriptor passed with `getfd`, `cont` and its `RESUME` event, and `quit`
with its `SHUTDOWN` event and the closure of the connection. The blocking
one also decodes the schema and checks the refusal of a command that QEMU
did not list. The async-io one also pipelines commands and sends one out of
band.

A minimal build of the baseline, `vendor/qemu`, for this test is:

```sh
v=$(awk '!/^#/ && NF {t = $1} END {print substr(t, 2)}' \
  projects/qapi-codegen/qemu-versions.lock)
mkdir -p "target/qemu-$v"
cd "target/qemu-$v"
../../vendor/qemu/configure --target-list=x86_64-softmmu \
  --without-default-features --without-default-devices --enable-tcg \
  --disable-docs --disable-werror
ninja -j 8 qemu-system-x86_64
```

The real guest-agent test uses a private Unix listener, temporary files and an
explicit RPC allowlist. It checks sync, guest-info, ping, a typed 2 MiB file
read and typed guest-exec/status:

```sh
# Include --enable-guest-agent in the QEMU configure command above.
ninja -C "target/qemu-$v" -j 8 qga/qemu-ga
QRAB_TEST_QGA="$PWD/target/qemu-$v/qga/qemu-ga" \
  cargo test --locked -p qrab-qapi-protocol --test live_qga -- --ignored --nocapture
```

It runs as the current user and reads no host agent configuration.
