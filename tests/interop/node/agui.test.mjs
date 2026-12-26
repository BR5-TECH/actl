// AG-UI: our client with a server on the official encoder, and our mock with the
// official client.
import assert from "node:assert/strict";
import { test } from "node:test";

import { HttpAgent } from "@ag-ui/client";
import { EventType, PROTOCOL_VERSION } from "@ag-ui/core";
import { RunAgentInputSchema } from "@ag-ui/core/schemas";
import { EventEncoder } from "@ag-ui/encoder";
import express from "express";

import { ACTL, mock, run, serve } from "./lib.mjs";

/** An agent on the official schemas and encoder. */
async function agent(t) {
  const app = express();
  app.use(express.json());
  app.post("/", (request, response) => {
    const parsed = RunAgentInputSchema.safeParse(request.body);
    if (!parsed.success) {
      response.status(400).json({ error: parsed.error.message });
      return;
    }
    const { threadId, runId, messages } = parsed.data;
    const encoder = new EventEncoder({ accept: request.headers.accept });
    response.setHeader("Content-Type", encoder.getContentType());
    const send = (event) => response.write(encoder.encodeSSE(event));
    const text = messages.at(-1).content;
    const { RUN_STARTED, RUN_FINISHED, STATE_SNAPSHOT } = EventType;
    send({ type: RUN_STARTED, threadId, runId, protocolVersion: PROTOCOL_VERSION });
    send({ type: STATE_SNAPSHOT, snapshot: { turns: messages.length } });
    send({ type: EventType.TOOL_CALL_CHUNK, toolCallId: "c", toolCallName: "echo", delta: "{}" });
    send({ type: EventType.TOOL_CALL_RESULT, messageId: "r", toolCallId: "c", content: "done" });
    send({ type: EventType.TEXT_MESSAGE_CHUNK, messageId: runId, delta: "Echo: " });
    send({ type: EventType.TEXT_MESSAGE_CHUNK, delta: text });
    send({ type: RUN_FINISHED, threadId, runId });
    response.end();
  });
  return serve(t, app);
}

test("actl works with a server on the official encoder", async (t) => {
  const url = await agent(t);
  const { code, out } = await run(ACTL, ["prompt", "agui", "--url", url, "one", "two", "--format", "json"]);
  assert.equal(code, 0, out);
  const { turns } = JSON.parse(out);
  assert.deepEqual(turns.map((turn) => turn.text), ["Echo: one", "Echo: two"]);
  assert.deepEqual(turns.map((turn) => turn.warnings), [[], []]);
  assert.equal(turns[0].tools[0].name, "echo");
  assert.ok(turns[1].state.turns > turns[0].state.turns);
  const checked = await run(ACTL, ["check", "agui", "--url", url, "--format", "json"]);
  const failed = JSON.parse(checked.out).checks.filter((c) => c.status === "fail");
  assert.deepEqual(failed, []);
});

for (const version of ["1.0", "1.1"]) {
  // The official client speaks 1.0, so the second case is a newer client-side
  // peer that is absent today. The mock then answers with 1.0.
  test(`the official client talks to the mock that has ${version}`, async (t) => {
    const urls = await mock(t, "agui", "--protocol-version", version, "--protocol-version", "1.0");
    const client = new HttpAgent({ url: urls.http, threadId: "interop" });
    const say = async (text, resume) => {
      if (text) client.addMessage({ id: crypto.randomUUID(), role: "user", content: text });
      return client.runAgent(resume ? { resume } : {});
    };
    const last = () => client.messages.at(-1);

    await say("think");
    assert.equal(last().content, "Then I answer.");
    assert.ok(client.messages.some((m) => m.role === "reasoning"));
    await say("tool");
    const calls = client.messages.flatMap((m) => m.toolCalls ?? []);
    assert.deepEqual(JSON.parse(calls[0].function.arguments), { query: "actl" });
    assert.ok(client.messages.some((m) => m.role === "tool" && m.content === "3 results"));
    await say("state");
    assert.deepEqual(client.state, { count: 2 });

    let interrupts = [];
    client.subscribe({
      onRunFinishedEvent: ({ event }) => {
        interrupts = event.outcome?.interrupts ?? [];
      },
    });
    await say("ask");
    assert.equal(interrupts[0].message, "Delete the file?");
    await say(null, [{ interruptId: interrupts[0].id, status: "resolved", payload: "yes" }]);
    assert.equal(last().content, "You chose yes.");
  });
}
