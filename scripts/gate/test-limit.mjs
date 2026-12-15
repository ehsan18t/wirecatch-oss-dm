// Runs `cargo test` so that a test that hangs fails the check by name, before the CI job's own limit cancels the job and loses its log (D174).
import { spawn, spawnSync } from 'node:child_process';
import { describe, GateError, ROOT, startFailure } from './process.mjs';

/** Added to libtest's notice at 60 seconds, so a test gets 5 minutes: two `PATIENCE` waits that run out, and then some. */
export const LIMIT_AFTER_NOTICE_MS = 4 * 60 * 1000;
const NOTICE_MS = 60_000;
/** How long to read on after cargo exits: a child a test leaked can hold the pipe open forever. */
const DRAIN_MS = 5000;

// Not anchored: a child a test started shares this pipe and can leave half a line before them.
const NOTICE = /\btest (.+) has been running for over \d+ seconds/;
const RESULT = /\btest (.+) \.\.\. /;
/** What libtest adds to a name in a result line, and not in its notice. */
const TEST_MODE = / - (?:should panic|compile fail|compile)$/;
/** A binary's first and last lines: one that aborts prints no last line. */
const BINARY_EDGE = /\btest result: |\brunning \d+ tests?\b/;
const PASSED = /^test result: ok\. [1-9]\d* passed;/;

/** The signals that end this process: the test binaries, in their own group, would run on. */
const ENDING_SIGNALS = ['SIGINT', 'SIGTERM', 'SIGHUP'];

/** Follows libtest's lines and calls `onHang` when a test it gave notice of runs out its limit. */
function testWatch(limitMs, onHang) {
  const timers = new Map();
  const forget = (name) => {
    clearTimeout(timers.get(name));
    timers.delete(name);
  };
  const clear = () => {
    for (const name of timers.keys()) forget(name);
  };
  const line = (text) => {
    const notice = NOTICE.exec(text);
    const result = RESULT.exec(text);
    if (notice) {
      timers.set(
        notice[1],
        setTimeout(() => {
          onHang([...timers.keys()]);
        }, limitMs),
      );
    } else if (result) forget(result[1].replace(TEST_MODE, ''));
    else if (BINARY_EDGE.test(text)) clear();
  };
  return { line, clear };
}

// With --test-threads 1 libtest flushes the name before the test starts, without
// a newline, and never prints a 60-second notice. Watch only libtest binaries:
// a custom harness (panics) has no "running N tests" header.
function singleThreadWatch(limitMs, onHang) {
  let running = false;
  let current;
  let timer;
  const clear = () => {
    clearTimeout(timer);
    current = undefined;
  };
  const start = (text) => {
    if (!running) return;
    const name = /\btest (\S+)(?: - should panic)? \.\.\. /.exec(text)?.[1];
    // A prefix can be seen more than once as further chunks arrive. Neither
    // those nor a child's bare "ok" or "FAILED" must extend or disarm the limit.
    if (!name || name === current) return;
    clear();
    current = name;
    timer = setTimeout(onHang, limitMs, [name]);
  };
  const line = (text) => {
    if (/\brunning \d+ tests?\s*$/.test(text)) {
      clear();
      running = true;
    } else if (/\btest result: (?:ok|FAILED)\./.test(text)) {
      clear();
      running = false;
    } else start(text);
  };
  return { line, partial: start, clear };
}

/** Stops cargo and the test binary under it. */
function stopTree(child) {
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
  } else {
    try {
      process.kill(-child.pid, 'SIGKILL');
    } catch (error) {
      // The group is gone once its last process has ended.
      if (error.code !== 'ESRCH') throw error;
    }
  }
}

/** Own process group on Unix, so the whole tree can be stopped: Ctrl+C and a closed terminal then no longer reach it by themselves. */
function passOnInterrupt(child) {
  if (process.platform === 'win32') return () => undefined;
  const interrupted = () => {
    stopTree(child);
    process.exit(1);
  };
  for (const signal of ENDING_SIGNALS) process.on(signal, interrupted);
  return () => {
    for (const signal of ENDING_SIGNALS) process.off(signal, interrupted);
  };
}

// An exited test command can be followed by another when fail-fast is disabled.
export class TestCommandFailed extends GateError {}

function hangError(names, totalMs) {
  const minutes = Math.round(totalMs / 60_000);
  return new GateError(
    `Stopped the run, so later test binaries did not run: no result after about ${String(minutes)} minutes from ${names.join(', ')}. Find what the test waits for; a wait is bounded by PATIENCE.`,
  );
}

/** Shows the command's output as `run` does, and throws a `GateError` naming any test that hangs. */
export function runWithTestLimit(
  command,
  args,
  {
    env,
    singleThread = false,
    signal,
    limitMs = singleThread ? NOTICE_MS + LIMIT_AFTER_NOTICE_MS : LIMIT_AFTER_NOTICE_MS,
    drainMs = DRAIN_MS,
    output = process.stdout,
    requirePassingTest = false,
  } = {},
) {
  return new Promise((resolve, reject) => {
    signal?.throwIfAborted();
    console.log(`\n$ ${[command, ...args].join(' ')}`);
    const child = spawn(command, args, {
      cwd: ROOT,
      stdio: ['inherit', 'pipe', 'inherit'],
      env: { ...process.env, ...env },
      detached: process.platform !== 'win32',
    });
    let hung = null;
    let rest = '';
    let sawPassingTest = false;
    const live = () => child.pid && child.exitCode === null && child.signalCode === null;
    const stop = () => {
      if (live()) stopTree(child);
    };
    signal?.addEventListener('abort', stop, { once: true });
    const observe = singleThread ? singleThreadWatch : testWatch;
    const watch = observe(limitMs, (names) => {
      if (singleThread && !live()) return;
      hung ??= names;
      stopTree(child);
    });
    const stopForwarding = passOnInterrupt(child);
    child.on('error', (error) => {
      stopForwarding();
      reject(startFailure(command, args, error));
    });
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      output.write(chunk);
      const lines = (rest + chunk).split('\n');
      rest = lines.pop();
      for (const line of lines) {
        watch.line(line);
        if (requirePassingTest && PASSED.test(line)) sawPassingTest = true;
      }
      watch.partial?.(rest);
    });
    child.on('exit', () => {
      setTimeout(() => {
        child.stdout.destroy();
      }, drainMs).unref();
    });
    child.on('close', (status, killedBy) => {
      signal?.removeEventListener('abort', stop);
      stopForwarding();
      watch.clear();
      if (signal?.aborted) reject(signal.reason);
      else if (hung) reject(hangError(hung, singleThread ? limitMs : limitMs + NOTICE_MS));
      else if (signal && killedBy)
        reject(new GateError(`${describe(command, args)} stopped by ${killedBy}.`));
      else if (status === 0) {
        // Cargo exits successfully even when a filter matches no tests.
        if (requirePassingTest && !sawPassingTest) {
          reject(new TestCommandFailed(`${describe(command, args)} passed no tests.`));
        } else {
          resolve();
        }
      } else {
        reject(
          new TestCommandFailed(`${describe(command, args)} failed with status ${String(status)}.`),
        );
      }
    });
  });
}
