// Reads pnpm-workspace.yaml without a YAML package: the gate runs before any package is installed (scripts/linux-test.sh).
import { readdirSync } from 'node:fs';
import { join } from 'node:path';

/** The `packages` globs in `manifest`, each a folder of packages (`folder/*`, `nested`) or one package (`folder`). A list it cannot read throws a `Failure`. */
export function workspaceGlobs(manifest, Failure) {
  const globs = [];
  let inPackages = false;
  for (const line of manifest.split(/\r?\n/)) {
    if (!inPackages) {
      inPackages = /^packages:(?:[ \t]+#.*)?$/.test(line.trimEnd());
      continue;
    }
    const entry = line.trim();
    if (!entry || entry.startsWith('#')) continue;
    if (/^\S/.test(line) && !entry.startsWith('-')) break;
    const match = /^-[ \t]+(["']?)([\w.-]+)(\/\*)?\1(?:[ \t]+#.*)?$/.exec(entry);
    if (!match) {
      throw new Failure(
        `The workspace entry ${entry} is neither folder/* nor a folder; teach workspaceGlobs in scripts/workspace.mjs to read it.`,
      );
    }
    globs.push({ folder: match[2], nested: match[3] !== undefined });
  }
  if (globs.length === 0) throw new Failure('pnpm-workspace.yaml has no `packages` list.');
  return globs;
}

/** The folders under `root` the globs can make packages of: every folder in a nested one, and each single one. */
export function candidateFolders(root, globs) {
  return globs.flatMap(({ folder, nested }) =>
    nested
      ? readdirSync(join(root, folder), { withFileTypes: true })
          .filter((entry) => entry.isDirectory())
          .map((entry) => `${folder}/${entry.name}`)
      : [folder],
  );
}
