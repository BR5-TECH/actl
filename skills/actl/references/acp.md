# ACP

- **Versions.** Version 1 is the default. Version 2 is a preview of its authors, so ask for it with `--protocol-version 2`.
- **Transports.** stdio is a part of the protocol. WebSocket and HTTP come from a proposal, and an agent can follow another draft of it.
- **End of a turn.** In version 1 the answer to `session/prompt` is the end. In version 2 that answer only accepts the prompt, and the update `idle` is the end.
- **Files and commands.** An agent of version 1 can ask the client to read and write files and to run commands. This works only with `--allow`, and files stay inside `--cwd`. Version 2 does not have it.
- **Settings.** `--set name=value` sets a config option of the session. The answer to `session/new` lists them: `actl call acp … session/new '{"cwd":"/tmp","mcpServers":[]}'`.
- **Sessions.** `--session <id>` continues a session where the agent can. `actl call acp … session/list` lists them.
- **acpx.** `acpx` starts agents as processes only. `acpx --agent 'actl bridge acp --url <url>' exec "hi"` gives it an agent on WebSocket or HTTP.

A warning `not_json` means that the agent wrote something else than messages on stdout, for example a log line. Send its logs to stderr.
