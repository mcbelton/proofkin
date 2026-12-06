import { test } from "node:test";
import assert from "node:assert/strict";
import { greet } from "../app.js";

test("greet names who it greets", () => {
  assert.equal(greet("Ada"), "Hello, Ada!");
});

test("greet greets the world when the name is blank", () => {
  assert.equal(greet("  "), "Hello, world!");
  assert.equal(greet(undefined), "Hello, world!");
});
