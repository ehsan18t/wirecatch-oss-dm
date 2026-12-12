import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { ROOT } from './process.mjs';
import {
  bridgeVariable,
  DESKTOP_CRATE,
  TEST_FEATURES,
  testArguments,
  TOOLS,
  toolSpecs,
} from './rust.mjs';

const WORKFLOWS = join(ROOT, '.github', 'workflows');
/** The one `tool:` input a workflow may give an installer: the output of `node scripts/gate.mjs --tool-specs`. */
const TOOL_INPUT = 'tool: ${{ steps.tools.outputs.specs }}';

test('the tool specs name every tool at its version', () => {
  assert.equal(
    toolSpecs({ 'cargo-deny': '1.2.3', 'cargo-machete': '4.5.6' }),
    'cargo-deny@1.2.3,cargo-machete@4.5.6',
  );
  for (const [tool, version] of Object.entries(TOOLS)) {
    assert.ok(toolSpecs().split(',').includes(`${tool}@${version}`), tool);
  }
});

test('the workflows install the cargo tools only from the gate tool specs', () => {
  for (const file of readdirSync(WORKFLOWS)) {
    const lines = readFileSync(join(WORKFLOWS, file), 'utf8').split(/\r?\n/);
    for (const [index, line] of lines.entries()) {
      const where = `${file}:${String(index + 1)}`;
      const code = line.trim();
      if (code.startsWith('#')) continue;
      if (code.startsWith('tool:')) assert.equal(code, TOOL_INPUT, `${where} installs other tools`);
      for (const tool of Object.keys(TOOLS)) {
        assert.ok(!code.includes(tool), `${where} names ${tool}; take it from the gate tool specs`);
      }
    }
  }
});

test('the tests run in one cargo invocation that includes the desktop crate', () => {
  const args = testArguments({ desktop: true, failFast: true });
  assert.deepEqual(args, ['test', '--workspace', '--locked', ...TEST_FEATURES]);
});

test('without the desktop crate the tests leave it out', () => {
  const args = testArguments({ desktop: false, failFast: true });
  assert.deepEqual(args.slice(0, 4), ['test', '--workspace', '--exclude', DESKTOP_CRATE]);
});

test('--no-fail-fast reaches cargo', () => {
  assert.ok(testArguments({ desktop: true, failFast: false }).includes('--no-fail-fast'));
});

test('the bridge variable is read from the crate that names it', () => {
  assert.match(bridgeVariable(), /^WIRECATCH_\w+$/);
});

test('--no-fail-fast runs HTTP/3 after a workspace failure without passing the gate', () => {
  // Keep the gate and its test runner real. Only Cargo is a stand-in.
  const preload = `
import childProcess from 'node:child_process';
import { syncBuiltinESMExports } from 'node:module';

const spawn = childProcess.spawn;
childProcess.spawnSync = (command, args) => {
  if (command !== 'cargo' || args[0] !== 'metadata') throw new Error('Expected cargo metadata');
  const bridge = { name: 'wirecatch-bridge', targets: [{ name: 'bridge', kind: ['bin'] }] };
  return { status: 0, stdout: JSON.stringify({ target_directory: '.', packages: [bridge] }) };
};
childProcess.spawn = (command, args, options) => {
  if (command !== 'cargo' || args[0] !== 'test') throw new Error('Expected cargo test');
  const script = args.includes('--workspace') ? 'process.exit(7)' : 'console.log("ran", ...process.argv.slice(1))';
  return spawn(process.execPath, ['-e', script, '--', ...args], options);
};
syncBuiltinESMExports();
`;
  const result = spawnSync(
    process.execPath,
    [
      '--import',
      `data:text/javascript,${encodeURIComponent(preload)}`,
      join(ROOT, 'scripts', 'gate.mjs'),
      'rust-test',
      '--no-desktop',
      '--no-fail-fast',
      'fmt',
    ],
    { encoding: 'utf8', timeout: 30_000 },
  );
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /--workspace.*failed with status 7/);
  assert.match(result.stdout, /^ran test .*--features http3.*--no-fail-fast/m);
  assert.doesNotMatch(result.stdout, /=== fmt/);
});
