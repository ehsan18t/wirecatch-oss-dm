// Inno Setup 7 helpers for the Windows installer (D106): locating and checking the compiler, mapping target architectures to Setup settings, shared DPI asset dimensions, and reading ISCC's JSONL diagnostics.

import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { win32 } from 'node:path';
import { GateError, ROOT } from '../gate/process.mjs';

/** The oldest Inno Setup release this repository builds with: 7.1.1 includes 64-bit Setup (7.0), JSONL and sign-tool CLI flags (7.1), and the RedirectionGuard and ExecAndLogOutput fixes (7.1.1). */
export const MIN_INNO_VERSION = '7.1.1';
const INNO_FOLDER = 'Inno Setup 7';
const ISCC_BINARY = 'ISCC.exe';
const DEFAULT_PROGRAM_FILES = String.raw`C:\Program Files`;
const DEFAULT_PROGRAM_FILES_X86 = String.raw`C:\Program Files (x86)`;
const WINDOWS_10_MIN = '10.0';
// Inno Setup 7 builds 64-bit Setup as x64; on ARM64 Windows, x64 emulation starts with Windows 11 (build 22000).
const WINDOWS_11_MIN = '10.0.22000';
const ISCC_FLAGS = ['--quiet', '--messages-jsonl', '--no-ide-signtools'];
const VERSION_PATTERN = /^(\d+)\.(\d+)\.(\d+)/;

/** Full-height sidebar PNG dimensions by DPI percentage (matching WizardBitmapImage.Width x WizardForm.ClientHeight in InitializeWizard). */
export const WIZARD_SIDEBAR_TIERS = [
  ['100', [202, 433]],
  ['125', [269, 576]],
  ['150', [336, 721]],
  ['200', [430, 925]],
  ['250', [551, 1184]],
];

/** Inno Setup 7 small top-right wizard icon dimensions by DPI percentage. */
export const WIZARD_SMALL_TIERS = [
  ['100', [58, 58]],
  ['125', [77, 77]],
  ['150', [97, 97]],
  ['200', [124, 124]],
  ['250', [159, 159]],
];

/** Default locations of Inno Setup 7's compiler, preferring the 64-bit edition. */
export function isccCandidates(env = process.env) {
  const programFiles = env.ProgramW6432 || env.ProgramFiles || DEFAULT_PROGRAM_FILES;
  const programFilesX86 = env['ProgramFiles(x86)'] || DEFAULT_PROGRAM_FILES_X86;
  return [
    ...new Set([
      win32.join(programFiles, INNO_FOLDER, ISCC_BINARY),
      win32.join(programFilesX86, INNO_FOLDER, ISCC_BINARY),
    ]),
  ];
}

/** Finds `ISCC.exe` from `ISCC` or Inno Setup 7's install folders. Returns `path` when found, otherwise the `searched` paths. */
export function findIscc({ env = process.env, exists = existsSync } = {}) {
  if (env.ISCC) {
    return exists(env.ISCC) ? { path: env.ISCC } : { searched: [env.ISCC] };
  }
  const candidates = isccCandidates(env);
  const found = candidates.find((candidate) => exists(candidate));
  return found ? { path: found } : { searched: candidates };
}

