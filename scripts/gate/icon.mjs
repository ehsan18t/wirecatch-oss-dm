import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { iconSvg } from '../package/icon.mjs';
import { GateError, ROOT } from './process.mjs';

const ICON = 'crates/desktop/assets/icons/icon.svg';

export function iconProblem(svg) {
  return svg === iconSvg()
    ? null
    : `${ICON} differs from the shared mark. Run node extension/scripts/make-icons.mjs.`;
}

function iconMatchesMark() {
  const problem = iconProblem(readFileSync(join(ROOT, ICON), 'utf8'));
  if (problem !== null) throw new GateError(problem);
}

export const ICON_CHECKS = { icon: iconMatchesMark };
