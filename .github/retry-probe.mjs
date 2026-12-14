// Temporary comparison only. Run once in the disposable Windows candidate checkout.
// Cargo builds the extra binary with the same features as wirecatch in the timed
// workspace build. It isn't a test target, and no shipped CLI reads a test switch.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';

if (process.env.GITHUB_ACTIONS !== 'true' || process.env.RUNNER_OS !== 'Windows') {
  throw new Error('The retry probe edits a disposable Windows Actions checkout only.');
}

function cli(file) {
  return new URL('../crates/cli/' + file, import.meta.url);
}

function checked(file, sha) {
  const source = readFileSync(cli(file), 'utf8').replaceAll('\r\n', '\n');
  if (createHash('sha256').update(source).digest('hex') !== sha) {
    throw new Error(file + ' differs from the measured revision. Refusing to patch it.');
  }
  return source;
}

const manifest = checked(
  'Cargo.toml',
  'c244424f0706a628ed3da9c9257541caf90dee037da634b093619bce807cbbc2',
);
const main = checked(
  'src/main.rs',
  'a82ffc778cc2ed5444939973a7dbdf1ead6cabc340d4b409111d1fa0cc7a350c',
);
const tests = checked(
  'tests/fault_sizes.rs',
  '83b9dca8b81ae3ad4fa50dc8e957a5846747a4cecacd42c88616cf7793de0ff7',
);

// Scale the initial delay and cap by 1/50. Keep the CLI's retry budget and engine.
const probe = main.replace(
  '    request.options.host_pace',
  `    request.options.retry_backoff =
        wirecatch_engine::Backoff::new(Duration::from_millis(10), Duration::from_millis(200));
    request.options.host_pace`,
);
// Only the four repeated refusals. In particular the 500 ms smoke still runs wirecatch.
const routed = tests.replace(
  /(fn refused\([\s\S]*?)    let ran = cli\(EXE,/,
  `$1    let exe = match name {
        "short-always" | "chunked-always-untagged" | "chunked-always" | "empty-answers" => {
            env!("CARGO_BIN_EXE_wirecatch-retry-probe")
        }
        _ => EXE,
    };
    let ran = cli(exe,`,
);
if (probe === main || routed === tests) throw new Error('Retry probe insertion failed.');

writeFileSync(cli('retry-probe.rs'), probe, { flag: 'wx' });
writeFileSync(
  cli('Cargo.toml'),
  manifest +
    `
[[bin]]
name = "wirecatch-retry-probe"
path = "retry-probe.rs"
test = false
bench = false
doc = false
`,
);
writeFileSync(cli('tests/fault_sizes.rs'), routed);
console.log('Installed the 10–200 ms retry probe for four fault_sizes cases.');
