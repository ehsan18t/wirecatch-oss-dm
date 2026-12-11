import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { GateError, ROOT } from '../gate/process.mjs';
import {
  compileInstaller,
  findIscc,
  isccArgs,
  isccCandidates,
  isInnoVersionSupported,
  locateIscc,
  MIN_INNO_VERSION,
  parseInnoVersion,
  parseIsccMessages,
  windowsTargetConfig,
  WIZARD_SIDEBAR_TIERS,
  WIZARD_SMALL_TIERS,
} from './windows.mjs';

const WINDOWS_PACKAGING = join(ROOT, 'crates', 'desktop', 'packaging', 'windows');
const INSTALLER_SCRIPT = readFileSync(join(WINDOWS_PACKAGING, 'installer.iss'), 'utf8');
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const EXPECTED_SIDEBAR_LIGHT = new Map(
  WIZARD_SIDEBAR_TIERS.map(([dpi, dims]) => [`wizard-sidebar-light-${dpi}.png`, dims]),
);
const EXPECTED_SIDEBAR_DARK = new Map(
  WIZARD_SIDEBAR_TIERS.map(([dpi, dims]) => [`wizard-sidebar-dark-${dpi}.png`, dims]),
);
const EXPECTED_SMALL_SIZES = new Map(
  WIZARD_SMALL_TIERS.map(([dpi, dims]) => [`wizard-small-${dpi}.png`, dims]),
);

function pngDimensions(file) {
  const bytes = readFileSync(file);
  assert.ok(bytes.subarray(0, PNG_SIGNATURE.length).equals(PNG_SIGNATURE), `${file} is not a PNG`);
  return [bytes.readUInt32BE(16), bytes.readUInt32BE(20)];
}

function directiveValues(name) {
  const match = new RegExp(`^${name}=(.+)$`, 'm').exec(INSTALLER_SCRIPT);
  assert.ok(match, `installer.iss must define ${name}`);
  return match[1].split(',').map((item) => item.trim());
}

test('ISCC discovery prefers the explicit environment variable', () => {
  const custom = String.raw`D:\tools\ISCC.exe`;
  assert.deepEqual(findIscc({ env: { ISCC: custom }, exists: (file) => file === custom }), {
    path: custom,
  });
  assert.deepEqual(findIscc({ env: { ISCC: custom }, exists: () => false }), {
    searched: [custom],
  });
});

test('ISCC discovery prefers 64-bit Inno Setup 7 with Windows separators and falls back to 32-bit', () => {
  const env = {
    ProgramW6432: String.raw`C:\Program Files`,
    ProgramFiles: String.raw`C:\Program Files (x86)`,
    'ProgramFiles(x86)': String.raw`C:\Program Files (x86)`,
  };
  const x64 = String.raw`C:\Program Files\Inno Setup 7\ISCC.exe`;
  const x86 = String.raw`C:\Program Files (x86)\Inno Setup 7\ISCC.exe`;
  assert.deepEqual(findIscc({ env, exists: (file) => file === x64 || file === x86 }), {
    path: x64,
  });
  assert.deepEqual(findIscc({ env, exists: (file) => file === x86 }), {
    path: x86,
  });
  assert.deepEqual(findIscc({ env, exists: () => false }), { searched: [x64, x86] });
  assert.deepEqual(
    isccCandidates({ ProgramW6432: '', ProgramFiles: '', 'ProgramFiles(x86)': '' }),
    [x64, x86],
  );
  assert.deepEqual(
    isccCandidates({ ProgramFiles: String.raw`D:\Apps`, 'ProgramFiles(x86)': String.raw`D:\Apps` }),
    [String.raw`D:\Apps\Inno Setup 7\ISCC.exe`],
  );
});

test('Inno Setup versions compare numerically against the minimum', () => {
  assert.deepEqual(parseInnoVersion('7.1.1\r\n'), [7, 1, 1]);
  assert.equal(parseInnoVersion('not a version'), null);
  assert.equal(isInnoVersionSupported(MIN_INNO_VERSION), true);
  assert.equal(isInnoVersionSupported('7.10.0'), true);
  assert.equal(isInnoVersionSupported('8.0.0'), true);
  assert.equal(isInnoVersionSupported('7.1.0'), false);
  assert.equal(isInnoVersionSupported('6.7.4'), false);
  assert.equal(isInnoVersionSupported(''), false);
});

