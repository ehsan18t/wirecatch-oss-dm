import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { ROOT } from '../gate/process.mjs';

const mark = JSON.parse(readFileSync(join(ROOT, 'packages/ui/src/mark.json'), 'utf8'));

/** The small mark has a wider outline and a different arrow, not just a smaller tile (D299). */
export function iconSvg(variant = 'regular') {
  const { file, width, arrow } = mark[variant];
  const size = variant === 'small' ? mark.smallSize : mark.size;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${mark.size} ${mark.size}" width="${size}" height="${size}">
  <rect width="${mark.size}" height="${mark.size}" rx="${mark.radius}" fill="${mark.tile}"/>
  <path d="${file}" stroke="${mark.paper}" fill="none" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="${arrow}" fill="${mark.ember}"/>
</svg>
`;
}
