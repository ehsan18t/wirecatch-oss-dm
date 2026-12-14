import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { test } from 'node:test';
import { ROOT } from './process.mjs';
import { testLanes } from './test-lanes.mjs';

function target(kind, name, enabled = true) {
  return { kind: [kind], name, test: enabled };
}

function plan(extra, update = (rows) => rows) {
  const targets = [
    target('lib', 'library'),
    target('bin', 'tool'),
    target('bin', 'helper', false),
    target('example', 'example', false),
    ...[
      'fault_large',
      'manager',
      'fault_sizes',
      'fault_change',
      'fault_kill',
      'fault_ranges',
      'download',
      'fetch',
      'tool',
    ].map((name) => target('test', name)),
  ];
  const packages = [
    { id: 'one', targets },
    { id: 'two', targets: extra },
  ];
  const built = packages.flatMap((pkg) =>
    pkg.targets.map((t) => ({
      reason: 'compiler-artifact',
      package_id: pkg.id,
      target: t,
      executable: t.name,
      profile: { test: t.test },
    })),
  );
  return testLanes(packages, update(built));
}

test('new integration tests run once, and a bin is distinct from a test with the same name', () => {
  const groups = plan([target('test', 'new_case'), target('bin', 'another')]);
  assert.deepEqual(groups.serial, ['--test', 'fault_large', '--test', 'manager']);
  assert.deepEqual(groups.size, ['--test', 'fault_sizes']);
  assert.deepEqual(groups.kill, [
    '--test',
    'fault_change',
    '--test',
    'fault_kill',
    '--test',
    'fault_ranges',
    '--test',
    'download',
    '--test',
    'fetch',
  ]);
  assert.deepEqual(groups.unit, ['--lib', '--bin', 'tool', '--bin', 'another']);
  assert.deepEqual(groups.other, ['--test', 'tool', '--test', 'new_case']);
});

test('a selector cannot also pick up a disabled target in a different package', () => {
  assert.throws(() => plan([target('bin', 'tool', false)]), /disabled target: bin:tool/);
  assert.throws(() => plan([target('lib', 'hidden', false)]), /disabled target: lib:hidden/);
});

test('a missing or repeated build artifact stops scheduling rather than losing a test', () => {
  assert.throws(() => plan([], (rows) => rows.slice(1)), /lib:library/);
  assert.throws(() => plan([], (rows) => [...rows, rows[0]]), /one to one/);
});

test('the Windows lanes cannot be requested for a partial workspace', () => {
  const result = spawnSync(
    process.execPath,
    [
      join(ROOT, 'scripts', 'gate.mjs'),
      'rust-test',
      '--windows-test-lanes',
      '--no-fail-fast',
      '--no-desktop',
    ],
    { encoding: 'utf8' },
  );
  assert.equal(result.status, 1);
  assert.match(result.stderr, /--windows-test-lanes requires/);
});
