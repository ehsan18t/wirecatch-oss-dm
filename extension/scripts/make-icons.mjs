// Run `node extension/scripts/make-icons.mjs` after changing packages/ui/src/mark.json.
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { ICON_DIR, withIconPage } from '../../scripts/package/icon-page.mjs';
import { iconSvg } from '../../scripts/package/icon.mjs';

const TOOLBAR = [16, 32, 48, 96, 128];
const WINDOWS = [16, 24, 32, 48, 64, 128, 256];
const DESKTOP = new Map([
  [32, '32x32.png'],
  [64, '64x64.png'],
  [128, '128x128.png'],
  [256, '128x128@2x.png'],
  [512, 'icon.png'],
]);

// An ICO holds the unmodified PNGs after a six-byte header and one directory entry per size.
function ico(images) {
  const entries = Buffer.alloc(6 + WINDOWS.length * 16);
  entries.writeUInt16LE(1, 2); // Icon, not cursor.
  entries.writeUInt16LE(WINDOWS.length, 4);
  let offset = entries.length;
  const frames = [];
  for (const [index, size] of WINDOWS.entries()) {
    const frame = images.get(size);
    const start = 6 + index * 16;
    entries.fill(size === 256 ? 0 : size, start, start + 2); // Width and height, 0 means 256.
    entries.writeUInt16LE(1, start + 4); // One colour plane.
    entries.writeUInt16LE(32, start + 6); // RGBA.
    entries.writeUInt32LE(frame.length, start + 8);
    entries.writeUInt32LE(offset, start + 12);
    offset += frame.length;
    frames.push(frame);
  }
  return Buffer.concat([entries, ...frames]);
}

writeFileSync(join(ICON_DIR, 'icon.svg'), iconSvg());
writeFileSync(join(ICON_DIR, 'icon-16.svg'), iconSvg('small'));
await withIconPage(async ({ png }) => {
  const images = new Map();
  for (const size of new Set([...TOOLBAR, ...DESKTOP.keys(), ...WINDOWS])) {
    images.set(size, await png(size));
  }
  for (const size of TOOLBAR) {
    const path = join(import.meta.dirname, '..', 'public', 'icon', `${size}.png`);
    writeFileSync(path, images.get(size));
  }
  for (const [size, name] of DESKTOP) {
    writeFileSync(join(ICON_DIR, name), images.get(size));
  }
  writeFileSync(join(ICON_DIR, 'icon.ico'), ico(images));
});
