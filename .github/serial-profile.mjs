// Diagnostic only. Keep the production CI gate and ordinary source checkout independent.
import { strict as assert } from 'node:assert';
import { runWithTestLimit } from '../scripts/gate/test-limit.mjs';
import { instrument } from './serial-instrument.mjs';

if (process.env.GITHUB_ACTIONS !== 'true' || process.platform !== 'win32') {
  throw Error('Run this only in the dedicated Windows Actions checkout.');
}

instrument();

const base = ['test','--workspace','--locked','--no-fail-fast','--features','wirecatch-bridge/test-overrides'];
const targets = ['--test','fault_large','--test','manager'];
const optimize = ['--config','profile.test.package.wirecatch-test-support.opt-level=2'];

async function measure(name, args) {
  console.log('PROFILE start ' + name);
  let data = '';
  const start = performance.now();
  await runWithTestLimit('cargo', args, { output: { write(chunk) {
    process.stdout.write(chunk);
    data += chunk;
  }}});
  console.log('PROFILE end ' + name + ' elapsed_ms=' + Math.round(performance.now() - start));
  return data;
}

async function trial(name, opts, subset=false) {
  const args = [...base,...opts,...(subset?['--test','manager']:targets)];
  if (!subset) await measure(name+'-build',[...args,'--no-run']);
  const data = await measure(name,[...args,'--','--test-threads','4',...(subset?['fault_kill::']:[])]);
  const lines = data.split(/\r?\n/);
  const labels = lines.filter(s=>/^test .+ \.\.\. (ok|ignored)/.test(s)).sort();
  const samples = lines.filter(s=>s.startsWith('SAMPLE '));
  assert.equal(labels.length, subset ? 8 : 358);
  assert.equal(samples.length, labels.length-1);
  assert.deepEqual(samples.map(s=>s.split(' ')[1]).sort(),
    labels.filter(s=>s.endsWith(' ... ok')).map(s=>s.slice(5,-7)).sort());
  if (!subset) {
    const large = samples.filter(s=>s.startsWith('SAMPLE a_run_'));
    assert.equal(large.length,2);
    for (const row of large) assert.match(row,/ clear_sparse=\d+\/1 /);
  }
  return {labels,samples};
}

// The paired optimization is justified only by measurable verification work.
// Sums below are concurrent test time, not predicted job savings.
const control = await trial('control',[]);
const verifyUs = control.samples.reduce((sum,line)=>
  sum + [...line.matchAll(/ (?:generate|generate_kept|hash)=(\d+)\//g)].reduce((v,m)=>v+Number(m[1]),0),0);
console.log('PROFILE control cumulative generation and hash us=' + verifyUs);
if (verifyUs >= 5_000_000) {
  const candidate = await trial('helper-opt2',optimize);
  assert.deepEqual(candidate.labels, control.labels);
  // Reverse the order for the seven killed-manager cases, with fresh processes.
  const repeat = await trial('helper-opt2-recovery',optimize,true);
  const baseline = await trial('control-recovery',[],true);
  assert.deepEqual(repeat.labels, baseline.labels);
  assert.deepEqual(baseline.labels,control.labels.filter(s=>s.startsWith('test fault_kill::')));
  console.log('PROFILE both comparisons matched all case names and outcomes.');
} else {
  console.log('PROFILE skipped the optional comparison: under five cumulative seconds.');
}
