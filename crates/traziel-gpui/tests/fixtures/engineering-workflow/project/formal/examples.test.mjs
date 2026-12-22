// Evaluates the I1 statement on concrete examples: accepted ones must satisfy
// it, rejected ones must violate it. Examples check some cases, not all.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { discount } from '../src/discount.mjs';

const holds = (total, result) => result >= 0 && result <= total;

const accepted = [
  { id: 'a1', total: 1000, percent: 10 },
  { id: 'a2', total: 500, percent: 150 },
  { id: 'a3', total: 0, percent: 0 },
];
const rejected = [
  { id: 'r1', total: 500, result: -250 },
  { id: 'r2', total: 100, result: 101 },
];

for (const e of accepted) {
  test(`accepted ${e.id}`, () => assert.ok(holds(e.total, discount(e.total, e.percent))));
}
for (const e of rejected) {
  test(`rejected ${e.id}`, () => assert.ok(!holds(e.total, e.result)));
}
