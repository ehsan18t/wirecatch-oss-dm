// Render the same SVG for the app, browser toolbar and Windows installer (D298).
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

export async function withIconPage(render) {
  const icon = readFileSync(join(ICON_DIR, 'icon.svg'));
  const iconDataUri = `data:image/svg+xml;base64,${icon.toString('base64')}`;
  const browser = await launchBrowser();
  try {
    const page = await browser.newPage({ deviceScaleFactor: 1 });
    const png = async (size) => {
      await page.setViewportSize({ width: size, height: size });
      await page.setContent(`<!doctype html><body style="margin:0">
        <img style="display:block" width="${size}" height="${size}" src="${iconDataUri}">`);
      return page.screenshot({ omitBackground: true });
    };
    await render({ page, iconDataUri, png });
  } finally {
    await browser.close();
  }
}
