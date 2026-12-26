# CLAUDE.md

This file gives rules for coding agents that work in this repository.

## Rules

- Write comments, documents and messages in Simplified Technical English (ASD-STE100).
- Do not add comments to markdown files.
- A source or test file has at most 1000 lines.
- Do not add benchmarks.
- Before a job is done, a review agent reads the code, and a test agent proposes and reviews the tests.
- A pull request describes features and their value to a user, with no attribution line.
- A merge needs the tests (`gate`) and CodeQL with no new alert. Fix the cause of an alert in the code. Do not dismiss it.
- `actl` supports macOS and Linux only. Do not add code, tests or CI jobs for another system.

## Commands

- `cargo nextest run --workspace` runs the tests. `cargo test` has no time limit for one test, so do not use it as a check.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` must be clean.
- `tests/interop/run.sh` runs `actl` against programs that we did not write. It needs Node, uv and a network.

## Structure

- `crates/actl-core` holds the interface of a protocol, the transports, and the scenario, check and mock engines. It names no protocol.
- `crates/actl-acp`, `crates/actl-a2a` and `crates/actl-agui` hold one protocol each: client, versions, checks and mock.
- `crates/actl` is the program. `src/registry.rs` lists the protocols.
- `schemas/` holds official schema files. Never edit one. `docs/adding-a-version.md` tells how to replace one.

## Design rules

- `actl` owns its wire layer. The official SDKs are test peers only, because an SDK hides or repairs the bad messages that this tool must show and send.
- A difference between versions stays in the crate of its protocol.
- Each conformance check has a fault of the mock that it must find. `crates/actl/tests/faults.rs` proves this for each check.
- Text from the other side is read with `actl_core::json::read`, which has limits. `serde_json::from_*` is only for files of this repository and of the user.
- Nothing waits for the keyboard. Each error has a stable code and, where it helps, a hint with the next step.
- An agent gets no permission, file or terminal access without a flag of the user.
- Tests wait for a state. They use no fixed sleep, and the system assigns each port.
