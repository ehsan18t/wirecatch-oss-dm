// Timers only. Never runs during the ordinary gates or in an installed binary.
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { strict as assert } from 'node:assert';

function edit(path, update) {
  const body = readFileSync(path, 'utf8').replaceAll('\r\n', '\n');
  const revised = update(body);
  if (body !== revised) writeFileSync(path, revised);
}

function once(s, a, b) {
  assert.equal(s.split(a).length, 2, 'source anchor: ' + a);
  return s.replace(a, b);
}

function measured(s, fn, key) {
  const pattern = new RegExp('\\bfn ' + fn + '(?:<[^>]+>)?\\([^{]+\\{', 'g');
  assert.equal(s.match(pattern)?.length, 1, fn);
  return s.replace(pattern, '$&\n    let _profile = wirecatch_test_support::profile::time("' + key + '");');
}

export function instrument() {
  assert.equal(execFileSync('git', ['rev-parse', 'HEAD:crates'], {encoding:'utf8'}).trim(),
    '928da0a15df306ec9845c180301917670c59657b');
  execFileSync('git', ['diff', '--exit-code', 'HEAD', '--', 'crates']);
  edit('crates/test-support/src/lib.rs', s => s + '\n' + readFileSync('.github/serial-samples.rs', 'utf8'));

  // Separate generation, reads and SHA work while checking exactly the same bytes.
  edit('crates/test-support/src/faults.rs', s => {
    s = once(s, 'struct State {\n    sent:', 'struct State {\n    last_body: Option<Instant>,\n    sent:');
    s = once(s, 'state.sent += take;', 'state.sent += take;\n            state.last_body = Some(Instant::now());');
    s = once(s, 'impl FaultServer {', 'impl FaultServer {\n    pub fn last_body(&self) -> Option<Instant> { self.shared.state.lock().unwrap().last_body }');
    for (const [anchor,key] of [
      ['let n = file.read(&mut read).map_err(|e| e.to_string())?;', 'read'],
      ['got.update(&read[..n]);','hash'],
      ['fill(seed, at, &mut made[..inside]);','generate'],
      ['want.update(&made[..inside]);','hash'],
      ['file.read_exact(&mut read[..take])\n                .map_err(|e| format!("kept range {start}..{end} at {at}: {e}"))?;', 'read_kept'],
      ['fill(seed, at, &mut made[..take]);\n            if read[..take]', 'generate_kept'],
    ]) {
      const first = anchor.split('\n            if read')[0];
      s = once(s,anchor,'let stamp = Instant::now();\n' + first + '\ncrate::profile::record("' + key + '", stamp.elapsed().as_micros());' + anchor.slice(first.length));
    }
    for (const [anchor,key] of [
      ['pub fn check_file(path: &Path, seed: u64, len: u64) -> Result<String, String> {','check'],
      ['pub fn check_kept(part: &Path, kept: &[(u64, u64)], seed: u64) -> Result<(), String> {','check_kept'],
      ['pub fn start(mut command: Command, logs: &Path, keep_stdin_open: bool) -> Self {','spawn'],
      ['pub fn kill(&mut self) {','kill'],
    ]) s=once(s,anchor,anchor+'\n        let _profile = crate::profile::time("'+key+'");');
    return s;
  });

  // Time the actual flush and sparse-clear operations, not a substitute fixture.
  edit('crates/engine/src/storage.rs', s => {
    const a = 'file.sync_data().context(IoAction::Flush, part)?;\n        // Fully written';
    s = once(s, a, '#[cfg(windows)] let flush_start = std::time::Instant::now();\n        file.sync_data().context(IoAction::Flush, part)?;\n        #[cfg(windows)] let after_flush = std::time::Instant::now();\n        // Fully written');
    return once(s,'if let Err(e) = windows::set_sparse(&file, false) {',
      'if let Err(e) = {\n' +
      '            let sparse_result = windows::set_sparse(&file, false);\n' +
      '            let after_sparse = std::time::Instant::now();\n' +
      '            if len > (1u64 << 32) {\n' +
      '                eprintln!("WC_FINISH {} {} {}", (after_flush-flush_start).as_micros(), (after_sparse-after_flush).as_micros(), u8::from(sparse_result.is_ok()));\n' +
      '            }\n            sparse_result\n        } {');
  });

  edit('crates/cli/tests/fault_large.rs', s => {
    s = measured(s,'earlier_run','setup');
    s = measured(s,'assert_tail_saved','verify_tail');
    s = measured(s,'one_at_a_time','lock');
    s = s.replace(/fn (a_run_\w+)\(\) -> TestResult \{\n    let _turn/g,'fn $1() -> TestResult {\n    let mut sample = wirecatch_test_support::profile::case("$1");\n    let _turn');
    s = once(s, '    let mut run = cli(', '    let first = std::time::Instant::now();\n    let mut run = cli(');
    s = once(s, '    run.kill();', '    run.kill();\n    wirecatch_test_support::profile::record("first_through_kill",first.elapsed().as_micros());');
    s = s.replaceAll('    let ran = cli(EXE, &scratch, &server.url(NAME)).ended(BOUND);',
      '    let start = std::time::Instant::now();\n' +
      '    let ran = cli(EXE, &scratch, &server.url(NAME)).ended(BOUND);\n' +
      '    let exit = std::time::Instant::now();\n' +
      '    use wirecatch_test_support::profile::record;\n' +
      '    record("cli", (exit-start).as_micros());\n' +
      '    if let Some(last) = server.last_body() {\n' +
      '        record("to_last_write",last.saturating_duration_since(start).as_micros());\n' +
      '        record("after_last_write",exit.saturating_duration_since(last).as_micros());\n' +
      '    }\n    record("server_bytes",u128::from(server.sent()));\n' +
      '    for line in ran.stderr.lines().filter_map(|s|s.strip_prefix("WC_FINISH ")) {\n' +
      '        for (key,value) in ["flush","clear_sparse","clear_ok"].into_iter().zip(line.split_whitespace()) {\n' +
      '            record(key,value.parse().unwrap());\n' +
      '        }\n    }');
    s = s.replace(/(    let _turn = one_at_a_time\(\);[\s\S]*?)    Ok\(\(\)\)/g,'$1    sample.teardown();\n    Ok(())');
    assert.equal(s.match(/sample\.teardown/g)?.length, 2);
    return s;
  });
  const root = 'crates/core/tests/manager/';
  let count = 0;
  for (const file of readdirSync(root).filter(f=>f.endsWith('.rs'))) {
    edit(root+file, body => {
      let s = body.replace(/#\[tokio::test[^\n]*\]\n(?:#\[[^\n]+\]\n)*async fn (\w+)\(\)\s*(?:->\s*TestResult)?\s*\{/g, (head,name) => {
        count++;
        return head + '\n    let _sample = wirecatch_test_support::profile::case("' + file.slice(0,-3) + '::' + name + '");';
      });
      const spans = {
        'common.rs': ['build_with','open','tune','shutdown','wait_until'],
        'media_support.rs': ['pack','publish','signer','install','next_event'],
        'fault_kill.rs': ['open','child','completed'],
      };
      for (const fn of spans[file]??[]) s = measured(s,fn,fn);
      if (file==='fault_kill.rs') {
        s = s.replaceAll('for round in 0..ROUNDS {','for round in 0..ROUNDS {\n        let _round = wirecatch_test_support::profile::time("round");');
      }
      return s;
    });
  }
  assert.equal(count,357,'Manager test declarations');
}
