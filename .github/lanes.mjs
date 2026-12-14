// Draft Windows measurement only. Run once in the candidate checkout before the normal gate.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { basename } from 'node:path';
import { cargoMetadata, GateError } from '../scripts/gate/process.mjs';
import { runWithTestLimit } from '../scripts/gate/test-limit.mjs';

if (basename(process.argv[1]) === 'lanes.mjs') {
  const path = new URL('../scripts/gate/rust.mjs', import.meta.url);
  const source = readFileSync(path, 'utf8').replaceAll('\r\n', '\n');
  const sha = '10e043b1f53ace04ccd1aaf5aad9c9e882eb7eee19509012aafd9b44fbb9376c';
  if (createHash('sha256').update(source).digest('hex') !== sha) {
    throw new GateError('The gate differs from the measured revision. Refusing to patch it.');
  }
  const loop = '  for (const args of commands) {';
  const patch = `
    if (args.includes('--workspace')) {
      const { runLanes } = await import('../../.github/lanes.mjs');
      await runLanes(args, env, (error) => deferTestFailure(failures, error));
      continue;
    }`;
  writeFileSync(path, source.replace(loop, loop + patch));
  console.log('Installed the draft workspace split for this checkout only.');
}

// Match the actual default test build against all enabled targets. Qualify by kind:
// phantomjs is both a test and a binary; --bins would also select two test=false helpers.
function selectors(build) {
  const targets = cargoMetadata().packages.flatMap((pkg) => pkg.targets);
  if (targets.some((t) => t.kind.includes('lib') && !t.test)) {
    throw new GateError('--lib would include a disabled target.');
  }
  const key = (t) => t.kind.join(',') + ':' + t.name;
  const expected = targets.filter((t) => t.test).map(key).sort();
  const actual = build.trim().split(/\r?\n/).map((line) => JSON.parse(line))
    .filter((r) => r.reason === 'compiler-artifact' && r.executable && r.profile.test)
    .map((r) => key(r.target)).sort();
  if (new Set(expected).size !== 64 || expected.length !== 64 || actual.join() !== expected.join()) {
    throw new GateError('Workspace test targets differ from the 64 expected: ' + actual.join());
  }
  const serial = ['test:fault_large', 'test:manager'];
  const cli = ['test:fault_change', 'test:fault_kill', 'test:fault_ranges', 'test:fault_sizes'];
  const rest = actual.filter((id) => !serial.includes(id) && !cli.includes(id));
  const libs = rest.filter((id) => id.startsWith('lib:'));
  const bins = rest.filter((id) => id.startsWith('bin:'));
  const tests = rest.filter((id) => id.startsWith('test:'));
  if (libs.length !== 23 || bins.length !== 4 || tests.length !== 31 ||
      [...serial, ...cli, ...libs, ...bins, ...tests].sort().join() !== actual.join()) {
    throw new GateError('The split must cover every workspace test target exactly once.');
  }
  const flags = (ids) => ids.flatMap((id) => {
    const [kind, name] = id.split(':');
    return ['--' + kind, name];
  });
  console.log('Workspace test coverage: 2 serial + 4 CLI + 58 other targets, no duplicates.');
  return { serial: flags(serial), cli: flags(cli), rest: ['--lib', ...flags([...bins, ...tests])] };
}

// Prefix only complete lines sent to the log. Each watchdog still reads its own raw stream.
async function tagged(name, args, env) {
  const tag = '[' + name + '] ';
  let pending = '';
  const output = {
    write(chunk) {
      const lines = (pending + chunk).split('\n');
      pending = lines.pop();
      for (const line of lines) process.stdout.write(tag + line + '\n');
    },
  };
  console.log(tag + 'start');
  try {
    await runWithTestLimit('cargo', args, { env, output });
  } finally {
    if (pending) console.log(tag + pending);
    console.log(tag + 'end');
  }
}

export async function runLanes(base, env, onFailure) {
  if (!base.includes('--no-fail-fast')) throw new GateError('This trial needs --no-fail-fast.');
  // Keep Cargo's default build, including implicit example and support binary checks.
  let build = '';
  try {
    await runWithTestLimit('cargo', [...base, '--no-run', '--message-format=json-render-diagnostics'], {
      env,
      output: { write(chunk) { build += chunk; } },
    });
  } catch (error) {
    onFailure(error);
    return;
  }
  const groups = selectors(build);
  const run = (name, threads) =>
    tagged(name, [...base, ...groups[name], '--', '--test-threads', String(threads)], env);
  await run('serial', 4).catch(onFailure);
  const results = await Promise.allSettled([run('cli', 2), run('rest', 2)]);
  for (const result of results) {
    if (result.status === 'rejected') onFailure(result.reason);
  }
  await tagged('doc', [...base, '--doc'], env).catch(onFailure);
}
