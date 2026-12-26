// A2A: our client with the official Rust and JavaScript servers, and our mock
// with the official JavaScript client and the official test kit.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

import { Role, TaskState } from "@a2a-js/sdk";
import {
  ClientFactory,
  ClientFactoryOptions,
  DefaultAgentCardResolver,
  JsonRpcTransportFactory,
  RestTransportFactory,
} from "@a2a-js/sdk/client";
import { duplicateInterfacesForLegacy } from "@a2a-js/sdk/compat/v0_3";
import { AgentEvent, DefaultRequestHandler, InMemoryTaskStore } from "@a2a-js/sdk/server";
import {
  UserBuilder,
  agentCardHandler,
  jsonRpcHandler,
  restHandler,
} from "@a2a-js/sdk/server/express";
import express from "express";

import { PEERS, TCK, TCK_SCRIPT, actl, check, mock, run, serve, start } from "./lib.mjs";

const textPart = (value) => ({
  content: { $case: "text", value },
  metadata: undefined,
  filename: "",
  mediaType: "text/plain",
});

/** An agent that repeats the message, on the official JavaScript SDK. */
class Echo {
  #waiting = new Map();

  async execute({ userMessage, taskId, contextId, task }, bus) {
    const status = (state, text) => ({
      state,
      timestamp: new Date().toISOString(),
      message: text && {
        role: Role.ROLE_AGENT,
        messageId: randomUUID(),
        parts: [textPart(text)],
        taskId,
        contextId,
        extensions: [],
        metadata: {},
        referenceTaskIds: [],
      },
    });
    const update = (state, text) =>
      bus.publish(
        AgentEvent.statusUpdate({ taskId, contextId, status: status(state, text), metadata: {} }),
      );
    const submitted = status(TaskState.TASK_STATE_SUBMITTED);
    const fresh = { id: taskId, contextId, status: submitted, artifacts: [], history: [userMessage] };
    bus.publish(AgentEvent.task(task ?? fresh));
    const text = userMessage.parts.map((p) => p.content?.value ?? "").join("");
    if (text.startsWith("Count")) {
      update(TaskState.TASK_STATE_WORKING, "one");
      await new Promise((stop) => this.#waiting.set(taskId, stop));
      update(TaskState.TASK_STATE_CANCELED);
      return;
    }
    update(TaskState.TASK_STATE_WORKING, `Echo: ${text}`);
    update(TaskState.TASK_STATE_COMPLETED);
  }

  async cancelTask(taskId) {
    this.#waiting.get(taskId)?.();
  }
}

async function jsAgent(t) {
  const app = express();
  const base = await serve(t, app);
  const at = (path, protocolBinding) => ({
    url: `${base}/${path}`,
    protocolBinding,
    tenant: "",
    protocolVersion: "1.0",
  });
  const card = {
    name: "Echo",
    description: "Repeats the message",
    supportedInterfaces: duplicateInterfacesForLegacy(
      [at("rpc", "JSONRPC"), at("rest", "HTTP+JSON")],
      ["JSONRPC", "HTTP+JSON"],
    ),
    version: "1.0.0",
    capabilities: { streaming: true, pushNotifications: false, extensions: [] },
    securitySchemes: {},
    securityRequirements: [],
    defaultInputModes: ["text/plain"],
    defaultOutputModes: ["text/plain"],
    skills: [
      {
        id: "echo",
        name: "Echo",
        description: "Repeats the message",
        tags: ["test"],
        examples: [],
        inputModes: [],
        outputModes: [],
        securityRequirements: [],
      },
    ],
    documentationUrl: "",
    signatures: [],
  };
  const requestHandler = new DefaultRequestHandler(card, new InMemoryTaskStore(), new Echo());
  const legacyCompat = { enabled: true };
  const options = { requestHandler, userBuilder: UserBuilder.noAuthentication, legacyCompat };
  const cardOptions = { agentCardProvider: requestHandler, legacyCompat };
  app.use("/.well-known/agent-card.json", agentCardHandler(cardOptions));
  app.use("/rpc", jsonRpcHandler(options));
  app.use("/rest", restHandler(options));
  return base;
}

// Rules that an official SDK does not keep. A new entry here needs a look at the
// specification first.
const KNOWN = {
  // The store of a2a-server-lf 0.6.1 gives the oldest task first.
  rust: { jsonrpc: ["a2a.task.list"], rest: ["a2a.task.list"] },
  // Its REST handler reads the version from the path when the header is absent.
  js: { jsonrpc: [], rest: ["a2a.version.missing"] },
  old: { jsonrpc: [], rest: [] },
};

async function works(name, url, version, known) {
  for (const binding of ["jsonrpc", "rest"]) {
    const agent = ["a2a", "--url", url, "--protocol-version", version, "--binding", binding];
    const said = await actlAsync("prompt", ...agent, "one", "two", "--format", "quiet");
    assert.equal(said.out, "Echo: one\nEcho: two\n", `${name} ${version} ${binding}`);
    const { out } = await actlAsync("check", ...agent, "--format", "json", "--timeout", "30s");
    const failed = JSON.parse(out).checks.filter((c) => c.status === "fail");
    assert.deepEqual(
      failed.map((c) => c.id).sort(),
      known[binding],
      `${name} ${version} ${binding} ${JSON.stringify(failed, null, 1)}`,
    );
  }
}

/** The JavaScript server runs in this process, so `actl` must not block it. */
async function actlAsync(...args) {
  const { ACTL } = await import("./lib.mjs");
  return run(ACTL, args);
}

test("actl works with the official Rust server", async (t) => {
  const url = await start(t, join(PEERS, "a2a-agent"), []);
  await works("rust", url, "1.0", KNOWN.rust);
});

for (const version of ["1.0", "0.3"]) {
  test(`actl works with the official JavaScript server, version ${version}`, async (t) => {
    await works("js", await jsAgent(t), version, version === "1.0" ? KNOWN.js : KNOWN.old);
  });
}

for (const version of ["1.0", "0.3"]) {
  for (const [name, Factory] of [
    ["jsonrpc", JsonRpcTransportFactory],
    ["rest", RestTransportFactory],
  ]) {
    test(`the official client talks to the mock, version ${version} on ${name}`, async (t) => {
      const urls = await mock(t, "a2a", "--protocol-version", version);
      const legacyCompat = { enabled: version === "0.3" };
      const factory = new ClientFactory(
        ClientFactoryOptions.createFrom(ClientFactoryOptions.default, {
          cardResolver: new DefaultAgentCardResolver({ legacyCompat }),
          transports: [new Factory({ legacyCompat })],
          preferredTransports: [name === "rest" ? "HTTP+JSON" : "JSONRPC"],
        }),
      );
      const client = await factory.createFromUrl(urls.http);
      const message = (text, ids = {}) => ({
        message: {
          messageId: randomUUID(),
          role: Role.ROLE_USER,
          parts: [textPart(text)],
          contextId: "",
          taskId: "",
          extensions: [],
          referenceTaskIds: [],
          metadata: undefined,
          ...ids,
        },
        configuration: undefined,
        metadata: undefined,
        tenant: "",
      });
      const states = [];
      let task;
      for await (const event of client.sendMessageStream(message("artifact"))) {
        const { $case, value } = event.payload;
        if ($case === "task") task = value;
        if ($case === "statusUpdate") states.push(value.status.state);
        if ($case === "artifactUpdate") {
          assert.equal(value.artifact.parts[0].content.value, "# Report");
        }
      }
      assert.equal(states.at(-1), TaskState.TASK_STATE_COMPLETED);
      const stored = await client.getTask({ id: task.id, tenant: "" });
      assert.equal(stored.status.state, TaskState.TASK_STATE_COMPLETED);

      const asked = await client.sendMessage(message("input"));
      assert.equal(asked.status.state, TaskState.TASK_STATE_INPUT_REQUIRED);
      const ids = { taskId: asked.id, contextId: asked.contextId };
      const answered = await client.sendMessage(message("blue", ids));
      assert.equal(answered.id, asked.id);
      assert.equal(answered.status.state, TaskState.TASK_STATE_COMPLETED);
      await assert.rejects(client.getTask({ id: "unknown", tenant: "" }), /not found/i);
    });
  }
}

test("the official test kit accepts the mock", { skip: !TCK && "A2A_TCK is not set" }, async (t) => {
  const urls = await mock(t, "a2a", "--protocol-version", "1.0", "--script", TCK_SCRIPT);
  const args = ["run", "--quiet", "./run_tck.py", "--sut-host", urls.http];
  const { out } = await run("uv", [...args, "--transport", "jsonrpc,http_json"], { cwd: TCK });
  const report = JSON.parse(readFileSync(join(TCK, "reports/compatibility.json"), "utf8"));
  const failed = Object.entries(report.per_requirement ?? {}).filter(([, r]) => r.status === "FAIL");
  assert.ok(Object.keys(report.per_requirement ?? {}).length > 20, out.slice(-3000));
  assert.deepEqual(failed.map(([id]) => id), [], out.slice(-6000));
});
