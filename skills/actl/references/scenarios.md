# Scenarios

A scenario is a TOML file with steps in one session. The same file can test an agent of each protocol.

```toml
name = "finds the drafts"
protocol = "acp"
protocol_version = "2"
timeout = "60s"

[target]
connect_file = "../app/acp-server.json"

[session]
cwd = "."
allow = { read = true }
settings = { surface = "map" }

[[step]]
prompt = "Which drafts are open?"
expect = [
  { outcome = "completed" },
  { tool_called = "list_drafts" },
  { text_matches = "(?i)draft" },
  { within = "30s" },
]

[[step]]
prompt = "Delete the first one."
answers = ["reject_once"]
expect = [{ question = "Delete" }, { tool_not_called = "delete_draft" }]

[[step]]
call = { method = "session/list" }
expect = [{ result = { at = "/sessions/0/sessionId" } }]
```

Run it with `actl test file.toml`. Give `--on <protocol>`, `--url` or `-- <command>` to run it against another agent. Add `--format junit` for a CI system.

A question that ends a turn (`needs_input`, in A2A and AG-UI) gets its answer from the next step:

```toml
[[step]]
prompt = "Book a table."
expect = [{ outcome = "needs_input" }, { question = "Which day?" }]

[[step]]
prompt = "Friday"
expect = [{ outcome = "completed" }]
```

## File

Only `step` is required. `protocol` and `target` can come from the command line.

| Field | Meaning |
|---|---|
| `target` | One of `url`, `command` (a list) and `connect_file`. Also `bearer_env`, `header_env`, and `env` for a command. |
| `session.id` | A session to continue. |
| `session.allow` | `permissions`, `read`, `write`, `commands`. Each one is false by default. |
| `session.settings` | Config options of ACP. |
| `session.binding` | `jsonrpc` or `rest`, for A2A. |
| `session.tools`, `session.state` | Tools of the client and the first shared state, for AG-UI. |

A relative path starts at the folder of the file.

## Step

A step has either `prompt` or `call`.

| Field | Meaning |
|---|---|
| `answers` | Answers for the permission requests inside the turn (ACP), in order: an option id, kind or name. An answer that no question uses, or that is no option of the question, is a failure. |
| `cancel_on` | Cancels the turn at the first `started`, `text` or `tool` event. |
| `timeout` | For example `500ms`, `30s` or `2m`. After a timeout, the next steps run only where the step expects it with `error = "timeout"`. |

## Expectations

`contains`, `lacks` and `question` look for a part of the text, with the same upper and lower case. Names of tools and artifacts must be equal. For anything wider, use `text_matches` with a regular expression.

| Expectation | Holds where |
|---|---|
| `outcome = "completed"` | The turn ended this way: `completed`, `cancelled`, `failed`, `refused`, `limit`, `needs_input`. |
| `text_contains`, `text_matches`, `text_lacks` | The text of the agent holds, matches or does not hold this. |
| `thought_contains` | A thought holds this. |
| `tool_called`, `tool_not_called`, `tool_failed` | A tool with this name was called, was not, or failed. |
| `question` | The agent asked something that holds this text. |
| `artifact`, `artifact_contains` | An artifact has this name, or this content. |
| `state = { at, equals }` | The shared state has this value at a JSON pointer. |
| `result = { at, equals }` | The result of a `call` has it. |
| `message = { at, equals }` | One message of the step, sent or received, has it. |
| `warning_contains`, `no_warnings = true` | About the warnings of the turn. |
| `error = "timeout"` | The step fails with this error code. |
| `within = "5s"` | The step was this fast. |

Without `equals`, the value must only exist. A turn that fails, is refused or reaches a limit is a failure of the step, unless the step expects that outcome.

A flag of the command line is stronger than the file, and the file is stronger than a profile.

## Good tests of a model

The words of a model change. Test what must not change: the tool that it calls, the outcome, a name or a number in the text, and what it must not do. Use `text_matches` with a wide pattern.
