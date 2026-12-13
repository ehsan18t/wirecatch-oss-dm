// The 16px frame has its own artwork. All other sizes share the regular SVG (D299).
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { ROOT } from '../gate/process.mjs';

export const ICON_DIR = join(ROOT, 'crates', 'desktop', 'assets', 'icons');

// Disable ClearType so wizard text has no colour fringes on other display layouts.
const BROWSER_ARGS = ['--disable-lcd-text'];

async function launchBrowser() {
  const requireFromExtension = createRequire(join(ROOT, 'extension', 'package.json'));
  const { chromium } = requireFromExtension('@playwright/test');
  try {
    return await chromium.launch({ channel: 'msedge', args: BROWSER_ARGS });
  } catch {
    return chromium.launch({ args: BROWSER_ARGS });
  }
}

function dataUri(name) {
  const icon = readFileSync(join(ICON_DIR, name));
  return `data:image/svg+xml;base64,${icon.toString('base64')}`;
}

export async function withIconPage(render) {
  const iconDataUri = dataUri('icon.svg');
  const browser = await launchBrowser();
  try {
    const page = await browser.newPage({ deviceScaleFactor: 1 });
    const png = async (size, inset = 0) => {
      const iconSize = size - 2 * inset;
      const src = iconSize === 16 ? dataUri('icon-16.svg') : iconDataUri;
      await page.setViewportSize({ width: size, height: size });
      await page.setContent(`<!doctype html><body style="margin:${inset}px">
        <img style="display:block" width="${iconSize}" height="${iconSize}" src="${src}">`);
      return page.screenshot({ omitBackground: true });
    };
    await render({ page, iconDataUri, png });
  } finally {
    await browser.close();
  }
}
