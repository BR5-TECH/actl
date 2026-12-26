# A2A

- **Address.** Give the base URL of the agent. `actl` reads the card at `/.well-known/agent-card.json` and uses the first address in it that fits. A URL that ends in `.json` is the card itself.
- **Versions.** 1.0 is the default. An agent that offers only 0.3 still works when you name no version. `--protocol-version` fixes one.
- **Bindings.** `--binding jsonrpc` or `--binding rest` selects one. Run `actl check` one time for each, because an agent must behave the same on both.
- **Another host.** If the card names an address on another host, `actl` does not send the token there. Use `--trust-host <host>` where the address is correct.
- **Sessions.** The agent makes the id of the context, so the session shows after the first turn. A `#` in it separates the task that waits for an answer.
- **Calls.** On JSON-RPC, `actl call` sends the method and the parameters as they are: `actl call a2a --url … GetTask '{"id":"…"}'`. On REST, use the names of version 1.0.
- **What it does not show.** A2A has no thoughts and no tool calls, so `tool_called` never holds.
