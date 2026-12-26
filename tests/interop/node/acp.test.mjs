// ACP: our client with the official Rust agent, and our mock with acpx and the
// official TypeScript client.
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import * as v1 from "@agentclientprotocol/sdk";
import * as v2 from "@agentclientprotocol/sdk/experimental/v2";
import { createHttpStream } from "@agentclientprotocol/sdk/experimental/http-client";
import { createWebSocketStream } from "@agentclientprotocol/sdk/experimental/ws-client";
import WebSocket from "ws";

import { ACPX, ACTL, PEERS, actl, check, mock, run, start } from "./lib.mjs";

const AGENT = join(PEERS, "acp-agent");

// Rules that the official Rust SDK 5.10.0 does not keep. A new entry here needs
// a look at the specification first.
const KNOWN = {
  // Its router gives version 0 to the agent of version 1, which accepts it.
  2: ["acp.initialize.unsupported"],
  1: [],
  http: ["acp.http.session_header", "acp.http.session_stream"],
};

for (const version of ["1", "2"]) {
  test(`actl works with the official agent, version ${version}`, async (t) => {
    const url = await start(t, AGENT, ["--http"]);
    const ways = {
      stdio: { flags: [], command: ["--", AGENT] },
      websocket: { flags: ["--url", url.replace("http", "ws")], command: [] },
      http: { flags: ["--url", url], command: [] },
    };
    for (const [name, { flags, command }] of Object.entries(ways)) {
      const agent = ["acp", "--protocol-version", version, ...flags];
      const said = actl("prompt", ...agent, "echo one", "echo two", "--format", "quiet", ...command);
      assert.equal(said.out, "one\ntwo\n", `${name} ${said.err}`);
      const { failed } = check(...agent, "--prompt", "echo ok", ...command);
      const known = [...KNOWN[version], ...(name === "http" ? KNOWN.http : [])].sort();
      assert.deepEqual(failed, known, name);
    }
  });
}

test("actl serves the files, the commands and the questions of the official agent", () => {
  const cwd = mkdtempSync(join(tmpdir(), "actl-"));
  const allow = "read,write,commands,permissions";
  const args = ["prompt", "acp", "tool_calls", "--cwd", cwd, "--allow", allow, "--format", "json"];
  const { out } = actl(...args, "--", AGENT);
  const [turn] = JSON.parse(out).turns;
  assert.equal(turn.outcome, "completed");
  assert.deepEqual(turn.tools.map((tool) => tool.status), ["done", "done"]);
});

test("acpx talks to the mock on stdio, and to remote agents through the bridge", async (t) => {
  const urls = await mock(t, "acp");
  const cwd = mkdtempSync(join(tmpdir(), "actl-"));
  const agents = [
    `${ACTL} mock acp --stdio`,
    `${ACTL} bridge acp --url ${urls.websocket}`,
    `${ACTL} bridge acp --url ${urls.http}`,
  ];
  for (const agent of agents) {
    const acpx = async (...args) => {
      const { code, out } = await run(ACPX, ["--agent", agent, "--cwd", cwd, ...args]);
      assert.equal(code, 0, `${agent} ${out}`);
      return out;
    };
    assert.match(await acpx("--format", "quiet", "exec", "hello"), /Echo: hello/);
    assert.match(await acpx("exec", "tool"), /search[^]*I found 3 results\./);
    assert.match(await acpx("--approve-all", "exec", "ask"), /You chose yes\./);
  }
});

const streams = {
  websocket: (urls) => createWebSocketStream(urls.websocket, { WebSocket }),
  http: (urls) => createHttpStream(urls.http),
};

for (const [name, open] of Object.entries(streams)) {
  test(`the official TypeScript client talks to the mock on ${name}`, async (t) => {
    const urls = await mock(t, "acp");
    const permission = { outcome: { outcome: "selected", optionId: "yes" } };
    const prompt = (sessionId, text) => ({ sessionId, prompt: [{ type: "text", text }] });

    // Version 1: the answer to the prompt is the end.
    let text = "";
    const first = v1
      .client({ name: "interop" })
      .onRequest(v1.methods.client.session.requestPermission, () => permission)
      .onNotification(v1.methods.client.session.update, ({ params: { update } }) => {
        if (update.sessionUpdate === "agent_message_chunk") text += update.content.text;
      });
    await first.connectWith(open(urls), async (ctx) => {
      await ctx.request(v1.methods.agent.initialize, { protocolVersion: 1, clientCapabilities: {} });
      const session = await ctx.request(v1.methods.agent.session.new, { cwd: "/", mcpServers: [] });
      const send = (t) => ctx.request(v1.methods.agent.session.prompt, prompt(session.sessionId, t));
      assert.equal((await send("ask")).stopReason, "end_turn");
      assert.equal(text, "You chose yes.");
      const cancelled = send("wait");
      await ctx.notify(v1.methods.agent.session.cancel, { sessionId: session.sessionId });
      assert.equal((await cancelled).stopReason, "cancelled");
    });

    // Version 2: the idle state is the end.
    text = "";
    let ended = () => {};
    const second = v2
      .client({ name: "interop" })
      .onRequest(v2.methods.client.session.requestPermission, () => permission)
      .onNotification(v2.methods.client.session.update, ({ params: { update } }) => {
        if (update.sessionUpdate === "agent_message_chunk") text += update.content.text;
        if (update.sessionUpdate === "state_update" && update.state === "idle") {
          ended(update.stopReason);
        }
      });
    await second.connectWith(open(urls), async (ctx) => {
      await ctx.request(v2.methods.agent.initialize, {
        protocolVersion: 2,
        info: { name: "interop", version: "1.0.0" },
      });
      const { sessionId } = await ctx.request(v2.methods.agent.session.new, { cwd: "/" });
      const send = async (t) => {
        const end = new Promise((resolve) => (ended = resolve));
        await ctx.request(v2.methods.agent.session.prompt, prompt(sessionId, t));
        return end;
      };
      assert.equal(await send("ask"), "end_turn");
      assert.equal(text, "You chose yes.");
      const cancelled = send("wait");
      await ctx.notify(v2.methods.agent.session.cancel, { sessionId });
      assert.equal(await cancelled, "cancelled");
    });
  });
}
