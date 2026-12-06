import { test } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import type { AddressInfo } from "node:net";
import { app, greet } from "./server.js";

test("greet names who it greets", () => {
  assert.equal(greet("Ada"), "Hello, Ada!");
  assert.equal(greet("  "), "Hello, world!");
});

test("the service answers /health and /hello", async () => {
  const server = app().listen(0, "127.0.0.1");
  await once(server, "listening");
  const { port } = server.address() as AddressInfo;
  try {
    const health = await fetch(`http://127.0.0.1:${port}/health`);
    assert.equal(health.status, 200);
    assert.deepEqual(await health.json(), { status: "ok" });
    const hello = await fetch(`http://127.0.0.1:${port}/hello?name=Ada`);
    assert.deepEqual(await hello.json(), { message: "Hello, Ada!" });
  } finally {
    server.close();
  }
});
