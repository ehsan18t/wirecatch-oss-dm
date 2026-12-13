import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { iconProblem } from './icon.mjs';
import { ROOT } from './process.mjs';

const icons = join(ROOT, 'crates/desktop/assets/icons');
const regular = readFileSync(join(icons, 'icon.svg'), 'utf8');
const small = readFileSync(join(icons, 'icon-16.svg'), 'utf8');

test('both desktop icons match the shared drawings and cannot be swapped', () => {
  assert.equal(iconProblem('icon.svg', regular), null);
  assert.equal(iconProblem('icon-16.svg', small), null);
  assert.match(iconProblem('icon-16.svg', regular), /icon-16\.svg differs/);
  assert.match(iconProblem('icon.svg', small), /icon\.svg differs/);
});

test('a changed outline, arrow or tile is reported', () => {
  for (const changed of [
    regular.replace(/stroke-width="[^"]+"/, 'stroke-width="0"'),
    regular.replace(/d="M[^"]+Z"/, 'd="M0 0Z"'),
    regular.replace(/fill="#[^"]+"/, 'fill="none"'),
  ]) {
    assert.match(iconProblem('icon.svg', changed), /icon\.svg differs/);
  }
});