/** Parses the `major.minor.patch` tuple printed by `ISCC --version`, or returns null. */
export function parseInnoVersion(output) {
  const match = VERSION_PATTERN.exec(output.trim());
  if (!match) return null;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

/** Whether `output` from `ISCC --version` is at least `minimum`. */
export function isInnoVersionSupported(output, minimum = MIN_INNO_VERSION) {
  const got = parseInnoVersion(output);
  const need = parseInnoVersion(minimum);
  if (!got || !need) return false;
  for (let i = 0; i < need.length; i += 1) {
    if (got[i] !== need[i]) return got[i] > need[i];
  }
  return true;
}

/** Inno Setup architecture and minimum OS version for a Windows build `arch`. */
export function windowsTargetConfig(arch) {
  if (arch === 'x64') return { arch: 'x64compatible', minVersion: WINDOWS_10_MIN };
  if (arch === 'arm64') return { arch: 'arm64', minVersion: WINDOWS_11_MIN };
  return null;
}

/** Builds the command-line arguments passed to `ISCC.exe`. */
export function isccArgs(defines, script) {
  return [
    ...ISCC_FLAGS,
    ...Object.entries(defines).map(([key, value]) => `/D${key}=${value}`),
    script,
  ];
}

function formatMessage(entry) {
  const location = [entry.filename, entry.line].filter((part) => part !== undefined).join(':');
  return location ? `${location}: ${entry.message}` : entry.message;
}

/** Parses the JSONL lines `ISCC --messages-jsonl` writes to stderr into errors and warnings. */
export function parseIsccMessages(stderr) {
  const errors = [];
  const warnings = [];
  for (const raw of stderr.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    try {
      const entry = JSON.parse(line);
      if (entry && typeof entry === 'object' && typeof entry.message === 'string') {
        const text = formatMessage(entry);
        if (entry.severity === 'warning') warnings.push(text);
        else errors.push(text);
        continue;
      }
    } catch {
      // Plain text from a failing compiler before JSONL output is kept as an error line.
    }
    errors.push(line);
  }
  return { errors, warnings };
}

function formatDiagnostics(errors, warnings) {
  return [
    ...warnings.map((warning) => `ISCC warning: ${warning}`),
    ...errors.map((error) => `ISCC error: ${error}`),
  ].join('\n');
}

/** Finds Inno Setup 7's compiler and checks that it meets `MIN_INNO_VERSION`. */
export function locateIscc({ env = process.env, exists = existsSync, spawn = spawnSync } = {}) {
  const found = findIscc({ env, exists });
  if (!found.path) {
    throw new GateError(
      `Inno Setup's compiler was not found (checked ${found.searched.join(', ')}). Install Inno Setup ${MIN_INNO_VERSION} or later, or set ISCC.`,
    );
  }
  const probe = spawn(found.path, ['--version'], { cwd: ROOT, encoding: 'utf8' });
  if (probe.error) {
    throw new GateError(`Could not start Inno Setup at ${found.path}: ${probe.error.message}`);
  }
  const version = probe.status === 0 ? (probe.stdout ?? '').trim() : '';
  if (!isInnoVersionSupported(version)) {
    const detail = version ? `is ${version}` : 'did not answer --version';
    throw new GateError(
      `Inno Setup at ${found.path} ${detail}; Inno Setup ${MIN_INNO_VERSION} or later is required.`,
    );
  }
  return found.path;
}

/** Compiles `script` with `defines` using `iscc`, surfacing JSONL diagnostics in thrown errors and refusing compiler warnings or errors. */
export function compileInstaller(iscc, script, defines, { spawn = spawnSync } = {}) {
  const result = spawn(iscc, isccArgs(defines, script), {
    cwd: ROOT,
    stdio: ['ignore', 'inherit', 'pipe'],
    encoding: 'utf8',
  });
  if (result.error) {
    throw new GateError(`Could not start Inno Setup at ${iscc}: ${result.error.message}`);
  }
  const { errors, warnings } = parseIsccMessages(result.stderr ?? '');
  const details = formatDiagnostics(errors, warnings);
  const withDetails = (headline) => (details ? `${headline}\n${details}` : headline);
  if (result.status !== 0) {
    throw new GateError(withDetails(`Inno Setup exited with ${result.status}.`));
  }
  if (errors.length > 0) {
    throw new GateError(withDetails(`Inno Setup reported compiler errors in ${script}.`));
  }
  if (warnings.length > 0) {
    throw new GateError(withDetails(`Inno Setup reported compiler warnings in ${script}.`));
  }
}
