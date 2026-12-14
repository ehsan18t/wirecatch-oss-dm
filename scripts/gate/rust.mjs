// The Rust checks: lint policy, clippy, tests, the published engine, and the cargo tools the supply-chain checks use.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { join, relative } from 'node:path';
import { performance } from 'node:perf_hooks';
import { capture, cargo, cargoMetadata, GateError, options, ROOT, run } from './process.mjs';
import { runWithTestLimit, TestCommandFailed } from './test-limit.mjs';

/** Features every workspace-wide cargo command needs. `test-overrides` exists for the bridge's end-to-end tests only and is never enabled in a build. */
export const TEST_FEATURES = ['--features', 'wirecatch-bridge/test-overrides'];

/** Cargo tools some checks run, at the versions both `--install-tools` (built from source) and CI (prebuilt, from `--tool-specs`) install. */
export const TOOLS = {
  'cargo-deny': '0.19.0',
  'cargo-machete': '0.9.2',
};

export const DESKTOP_CRATE = 'wirecatch-desktop';
export const BRIDGE_CRATE = 'wirecatch-bridge';
const ENGINE_CRATE = 'wirecatch-engine';
/** Folders the published engine must not ship: its tests and examples use the unpublished test-support crate, so they cannot build from the package. */
const UNPACKAGED_ENGINE_FOLDERS = ['tests/', 'examples/'];

export const DENY_WARNINGS = ['--', '-D', 'warnings'];

function requireCargoTool(tool) {
  const subcommand = tool.replace(/^cargo-/, '');
  const probe = spawnSync('cargo', [subcommand, '--version'], { cwd: ROOT, encoding: 'utf8' });
  if (probe.status !== 0) {
    throw new GateError(
      `${tool} is not installed. Install the version CI uses with \`node scripts/gate.mjs --install-tools\`.`,
    );
  }
}

export function installTools() {
  for (const [tool, version] of Object.entries(TOOLS)) {
    cargo('install', tool, '--version', version, '--locked');
  }
}

/** The tools as `name@version`, comma separated: the `tool` input of the installer CI uses (taiki-e/install-action). */
export function toolSpecs(tools = TOOLS) {
  return Object.entries(tools)
    .map(([tool, version]) => `${tool}@${version}`)
    .join(',');
}

