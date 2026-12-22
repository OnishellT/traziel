import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { discount } from '../src/discount.mjs';

test('discount', async (t) => {
  await t.test('applies ten percent', () => assert.equal(discount(1000, 10), 900));
  await t.test('never negative', () => assert.equal(discount(500, 150), 0));
});

test('rounds to whole cents', () => assert.equal(discount(999, 10), 899));

test('switchable: fails while switches/fail exists', () => {
  const on = existsSync(new URL('../switches/fail', import.meta.url));
  assert.equal(on, false, 'switches/fail exists: delete it to make this test pass');
});

// Make this test wait (about a minute) so a run can be cancelled while it is
// going: create switches/slow, run the tests, press Cancel.
test('slow: waits while switches/slow exists', async () => {
  const on = existsSync(new URL('../switches/slow', import.meta.url));
  if (on) await new Promise((resolve) => setTimeout(resolve, 60000));
});
