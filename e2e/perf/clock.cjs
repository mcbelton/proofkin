"use strict";

// Noon UTC, 31 January 2025, unless the fixture and page are given another Unix time in ms.
function testNow() {
  const value = process.env.PROOFKIN_TEST_NOW ?? "1738324800000";
  const ms = Number(value);
  if (!/^\d+$/.test(value) || !Number.isFinite(new Date(ms).getTime())) {
    throw new Error(`Invalid PROOFKIN_TEST_NOW: ${value}`);
  }
  return ms;
}

module.exports = { testNow };
