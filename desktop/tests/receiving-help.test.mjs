import assert from "node:assert/strict";
import test from "node:test";
import { receivingHelp } from "../src/receivingHelp.ts";

test("a Linux receiver is explained by its command", () => {
  assert.equal(
    receivingHelp("Deck", "linux"),
    "Run “extend-receiver status” on Deck to see why.",
  );
});

test("other devices have a switch to turn on", () => {
  for (const platform of ["macos", "windows", "android", undefined])
    assert.equal(
      receivingHelp("Studio", platform),
      "Open extend.computer on Studio and turn on Allow connections.",
      platform,
    );
});
