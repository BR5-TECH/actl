# Mock agent

`actl mock <protocol>` serves a scripted agent on a free loopback port. The first line that it prints is JSON:

```json
{"actl":1,"protocol":"acp","urls":{"http":"http://127.0.0.1:50123/acp","websocket":"ws://127.0.0.1:50123/acp"}}
```

It runs until it is stopped. `actl mock acp --stdio` speaks on stdin and stdout. `--bearer-env NAME` makes it require a token. `--protocol-version` limits the versions that it accepts.

With no script, the first word of a prompt selects what happens: `think`, `tool`, `broken` (a tool that fails), `ask` (a question with options), `input` (an open question), `artifact`, `state`, `fail`, `wait` (until a cancel), and `drop` (closes the connection). It repeats any other prompt.

## Script

```toml
[[turn]]
when = "(?i)weather"
do = [
  { think = "I need the place." },
  { ask = { text = "Which city?" } },
  { tool = { name = "forecast", input = { days = 1 }, output = "rain" } },
  { say = "It rains in {answer}." },
]

[[turn]]
do = [{ say = "This answers the first other prompt." }]
```

- `when` is a regular expression on the prompt. In A2A it is tested on the id of the message too. A turn with `when` can play many times. The turns without it play one time each, in order.
- `{prompt}` and `{answer}` are replaced in `say` and `think`.
- The steps are `say`, `think`, `tool`, `ask`, `artifact`, `state`, `fail`, `wait_for_cancel = true`, `drop = true`, and `raw`, which sends an exact message.
- A tool with `error` in place of `output` fails. In AG-UI, a tool with neither is a tool of the client: the run ends, and `{answer}` is the result that the client sends.
- An `ask` ends the turn in A2A and AG-UI, and the next prompt is the answer. In ACP, an `ask` with options waits in the turn as a permission request.
- An `artifact` has a `name` and one of `text`, `data`, `url` and `base64`, with an optional `media_type`.
- `reply = "text"` as the first step answers with a message and no task. Only A2A has this.
- A step that a protocol does not have is left out. A2A has no thoughts, tool calls or state. ACP has no state.

## Faults

`actl mock <protocol> --fault <id>` breaks one rule of the protocol. `actl protocols --faults` lists them. Use a fault to see that a client survives the mistake, or that `actl check` finds it.
