import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { iconSvg } from '../package/icon.mjs';
import { GateError, ROOT } from './process.mjs';

const ICONS = {
  'icon.svg': 'regular',
  'icon-16.svg': 'small',
};

export function iconProblem(file, svg) {
  return svg === iconSvg(ICONS[file])
    ? null
    : `${file} differs from the shared mark. Run node extension/scripts/make-icons.mjs.`;
}

function iconMatchesMark() {
  for (const file of Object.keys(ICONS)) {
    const path = join(ROOT, 'crates/desktop/assets/icons', file);
    const problem = iconProblem(file, readFileSync(path, 'utf8'));
    if (problem !== null) throw new GateError(problem);
  }
}

export const ICON_CHECKS = { icon: iconMatchesMark };
