// Draft Windows measurement only. Run once in the candidate checkout before the normal gate.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { basename } from 'node:path';
import { cargoMetadata, GateError } from '../scripts/gate/process.mjs';
import { runWithTestLimit, TestCommandFailed } from '../scripts/gate/test-limit.mjs';

function checked(file, sha) {
  const path = new URL('../scripts/gate/' + file, import.meta.url);
  const source = readFileSync(path, 'utf8').replaceAll('\r\n', '\n');
  if (createHash('sha256').update(source).digest('hex') !== sha) {
    throw new GateError(file + ' differs from the measured revision. Refusing to patch it.');
  }
  return { path, source };
}

if (basename(process.argv[1] ?? '') === 'lanes.mjs') {
  const gate = checked('rust.mjs', '10e043b1f53ace04ccd1aaf5aad9c9e882eb7eee19509012aafd9b44fbb9376c');
  const limit = checked('test-limit.mjs', 'e4449451f4ce343a86a21e6a55ff1162cd845dab93ce374a1ebf9ef3881b465c');
  const loop = '  for (const args of commands) {';
  const patch = `
    if (args.includes('--workspace')) {
      const { runLanes } = await import('../../.github/lanes.mjs');
      await runLanes(args, env, (error) => deferTestFailure(failures, error));
      continue;
    }`;
  // Let only the single-slot output observer use the gate's existing timeout and process tree.
  const armed = limit.source
    .replace('const watch = testWatch(limitMs, (names) => {', 'const onHang = (names) => {')
    .replace(`      stopTree(child);
    });`, `      stopTree(child);
    };
    const watch = testWatch(limitMs, onHang);
    if (output.oneSlot) {
      const live = () => child.pid && child.exitCode === null && child.signalCode === null;
      output.oneSlot(
        (name) => { if (live()) onHang([name]); },
        () => { if (live()) stopTree(child); },
        limitMs + 60_000,
      );
    }`);
  writeFileSync(limit.path, armed);
  writeFileSync(gate.path, gate.source.replace(loop, loop + patch));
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
  const size = ['test:fault_sizes'];
  const kill = ['test:fault_change', 'test:fault_kill', 'test:fault_ranges', 'test:download', 'test:fetch'];
  const libs = actual.filter((id) => id.startsWith('lib:'));
  const bins = actual.filter((id) => id.startsWith('bin:'));
  const taken = [...serial, ...size, ...kill, ...libs, ...bins];
  const other = actual.filter((id) => id.startsWith('test:') && !taken.includes(id));
  if (libs.length !== 23 || bins.length !== 4 || other.length !== 29 ||
      [...taken, ...other].sort().join() !== actual.join()) {
    throw new GateError('The split must cover every workspace test target exactly once.');
  }
  const flags = (ids) => ids.flatMap((id) => {
    const [kind, name] = id.split(':');
    return ['--' + kind, name];
  });
  console.log('Workspace test coverage: 2 serial, then 1 size + 5 kill + 27 unit + 29 other.');
  return {
    serial: flags(serial),
    size: flags(size),
    kill: flags(kill),
    unit: ['--lib', ...flags(bins)],
    other: flags(other),
  };
}

// One-thread libtest omits its 60-second notice. It flushes the name before running
// a case, without a newline. Child output may follow before the actual result.
// A custom harness without the libtest header (panics) never arms this observer.
function oneSlot(peers, onHang, stop, deadline) {
  peers.add(stop);
  let running = false;
  let current;
  let timer;
  function clear() {
    clearTimeout(timer);
    current = undefined;
  }
  function line(text, complete) {
    if (complete && /\brunning \d+ tests?\s*$/.test(text)) {
      clear();
      running = true;
    }
    if (!running) return;
    if (complete && /\btest result: /.test(text)) {
      clear();
      running = false;
      return;
    }
    const start = /\btest (\S+)(?: - should panic)? \.\.\. /.exec(text);
    if (start && start[1] !== current) {
      clear();
      current = start[1];
      timer = setTimeout(onHang, deadline, current);
    }
    // An inherited child can write a bare "ok" or "FAILED". Keep the timer until
    // the next case, the harness's result summary or process close.
  }
  function close() {
    peers.delete(stop);
    clear();
  }
  return { line, close };
}

// Prefix only complete lines sent to the log. Each watchdog still reads its own raw stream.
async function tagged(name, args, env, peers) {
  const tag = '[' + name + '] ';
  let pending = '';
  let observer;
  const output = {
    write(chunk) {
      const lines = (pending + chunk).split('\n');
      pending = lines.pop();
      for (const line of lines) {
        observer?.line(line, true);
        process.stdout.write(tag + line + '\n');
      }
      observer?.line(pending, false);
    },
  };
  if (peers) {
    output.oneSlot = (onHang, stop, deadline) => {
      observer = oneSlot(peers, onHang, stop, deadline);
    };
  }
  console.log(tag + 'start');
  try {
    await runWithTestLimit('cargo', args, { env, output });
  } finally {
    observer?.close();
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
  const run = (name, threads, peers) =>
    tagged(name, [...base, ...groups[name], '--', '--test-threads', String(threads)], env, peers);
  await run('serial', 4).catch(onFailure);
  const peers = new Set();
  const lanes = ['size', 'kill', 'unit', 'other'];
  // A named hang or setup error stops live peers. Ordinary test failures do not.
  let fatal;
  async function lane(name) {
    try {
      await run(name, 1, peers);
    } catch (error) {
      if (!(error instanceof TestCommandFailed) && !fatal) {
        fatal = error;
        for (const stop of peers) stop();
      }
      throw error;
    }
  }
  const results = await Promise.allSettled(lanes.map(lane));
  if (fatal) onFailure(fatal);
  for (const result of results) {
    if (result.status === 'rejected') onFailure(result.reason);
  }
  await tagged('doc', [...base, '--doc'], env).catch(onFailure);
}
