# Adding a protocol

A protocol is one crate. The other crates know it only through the traits of `actl-core`.

1. Make `crates/actl-<name>` and add it to `[workspace.dependencies]`.
2. Put the official schema files in `schemas/<name>/<version>/`, and add their source and hash to `schemas/README.md`.
3. Implement `Protocol`:
   - `versions` lists each version with its transports. The newest comes first, and at least one is stable.
   - `connect` returns an `Agent` for a target.
   - `checks` and `faults` list the rules, and `mock_app` serves the mock agent. `mock_stdio` is only for a protocol with stdio.
4. Implement `Agent`. Map each message to an `Event` of `actl-core`. A message with no neutral meaning becomes `Event::Other`, and something that a developer should know becomes `Event::Warning`. The last event of a turn is `Event::Ended`.
5. Add one line to `crates/actl/src/registry.rs`.
6. Add `skills/actl/references/<name>.md`, and its line in `crates/actl/src/commands/skill.rs`.
7. Add interop tests with an implementation of another author in `tests/interop/`.

The tests in `crates/actl/tests/` read the registry, so they cover the new protocol at once. `matrix.rs` runs each kind of turn, and `faults.rs` fails until each check has a fault that proves it.

## Transports

`actl-core` has stdio (`stdio.rs`), WebSocket (`websocket.rs`), and HTTP with server-sent events (`http.rs`, `sse.rs`). A connection that carries one message at a time is a `Duplex`. A transport that only one protocol has, such as the streamable HTTP of ACP, stays in the crate of that protocol.

## Rules

- Do not build the client on an official SDK. An SDK hides or repairs the bad messages that this tool must show.
- A credential goes only to the host that the user named.
- Nothing is allowed to an agent without a flag of the user.
