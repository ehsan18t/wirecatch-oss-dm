import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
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

test('the workspace test arguments include the desktop crate', () => {
  const args = testArguments({ desktop: true, failFast: true });
  assert.deepEqual(args, ['test', '--workspace', '--locked', ...TEST_FEATURES]);
});

test('without the desktop crate the tests leave it out', () => {
  const args = testArguments({ desktop: false, failFast: true });
  assert.deepEqual(args, [
    'test',
    '--workspace',
    '--exclude',
    DESKTOP_CRATE,
    '--locked',
    ...TEST_FEATURES,
  ]);
});

test('--no-fail-fast reaches cargo', () => {
  assert.ok(testArguments({ desktop: true, failFast: false }).includes('--no-fail-fast'));
});

test('the bridge variable is read from the crate that names it', () => {
  assert.match(bridgeVariable(), /^WIRECATCH_\w+$/);
  const root = mkdtempSync(join(tmpdir(), 'wirecatch-bridge-variable-'));
  try {
    const home = join(root, 'bridge.rs');
    const variable = 'WIRECATCH_TEST_BRIDGE_IN_THIS_FIXTURE';
    writeFileSync(home, `pub const BRIDGE_VARIABLE: &str = "${variable}";\n`);
    assert.equal(bridgeVariable(home), variable);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

function runRustGate(checks, helperPasses) {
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
  const finished = 'console.log("ran", ...process.argv.slice(1));';
  const script = args.includes('--workspace') ? finished + 'process.exitCode = 7;'
    : args.includes('wirecatch-test-support') ? finished
      + 'console.log("test result: ok. 0 passed;");'
      + 'console.log("test result: ok. ${helperPasses ? '1' : '0'} passed;");'
    : finished + 'process.exitCode = 8;';
  return spawn(process.execPath, ['-e', script, '--', ...args], options);
};
syncBuiltinESMExports();
`;
  return spawnSync(
    process.execPath,
    [
      '--import',
      `data:text/javascript,${encodeURIComponent(preload)}`,
      join(ROOT, 'scripts', 'gate.mjs'),
      '--no-desktop',
      '--no-fail-fast',
      ...checks,
      'fmt',
    ],
    { encoding: 'utf8', timeout: 30_000 },
  );
}

test('--no-fail-fast runs HTTP/3 after a workspace failure without passing the gate', () => {
  const result = runRustGate(['rust-test'], true);
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /--workspace.*failed with status 7/);
  assert.match(result.stderr, /-p wirecatch-engine.*failed with status 8/);
  assert.match(result.stdout, /^ran test -p wirecatch-engine .*--features http3.*--no-fail-fast$/m);
  assert.match(
    result.stdout,
    /^ran test -p wirecatch-engine -p wirecatch-test-support --locked --features wirecatch-engine\/http3 --no-fail-fast --lib http3::tests::\w+ -- --exact$/m,
  );
  assert.doesNotMatch(result.stdout, /=== fmt/);
});

test('--no-fail-fast runs the next Rust test check when a required filter passes nothing', () => {
  const result = runRustGate(['test-http3', 'test'], false);
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /-p wirecatch-test-support.*passed no tests/);
  assert.match(result.stderr, /--workspace.*failed with status 7/);
  assert.match(result.stdout, /^ran test --workspace /m);
  assert.doesNotMatch(result.stdout, /=== fmt/);
});
