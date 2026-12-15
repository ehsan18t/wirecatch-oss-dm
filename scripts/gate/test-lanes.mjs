// The opt-in Windows test schedule. Cargo still owns the workspace build and runs every target.
import { GateError } from './process.mjs';
import { runWithTestLimit, TestCommandFailed } from './test-limit.mjs';

// Manager and the sparse-file tests each get the runner to themselves. The remaining names
// group long retries separately from disk-heavy tests. New integration targets go to other.
const SERIAL = ['fault_large', 'manager'];
const SIZE = ['fault_sizes'];
const KILL = ['fault_change', 'fault_kill', 'fault_ranges', 'download', 'fetch'];

function key(target) {
  return `${target.kind.join(',')}:${target.name}`;
}

// Selectors apply across the workspace. A --bin flag must not pick up a test=false helper
// of the same name in another package. --lib selects every library, including disabled ones.
function inventory(packages, artifacts) {
  const built = artifacts.filter(
    (r) => r.reason === 'compiler-artifact' && r.executable && r.profile.test,
  );
  const owners = new Map(built.map((r) => [key(r.target), r.package_id]));
  const enabled = [];
  for (const pkg of packages) {
    for (const target of pkg.targets) {
      const id = key(target);
      if (target.test) {
        if (owners.get(id) !== pkg.id)
          throw new GateError(`Missing or ambiguous test target: ${id}`);
        enabled.push(target);
      } else if (target.kind.includes('lib') || owners.has(id)) {
        throw new GateError(`A workspace selector would run a disabled target: ${id}`);
      }
    }
  }
  if (enabled.length !== owners.size || built.length !== owners.size) {
    throw new GateError('Test executables do not match the workspace targets one to one.');
  }
  return enabled;
}

/** Fail closed if an explicit group went stale or Cargo built a target kind we cannot select. */
export function testLanes(packages, artifacts) {
  const targets = inventory(packages, artifacts);
  const integrations = new Set(targets.filter((t) => t.kind.includes('test')).map((t) => t.name));
  const bins = targets.filter((t) => t.kind.includes('bin'));
  const libs = targets.filter((t) => t.kind.includes('lib'));
  if (!libs.length || bins.length + libs.length + integrations.size !== targets.length) {
    throw new GateError('Expected library, binary and integration test targets only.');
  }
  for (const name of [...SERIAL, ...SIZE, ...KILL]) {
    if (!integrations.delete(name)) throw new GateError(`Missing or repeated test group: ${name}`);
  }
  if (!integrations.size)
    throw new GateError('No remaining integration tests for the fourth lane.');
  const tests = (names) => names.flatMap((name) => ['--test', name]);
  return {
    serial: tests(SERIAL),
    size: tests(SIZE),
    kill: tests(KILL),
    unit: ['--lib', ...bins.flatMap((t) => ['--bin', t.name])],
    other: tests([...integrations]),
  };
}

// Cargo's unfiltered test build checks implicit examples and auxiliary binaries too.
// Diagnostics stay on stderr. stdout contains one JSON object per build event.
async function buildWorkspace(base, env) {
  let log = '';
  await runWithTestLimit(
    'cargo',
    [...base, '--no-run', '--message-format=json-render-diagnostics'],
    {
      env,
      output: {
        write(chunk) {
          log += chunk;
        },
      },
    },
  );
  return log
    .trim()
    .split(/\r?\n/)
    .map((line) => JSON.parse(line));
}

async function tagged(name, args, env, signal) {
  const tag = `[${name}] `;
  let pending = '';
  const output = {
    write(chunk) {
      const lines = (pending + chunk).split('\n');
      pending = lines.pop();
      for (const line of lines) process.stdout.write(`${tag}${line}\n`);
    },
  };
  console.log(`${tag}start`);
  try {
    await runWithTestLimit('cargo', args, {
      env,
      output,
      signal,
      singleThread: signal !== undefined,
    });
  } finally {
    if (pending) console.log(tag + pending);
    console.log(`${tag}end`);
  }
}

/** The serial targets share four slots, followed by four one-slot commands. A hang or
 * setup failure stops the others; ordinary failures accumulate through the doctests. */
export async function runTestLanes(base, env, packages, failures) {
  const artifacts = await buildWorkspace(base, env);
  const { serial, ...parallel } = testLanes(packages, artifacts);
  // Report Cargo's own freshness flags for the workspace, not the age of a cache entry.
  for (const row of artifacts) {
    if (row.reason !== 'compiler-artifact' || row.profile.test) continue;
    if (row.target.kind.includes('lib') && row.target.name.startsWith('wirecatch_'))
      console.log('Workspace library:', row.target.name, 'fresh:', row.fresh);
    if (row.target.name === 'media_tool_release') console.log('Release helper fresh:', row.fresh);
  }
  async function run(name, flags, signal) {
    try {
      await tagged(name, [...base, ...flags], env, signal);
    } catch (error) {
      const message = `[${name}] ${error.message}`;
      if (error instanceof TestCommandFailed) failures.push(message);
      else throw new GateError(message, { cause: error });
    }
  }
  await run('serial', [...serial, '--', '--test-threads', '4']);
  const controller = new AbortController();
  const lanes = Object.entries(parallel).map(([name, flags]) =>
    run(name, [...flags, '--', '--test-threads', '1'], controller.signal).catch((error) => {
      controller.abort(error);
    }),
  );
  await Promise.all(lanes);
  controller.signal.throwIfAborted();
  await run('doc', ['--doc']);
}