test('locateIscc validates compiler presence, launch errors and minimum version', () => {
  const iscc = String.raw`C:\Program Files\Inno Setup 7\ISCC.exe`;
  const env = { ISCC: iscc };
  const exists = () => true;

  assert.equal(
    locateIscc({ env, exists, spawn: () => ({ status: 0, stdout: '7.1.1\r\n' }) }),
    iscc,
  );
  assert.throws(
    () => locateIscc({ env, exists: () => false }),
    (error) => error instanceof GateError && /was not found/.test(error.message),
  );
  assert.throws(
    () => locateIscc({ env, exists, spawn: () => ({ error: new Error('EACCES') }) }),
    (error) =>
      error instanceof GateError && /Could not start Inno Setup.*EACCES/.test(error.message),
  );
  assert.throws(
    () => locateIscc({ env, exists, spawn: () => ({ status: 0, stdout: '7.1.0\n' }) }),
    (error) => error instanceof GateError && /is 7\.1\.0/.test(error.message),
  );
  assert.throws(
    () => locateIscc({ env, exists, spawn: () => ({ status: 2, stdout: '' }) }),
    (error) => error instanceof GateError && /did not answer --version/.test(error.message),
  );
});

test('compileInstaller surfaces JSONL diagnostics and fails on spawn, exit, error or warning', () => {
  const iscc = String.raw`C:\Program Files\Inno Setup 7\ISCC.exe`;
  const defines = { AppName: 'Wirecatch' };

  assert.doesNotThrow(() =>
    compileInstaller(iscc, 'custom.iss', defines, {
      spawn: () => ({ status: 0, stderr: '' }),
    }),
  );
  assert.throws(
    () =>
      compileInstaller(iscc, 'custom.iss', defines, {
        spawn: () => ({ error: new Error('ENOENT') }),
      }),
    (error) =>
      error instanceof GateError && /Could not start Inno Setup.*ENOENT/.test(error.message),
  );
  assert.throws(
    () =>
      compileInstaller(iscc, 'custom.iss', defines, {
        spawn: () => ({
          status: 2,
          stderr: JSON.stringify({
            filename: 'custom.iss',
            line: 12,
            severity: 'error',
            message: 'Syntax error',
          }),
        }),
      }),
    (error) =>
      error instanceof GateError &&
      /exited with 2/.test(error.message) &&
      /ISCC error: custom\.iss:12: Syntax error/.test(error.message),
  );
  assert.throws(
    () =>
      compileInstaller(iscc, 'custom.iss', defines, {
        spawn: () => ({
          status: 0,
          stderr: JSON.stringify({ severity: 'warning', message: 'Unused variable' }),
        }),
      }),
    (error) =>
      error instanceof GateError &&
      /compiler warnings in custom\.iss/.test(error.message) &&
      /ISCC warning: Unused variable/.test(error.message),
  );
  assert.throws(
    () =>
      compileInstaller(iscc, 'custom.iss', defines, {
        spawn: () => ({
          status: 0,
          stderr: JSON.stringify({ severity: 'error', message: 'Unexpected error' }),
        }),
      }),
    (error) =>
      error instanceof GateError &&
      /compiler errors in custom\.iss/.test(error.message) &&
      /ISCC error: Unexpected error/.test(error.message),
  );
});

test('Windows target config matches x64 and ARM64 OS requirements for 64-bit Setup', () => {
  assert.deepEqual(windowsTargetConfig('x64'), { arch: 'x64compatible', minVersion: '10.0' });
  assert.deepEqual(windowsTargetConfig('arm64'), { arch: 'arm64', minVersion: '10.0.22000' });
  assert.equal(windowsTargetConfig('riscv64'), null);
});

test('ISCC arguments enable JSONL diagnostics and isolate ambient IDE sign tools', () => {
  const args = isccArgs({ AppName: 'Wirecatch', Stage: String.raw`C:\stage` }, 'installer.iss');
  assert.deepEqual(args, [
    '--quiet',
    '--messages-jsonl',
    '--no-ide-signtools',
    '/DAppName=Wirecatch',
    String.raw`/DStage=C:\stage`,
    'installer.iss',
  ]);
});

