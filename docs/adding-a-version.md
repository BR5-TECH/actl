# Adding a version

A version stays in the crate of its protocol. No other crate compares version numbers.

1. Put the new schema file in `schemas/<protocol>/<version>/`. Never edit it. Add its source and its hash to `schemas/README.md`.
2. Add a `VersionInfo`. A version that its authors can still change is `Stability::Preview`, so `actl` uses it only on request.
3. Add what differs:
   - ACP: a `Dialect` in its own file, as `v1.rs` and `v2.rs`, and the messages of the mock in `mock/encode.rs`.
   - A2A: a `Codec` in `codec/`. It turns the JSON of its version into the form of 1.0 and back, so the client, the checks and the mock stay the same.
   - AG-UI: the schema file is often enough, because the reader removes what a version does not know. Retired shapes go to `pipeline/compat.rs`.
4. Add the version to the `versions` of each check and each fault that it has.
5. Run `cargo nextest run --workspace`. A check with no fault on the new version fails the test.

## When a preview becomes final

Replace the schema file, change its stability to `Stable`, and put the version before the old one. AG-UI 1.1 is in this state now: its file is the draft at commit `a1a30759`.
