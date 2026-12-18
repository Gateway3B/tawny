"use strict";

// Some streams declare a duration a second or so past the media they hold, and
// the element then waits at the last frame without ever firing `ended`, so
// autoplay never moved on to the next Short. The decision is a pure function in
// the controls IIFE, lifted out of the shipped source as the other tests do.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const SOURCE = fs.readFileSync(
  path.join(__dirname, "..", "assets", "tawny_player_controls.js"),
  "utf8",
);

function lift(name) {
  const at = SOURCE.indexOf(`function ${name}(`);
  assert.notEqual(at, -1, `${name} is gone from tawny_player_controls.js`);
  let depth = 0;
  let index = SOURCE.indexOf("{", at);
  for (; index < SOURCE.length; index++) {
    if (SOURCE[index] === "{") depth++;
    else if (SOURCE[index] === "}") {
      depth--;
      if (depth === 0) break;
    }
  }
  return SOURCE.slice(at, index + 1);
}

const constants = SOURCE.split("\n")
  .filter((line) => /^\s*const END_STALL_\w* = /.test(line))
  .join("\n");
const stalledAtEnd = new Function(`${constants}\n${lift("stalledAtEnd")}\nreturn stalledAtEnd;`)();

const sample = (overrides = {}) => ({
  intent: true,
  ended: false,
  busy: false,
  seeking: false,
  position: 61.2,
  duration: 62.3,
  stalledFor: 2,
  ...overrides,
});

test("a clock stopped a second short of the end counts as finished", () => {
  assert.equal(stalledAtEnd(sample()), true);
});

test("it waits a moment first, so a short buffer near the end is not cut", () => {
  assert.equal(stalledAtEnd(sample({ stalledFor: 1 })), false);
});

test("a stall well before the end is the network's, not the end", () => {
  assert.equal(stalledAtEnd(sample({ position: 40 })), false);
});

test("a paused, seeking, ended or busy player is left alone", () => {
  assert.equal(stalledAtEnd(sample({ intent: false })), false);
  assert.equal(stalledAtEnd(sample({ seeking: true })), false);
  assert.equal(stalledAtEnd(sample({ ended: true })), false);
  assert.equal(stalledAtEnd(sample({ busy: true })), false);
});

test("an unknown or live duration never finishes", () => {
  assert.equal(stalledAtEnd(sample({ duration: Number.NaN })), false);
  assert.equal(stalledAtEnd(sample({ duration: Number.POSITIVE_INFINITY })), false);
});