test('ISCC JSONL diagnostics separate warnings from errors and preserve plain text', () => {
  const stderr = [
    JSON.stringify({ severity: 'warning', message: 'Unused variable' }),
    JSON.stringify({ filename: 'installer.iss', line: 42, severity: 'error', message: 'Bad flag' }),
    'Unexpected fatal line',
  ].join('\n');
  assert.deepEqual(parseIsccMessages(stderr), {
    warnings: ['Unused variable'],
    errors: ['installer.iss:42: Bad flag', 'Unexpected fatal line'],
  });
  assert.deepEqual(parseIsccMessages(''), { warnings: [], errors: [] });
});

test('installer.iss uses 64-bit Setup, Wirecatch theme, Welcome page, safe uninstall stop, AppUserModelID and deterministic files', () => {
  assert.match(INSTALLER_SCRIPT, /^SetupArchitecture=x64$/m);
  assert.match(INSTALLER_SCRIPT, /^DisableWelcomePage=no$/m);
  assert.match(INSTALLER_SCRIPT, /^UninstallLogging=yes$/m);
  assert.match(INSTALLER_SCRIPT, /^WizardStyle=modern dynamic hidebevels$/m);
  assert.match(INSTALLER_SCRIPT, /^WizardBackColor=#f7f8fa$/m);
  assert.match(INSTALLER_SCRIPT, /^WizardBackColorDynamicDark=#1a1d23$/m);
  assert.match(INSTALLER_SCRIPT, /^WelcomeLabel1=Install \[name\]$/m);
  assert.doesNotMatch(INSTALLER_SCRIPT, /^WelcomeLabel2=.*Click Next/m);
  assert.match(INSTALLER_SCRIPT, /WizardForm\.OuterNotebook\.Height := WizardForm\.ClientHeight/);
  assert.match(INSTALLER_SCRIPT, /WizardForm\.OuterNotebook\.SendToBack/);
  assert.match(INSTALLER_SCRIPT, /WizardForm\.BackButton\.Left :=/);
  assert.match(INSTALLER_SCRIPT, /AlignFooterLabel\(WizardForm\.BeveledLabel/);
  assert.match(INSTALLER_SCRIPT, /AlignFooterLabel\(\s*UninstallProgressForm\.BeveledLabel/);
  assert.match(INSTALLER_SCRIPT, /AddBackslash\(ExpandConstant\('\{app\}'\)\)/);
  assert.match(INSTALLER_SCRIPT, /ExecAndLogOutputWithNativeSysDir/);
  assert.match(INSTALLER_SCRIPT, /Get-CimInstance Win32_Process/);
  assert.match(INSTALLER_SCRIPT, /\$procs \| Stop-Process -Force/);
  assert.match(INSTALLER_SCRIPT, /\$procs \| Wait-Process -Timeout 10/);
  assert.match(INSTALLER_SCRIPT, /\{#StandIn\}\.exe/);
  assert.match(INSTALLER_SCRIPT, /AppUserModelID: "\{#AppId\}"/);
  assert.match(INSTALLER_SCRIPT, /Software\\Classes\\AppUserModelId\\\{#AppId\}/);

  const fileEntries = INSTALLER_SCRIPT.split(/\r?\n/).filter((line) => line.startsWith('Source: '));
  assert.ok(fileEntries.length > 0);
  for (const entry of fileEntries) {
    assert.match(entry, /\bnotimestamp\b/, `missing notimestamp on: ${entry}`);
  }
});

test('installer wizard images exist as high-DPI PNGs for both light and dark themes', () => {
  const sidebarLight = directiveValues('WizardImageFile');
  const sidebarDark = directiveValues('WizardImageFileDynamicDark');
  const smallLight = directiveValues('WizardSmallImageFile');
  const smallDark = directiveValues('WizardSmallImageFileDynamicDark');
  assert.deepEqual(sidebarLight, [...EXPECTED_SIDEBAR_LIGHT.keys()]);
  assert.deepEqual(sidebarDark, [...EXPECTED_SIDEBAR_DARK.keys()]);
  assert.deepEqual(smallDark, smallLight);
  assert.deepEqual(smallLight, [...EXPECTED_SMALL_SIZES.keys()]);

  for (const [name, expected] of [
    ...EXPECTED_SIDEBAR_LIGHT,
    ...EXPECTED_SIDEBAR_DARK,
    ...EXPECTED_SMALL_SIZES,
  ]) {
    const file = join(WINDOWS_PACKAGING, name);
    assert.ok(existsSync(file), `${name} is missing`);
    assert.deepEqual(pngDimensions(file), expected, `${name} dimensions`);
  }
});
