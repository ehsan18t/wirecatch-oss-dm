// For this diagnostic only. Never install, cache or publish the test build.
import { strict as assert } from 'node:assert';
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { runWithTestLimit } from '../scripts/gate/test-limit.mjs';

if (process.env.GITHUB_ACTIONS !== 'true' || process.platform !== 'win32') {
  throw Error('Run only in the disposable Windows Actions checkout.');
}
const git = (...args) => execFileSync('git', args, { encoding: 'utf8' }).trim();
assert.equal(git('rev-parse', 'HEAD:crates'), '928da0a15df306ec9845c180301917670c59657b');
git('diff', '--exit-code', 'HEAD', '--', 'crates', 'Cargo.toml', 'Cargo.lock');
const path = 'Cargo.toml';
const baseline = readFileSync(path, 'utf8');
// Test profile only. Keep debug assertions, overflow checks, the exact same
// dependency source, features, CPU detection, full SHA-256 checks and retry policy.
const candidate = baseline + '\n[profile.test.package."sha2@0.10.9"]\nopt-level = 2\n';

function select(optimized) {
  writeFileSync(path, optimized ? candidate : baseline);
}

const args = [
  'test', '--workspace', '--locked', '--no-fail-fast',
  '--features', 'wirecatch-bridge/test-overrides', '--test', 'manager',
];

async function sample(name, optimized) {
  select(optimized);
  console.log('SAME-VM start ' + name);
  let output = '';
  const start = performance.now();
  await runWithTestLimit(
    'cargo',
    [...args, '--', '--test-threads', '4', 'addons::', 'fault_kill::'],
    {
      output: {
        write(chunk) {
          output += chunk;
          process.stdout.write(chunk);
        },
      },
    },
  );
  console.log('SAME-VM end ' + name + ' elapsed_ms=' + Math.round(performance.now() - start));
  const labels = output.split(/\r?\n/).filter(line => /^test .+ \.\.\. (ok|ignored)/.test(line)).sort();
  assert.equal(labels.length, 48);
  assert.equal(labels.filter(line => line.endsWith(' ... ok')).length, 47);
  return labels;
}

try {
  if (process.argv[2] === 'full') {
    select(true);
    console.log('FULL test profile: only sha2@0.10.9 at opt-level 2.');
    execFileSync(process.execPath, ['scripts/gate.mjs', 'rust-test', '--no-fail-fast'], { stdio: 'inherit' });
    console.log('FULL gate complete.');
  } else {
    assert.equal(process.argv[2], 'paired');
    // The full gate built the optimized test profile; prepare the other
    // profile once, outside the measured A/B/B/A runs.
    console.log('SAME-VM build default Manager and dependencies');
    await runWithTestLimit('cargo', [...args, '--no-run']);
    const standard = await sample('default-1', false);
    assert.deepEqual(await sample('digest-1', true), standard);
    assert.deepEqual(await sample('digest-2', true), standard);
    assert.deepEqual(await sample('default-2', false), standard);
    console.log('SAME-VM names and results matched for all four executions.');
  }
} finally {
  select(false);
}
git('diff', '--exit-code', 'HEAD', '--', 'crates', 'Cargo.toml', 'Cargo.lock');
