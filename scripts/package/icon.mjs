import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { ROOT } from '../gate/process.mjs';

/** The desktop app and packaged icons use the extension's mark, including its tile (D298). */
export function iconSvg() {
  const { size, radius, tile, strokeWidth, strokes } = JSON.parse(
    readFileSync(join(ROOT, 'packages/ui/src/mark.json'), 'utf8'),
  );
  const paths = strokes.map(
    ({ d, color }) =>
      `  <path d="${d}" stroke="${color}" fill="none" stroke-width="${strokeWidth}" stroke-linecap="round" stroke-linejoin="round"/>`,
  );
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size} ${size}" width="${size}" height="${size}">
  <rect x="0" y="0" width="${size}" height="${size}" rx="${radius}" fill="${tile}"/>
${paths.join('\n')}
</svg>
`;
}
