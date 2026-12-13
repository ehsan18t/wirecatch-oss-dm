import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { iconProblem } from './icon.mjs';
import { ROOT } from './process.mjs';

const icon = readFileSync(join(ROOT, 'crates/desktop/assets/icons/icon.svg'), 'utf8');

test("the repository's icon draws the mark", () => {
  assert.equal(iconProblem(icon), null);
});

test('a stale path, tile or stroke is reported', () => {
  for (const changed of [
    icon.replace(/d="M[^"]+"/, 'd="M0 0H1"'),
    icon.replace(/fill="#[^"]+"/, 'fill="none"'),
    icon.replace(/stroke="#[^"]+"/, 'stroke="none"'),
    icon.replace('stroke-linecap="round"', 'stroke-linecap="butt"'),
    icon.replace(/stroke-width="[^"]+"/, 'stroke-width="0"'),
  ]) {
    assert.match(iconProblem(changed), /icon\.svg differs/);
  }
});
