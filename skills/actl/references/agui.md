# AG-UI

- **Address.** Give the URL that takes the POST of a run.
- **Versions.** 1.0 is the default. 1.1 is a draft, so ask for it with `--protocol-version 1.1`. `0.x` is for an agent from before 1.0: the input has no version, and the old `THINKING_*` events are translated.
- **No description.** The protocol has no call that describes an agent, so `inspect` shows nothing about it.
- **Conversation.** The client holds the messages. `--session` continues the thread by its id, but it does not send the old messages again. Give all prompts in one command to test a conversation.
- **Questions.** An interrupt ends the run with `needs_input`. The next prompt answers each open interrupt. If the interrupt asks for an object, write JSON.
- **Tools of the client.** `--tools tools.toml` offers tools with a fixed result. When the agent calls one, `actl` sends the result in a new run.
- **Cancel.** The protocol has no cancel, so `actl` closes the stream.
- **Raw run.** `actl call agui --url … run '{"threadId":"t","runId":"r","messages":[]}'` posts an exact input and prints each event.

```toml
[[tool]]
name = "get_location"
description = "The place of the user"
result = "Berlin"
```

An error `stream_violation` means that the events broke a rule of order, for example text with no start. `truncated_run` means that the stream ended with no `RUN_FINISHED` and no `RUN_ERROR`.