/** Whether a manifest has `workspace = true` inside its `[lints]` table. */
function followsWorkspaceLints(manifest) {
  const table = /^\[lints\][^\S\r\n]*\r?\n([\s\S]*?)(?=^\[|(?![\s\S]))/m.exec(manifest);
  return table !== null && /^\s*workspace\s*=\s*true\s*(?:#.*)?$/m.test(table[1]);
}

/** Every crate opts into `[workspace.lints]`, so no crate can quietly follow a weaker policy. */
function lintPolicy() {
  const problems = [];
  for (const pkg of cargoMetadata().packages) {
    if (!followsWorkspaceLints(readFileSync(pkg.manifest_path, 'utf8'))) {
      const where = relative(ROOT, pkg.manifest_path);
      problems.push(
        `${where}: add \`[lints] workspace = true\`; every crate follows the workspace lint policy.`,
      );
    }
  }
  if (problems.length > 0) throw new GateError(problems.join('\n'));
}

function desktopExclusion({ desktop }) {
  return desktop ? [] : ['--exclude', DESKTOP_CRATE];
}

function clippy() {
  cargo(
    'clippy',
    '--workspace',
    ...desktopExclusion(options),
    '--all-targets',
    '--locked',
    ...TEST_FEATURES,
    ...DENY_WARNINGS,
  );
  // The bridge as it ships: without the test-only feature, code behind `cfg(not(feature = "test-overrides"))` is linted too.
  cargo('clippy', '-p', BRIDGE_CRATE, '--all-targets', '--locked', ...DENY_WARNINGS);
  // The desktop crate alone, its tests included, so a feature it needs but only another crate turns on cannot hide behind the workspace build.
  if (options.desktop)
    cargo('clippy', '-p', DESKTOP_CRATE, '--all-targets', '--locked', ...DENY_WARNINGS);
}

/** The arguments of the one `cargo test` run: every crate, the desktop crate included, in one feature resolution, so the dependencies are built once. */
export function testArguments({ desktop, failFast }) {
  return [
    'test',
    '--workspace',
    ...desktopExclusion({ desktop }),
    '--locked',
    ...(failFast ? [] : ['--no-fail-fast']),
    ...TEST_FEATURES,
  ];
}

/** The variable the tests that start the bridge read, from its one home. */
export function bridgeVariable() {
  const home = join('crates', 'test-support', 'src', 'bridge.rs');
  const found = /\bBRIDGE_VARIABLE: &str = "(\w+)"/.exec(readFileSync(join(ROOT, home), 'utf8'));
  if (!found) throw new GateError(`${home} no longer names BRIDGE_VARIABLE.`);
  return found[1];
}

/** The bridge the workspace test build makes, with `test-overrides` (TEST_FEATURES), and the bridge's own tests run. Every other test that starts the bridge takes this one: building their own would resolve features apart from the workspace and relink this file. */
function workspaceBridge() {
  const metadata = cargoMetadata();
  const bin = metadata.packages
    .find((pkg) => pkg.name === BRIDGE_CRATE)
    ?.targets.find((target) => target.kind.includes('bin'));
  if (!bin) throw new GateError(`${BRIDGE_CRATE} has no executable target.`);
  const file = process.platform === 'win32' ? `${bin.name}.exe` : bin.name;
  return join(metadata.target_directory, 'debug', file);
}

// AccessKit's standalone lock includes its test dependencies, which the app does not need.
function accessKitBackportTest() {
  const { packages, target_directory: target } = cargoMetadata({ deps: true });
  const adapter = packages.find((pkg) => pkg.name === 'accesskit_windows' && !pkg.source);
  if (!adapter) throw new GateError('Cargo did not resolve the patched AccessKit Windows crate.');
  return [
    'test',
    '--locked',
    '--manifest-path',
    adapter.manifest_path,
    '--target-dir',
    target,
    '--lib',
    'backport_tests::',
  ];
}

/** A hang or setup failure still stops the run, without hiding earlier test failures. */
export function deferTestFailure(failures, error) {
  if (options.failFast || !(error instanceof TestCommandFailed)) {
    if (failures.length > 0) console.error(failures.join('\n'));
    throw error;
  }
  failures.push(error.message);
}

// Temporary draft-only measurement after the complete gate test run. No change to the gate itself.
async function compareFaultTests(env) {
  const threads = availableParallelism();
  console.log('CLI fault test budget:', threads, 'threads across both test binaries');
  if (threads < 4) return; // Single-threaded libtest gives no hang notices.
  const base = testArguments(options);
  const kill = 'fault_kill';
  const sizes = 'fault_sizes';
  run('cargo', [...base, '--test', kill, '--test', sizes, '--no-run'], { env });
  const suite = (name, count) =>
    runWithTestLimit(
      'cargo',
      [...base, '--test', name, '--', '--test-threads', String(count), '--show-output'],
      { env },
    );
  const half = Math.floor(threads / 2);
  for (const mode of ['serial', 'overlap', 'overlap', 'serial']) {
    const start = performance.now();
    if (mode === 'serial') {
      await suite(kill, threads);
      await suite(sizes, threads);
    } else {
      await Promise.all([suite(kill, half), suite(sizes, threads - half)]);
    }
    console.log('CLI fault pair:', mode, Math.round(performance.now() - start), 'ms');
  }
}

async function test() {
  const commands = [testArguments(options)];
  if (process.platform === 'win32' && options.desktop) {
    // The patched crates are outside the workspace, so --workspace excludes their tests.
    commands.push(
      ['test', '--locked', '-p', 'gpui-pre-windows', '--lib', 'activation_tests::'],
      accessKitBackportTest(),
    );
  }
  const env = { [bridgeVariable()]: workspaceBridge() };
  const failures = [];
  for (const args of commands) {
    try {
      await runWithTestLimit('cargo', args, { env });
    } catch (error) {
      deferTestFailure(failures, error);
    }
  }
  if (failures.length > 0) throw new TestCommandFailed(failures.join('\n'));
  if (
    process.env.GITHUB_EVENT_NAME === 'pull_request' &&
    process.env.GITHUB_HEAD_REF === 'test/cli-paired-scheduling'
  ) {
    await compareFaultTests(env);
  }
}

/** The published engine still builds with the oldest Rust its manifest promises. */
function msrv() {
  const engine = cargoMetadata().packages.find((p) => p.name === ENGINE_CRATE);
  const version = engine?.rust_version;
  if (!version)
    throw new GateError(
      `${ENGINE_CRATE} has no rust-version in its manifest; it is published and must state one.`,
    );
  run('rustup', ['toolchain', 'install', version, '--profile', 'minimal']);
  cargo(`+${version}`, 'check', '-p', ENGINE_CRATE, '--locked');
}

/** Builds the engine as published, then checks the package ships the library only (`include` in its Cargo.toml). */
function enginePackage() {
  cargo('package', '-p', ENGINE_CRATE, '--locked', '--allow-dirty');
  const files = capture('cargo', [
    'package',
    '-p',
    ENGINE_CRATE,
    '--list',
    '--locked',
    '--allow-dirty',
  ])
    .out.split(/\r?\n/)
    .map((line) => line.trim().replaceAll('\\', '/'))
    .filter(Boolean);
  const shipped = files.filter((file) =>
    UNPACKAGED_ENGINE_FOLDERS.some((folder) => file.startsWith(folder)),
  );
  if (shipped.length > 0) {
    throw new GateError(
      `The ${ENGINE_CRATE} package must ship the library only, but it lists:\n${shipped.join('\n')}\nKeep \`include\` in crates/engine/Cargo.toml to the library's files.`,
    );
  }
}

export const RUST_CHECKS = {
  fmt: () => cargo('fmt', '--all', '--check'),
  'lint-policy': lintPolicy,
  clippy,
  'clippy-http3': () =>
    cargo(
      'clippy',
      '-p',
      ENGINE_CRATE,
      '-p',
      'wirecatch-cli',
      '--all-targets',
      '--locked',
      '--features',
      'wirecatch-engine/http3,wirecatch-cli/http3',
      ...DENY_WARNINGS,
    ),
  test,
  // The engine with its off-by-default http3 feature, which no other check compiles into a test.
  'test-http3': () =>
    runWithTestLimit('cargo', [
      'test',
      '-p',
      ENGINE_CRATE,
      '--locked',
      '--features',
      'http3',
      ...(options.failFast ? [] : ['--no-fail-fast']),
    ]),
  // With every feature, as docs.rs builds them (`package.metadata.docs.rs` in the engine's Cargo.toml).
  'engine-docs': () =>
    run('cargo', ['doc', '-p', ENGINE_CRATE, '--no-deps', '--locked', '--all-features'], {
      env: { RUSTDOCFLAGS: '-D warnings' },
    }),
  // Every other library's documentation, so a broken or private link fails here as the engine's does. The desktop app is a program, not a library to document.
  docs: () =>
    run(
      'cargo',
      [
        'doc',
        '--workspace',
        '--lib',
        '--no-deps',
        '--locked',
        '--exclude',
        ENGINE_CRATE,
        '--exclude',
        DESKTOP_CRATE,
      ],
      { env: { RUSTDOCFLAGS: '-D warnings' } },
    ),
  // Verifies the package builds as published and ships the library only; git cleanliness is not its concern, so it also runs before a change is committed.
  'engine-package': enginePackage,
  msrv,
  deny: () => {
    requireCargoTool('cargo-deny');
    cargo('deny', '--locked', 'check');
  },
  'unused-deps': () => {
    requireCargoTool('cargo-machete');
    cargo('machete');
  },
};
