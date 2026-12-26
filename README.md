# actl

One command line tool to test AI agents over **ACP**, **A2A** and **AG-UI**.

```console
$ actl prompt acp --url ws://127.0.0.1:4000/acp "Which drafts are open?"
[ACP 1] session 0b6e…
[tool] list_drafts (running)
[tool] list_drafts (done)
  output: 3 drafts
Three drafts are open.
[completed] end_turn

$ actl check a2a --url http://127.0.0.1:9999
PASS a2a.card.schema
FAIL a2a.task.cancel_done [MUST]
     rule: CancelTask of a finished task gives TaskNotCancelableError (-32002).
     why:  the agent accepted it. Expected the error -32002
     see:  specification 3.1.5
```

- **Talk to an agent.** Send prompts, and see its text, thoughts, tool calls, questions and artifacts in the same form for each protocol.
- **Check an agent.** Test it against the rules of its protocol. Each failure names the rule, the message that broke it, and the section of the specification.
- **Keep a behaviour.** Write a test file with prompts and expectations, and run it in CI.
- **Test a client.** Serve a scripted agent, which can also break one rule on purpose.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/BR5-TECH/actl/main/install.sh | sh
```

This puts one program into `~/.local/bin` on macOS and Linux, and verifies its checksum. `ACTL_INSTALL_DIR` selects another folder, and `ACTL_VERSION=0.1.0` a fixed version, for example in a CI job. The checksum finds a bad download. To see that an archive comes from this repository, use `gh attestation verify <archive> --repo BR5-TECH/actl`. For Windows, take the archive from the [releases](https://github.com/BR5-TECH/actl/releases).

With Rust, either of these works too:

```sh
cargo binstall --git https://github.com/BR5-TECH/actl actl
cargo install --git https://github.com/BR5-TECH/actl actl
```

The crate with the name `actl` on crates.io is another project.

## Protocols

| Protocol | Versions | stdio | WebSocket | HTTP |
|---|---|---|---|---|
| [ACP](https://agentclientprotocol.com) | 1, 2 (preview) | yes | yes (proposal) | streamable HTTP (proposal) |
| [A2A](https://a2a-protocol.org) | 1.0, 0.3 | | | JSON-RPC, REST |
| [AG-UI](https://docs.ag-ui.com) | 1.0, 1.1 (draft), from before 1.0 | | | server-sent events |

`actl` uses the transports that each protocol defines. It has no gRPC and no push notifications for A2A, and no protobuf for AG-UI.

## Use

Name the protocol, then the agent: a URL, a command after `--`, or a profile.

```sh
actl prompt acp "List the files" --allow read -- my-agent --acp
actl inspect a2a --url https://agent.example.com --bearer-env AGENT_TOKEN
actl call acp --url ws://127.0.0.1:4000/acp session/list
actl check agui --url http://127.0.0.1:8000/agent --no-prompt
actl test tests/*.toml --format junit > report.xml
actl mock acp
```

`--format json` gives one object for a program, `--format wire` each message of the protocol, and `--trace file` a record of all messages with their times.

An agent gets nothing without your flag: `actl` refuses permission requests, and gives no files and no commands. Tokens come from environment variables, and never show in the output.

### Profiles

`actl.toml` in the current folder names the agents that you use often:

```toml
[profile.local]
protocol = "acp"
protocol_version = "2"
target = { connect_file = "app-data/acp-server.json" }
session = { settings = { surface = "map" } }
```

```sh
actl prompt @local "Where are we?"
```

### Test files

```toml
protocol = "acp"

[target]
url = "ws://127.0.0.1:4000/acp"

[[step]]
prompt = "Which drafts are open?"
expect = [
  { outcome = "completed" },
  { tool_called = "list_drafts" },
  { text_matches = "(?i)draft" },
]
```

[Scenarios](skills/actl/references/scenarios.md) has each field. The [mock agent](skills/actl/references/mock.md) has its own scripts.

### With acpx

[acpx](https://github.com/openclaw/acpx) is a client for daily work with coding agents that start as a process. `actl bridge` gives it an agent on WebSocket or HTTP:

```sh
acpx --agent 'actl bridge acp --url ws://127.0.0.1:4000/acp' exec "Where are we?"
```

## For AI agents

The program holds a skill that teaches an agent to use it. The skill always fits the version of the program.

```sh
actl skill install                      # into .claude/skills of this project
actl skill install --dir ~/.agents/skills
```

In Claude Code, the plugin installs in one step:

```
/plugin install actl --marketplace BR5-TECH/actl
```

## How it is tested

- Each conformance check has a fault of the mock agent that it must find, and no other check may find it.
- The client and the mock run against programs of other authors: the official SDKs of the three protocols, acpx, and the official test kit of A2A. The conformance streams of AG-UI are part of the tests.

## Develop

`CLAUDE.md` has the rules and the commands. [Adding a protocol](docs/adding-a-protocol.md) and [adding a version](docs/adding-a-version.md) show where new code goes.

Apache-2.0. `NOTICE` names the schema files of other projects.
