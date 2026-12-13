// Renders the Windows installer's high-DPI PNG wizard assets from the single sources of truth: config/product.toml, crates/desktop/assets/icons/icon.svg, and crates/desktop/assets/theme.json (D29, D299). Run after changing any of those files.

import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { ROOT } from '../gate/process.mjs';
import { readProduct } from '../product/read.mjs';
import { withIconPage } from './icon-page.mjs';
import { WIZARD_SIDEBAR_TIERS, WIZARD_SMALL_TIERS } from './windows.mjs';

const OUT_DIR = join(ROOT, 'crates', 'desktop', 'packaging', 'windows');
const THEME_PATH = join(ROOT, 'crates', 'desktop', 'assets', 'theme.json');
const PRODUCT_PATH = join(ROOT, 'config', 'product.toml');
const SUBTITLE = 'Download manager';
const BASE_SIDEBAR_WIDTH = 202;
const WAVE_HEIGHT_RATIO = 0.22;
// Inno fills the top-right square edge to edge. Centre a 40px mark in its 58px header at 100%.
const SMALL_IMAGE_INSET = 9 / 58;

const ACCENTS = {
  light: {
    name: 'Graphite',
    bottomBg: '#e8e8eb',
    accent: '#292b33',
    accentFade: 'rgba(41, 43, 51, 0)',
    glow: 'rgba(41, 43, 51, 0.10)',
    gridDot: 'rgba(41, 43, 51, 0.065)',
    iconShadow: 'rgba(32, 33, 38, 0.22)',
    waveFillTop: 'rgba(41, 43, 51, 0.18)',
    waveFillBottom: 'rgba(41, 43, 51, 0.01)',
  },
  dark: {
    name: 'Ember',
    bottomBg: '#202126',
    accent: '#ff8d69',
    accentFade: 'rgba(255, 141, 105, 0)',
    glow: 'rgba(255, 141, 105, 0.14)',
    gridDot: 'rgba(250, 249, 247, 0.055)',
    iconShadow: 'rgba(0, 0, 0, 0.50)',
    waveFillTop: 'rgba(255, 141, 105, 0.22)',
    waveFillBottom: 'rgba(255, 141, 105, 0.01)',
  },
};

function escapeHtml(text) {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function loadThemePalettes() {
  const parsed = JSON.parse(readFileSync(THEME_PATH, 'utf8'));
  const palettes = {};
  for (const [mode, palette] of Object.entries(ACCENTS)) {
    const scheme = parsed.themes.find((theme) => theme.name === palette.name);
    if (!scheme) throw new Error(`Missing ${palette.name} theme in ${THEME_PATH}.`);
    const { colors } = scheme;
    palettes[mode] = {
      ...palette,
      topBg: colors['sidebar.background'],
      edge: colors.border,
      title: colors.foreground,
      subtitle: colors['muted.foreground'],
      dotRing: mode === 'light' ? colors['sidebar.background'] : ACCENTS.dark.bottomBg,
    };
  }
  return palettes;
}

function sidebarCss({ width, height, palette, borderWidth, waveHeight }) {
  const scale = width / BASE_SIDEBAR_WIDTH;
  const px = (value) => `${(value * scale).toFixed(2)}px`;
  return `
  * { margin: 0; padding: 0; box-sizing: border-box; }
  html, body {
    width: ${width}px; height: ${height}px; overflow: hidden; position: relative;
    background: linear-gradient(180deg, ${palette.topBg} 0%, ${palette.bottomBg} 100%);
    font-family: "Segoe UI Variable Display", "Segoe UI Variable Text", "Segoe UI", sans-serif;
    -webkit-font-smoothing: antialiased;
  }
  .dots {
    position: absolute; inset: 0;
    background-image: radial-gradient(${palette.gridDot} ${px(1.1)}, transparent ${px(1.1)});
    background-size: ${px(14)} ${px(14)};
    -webkit-mask-image: linear-gradient(180deg, rgba(0,0,0,0.85) 0%, rgba(0,0,0,0.3) 48%, transparent 78%);
    mask-image: linear-gradient(180deg, rgba(0,0,0,0.85) 0%, rgba(0,0,0,0.3) 48%, transparent 78%);
  }
  .glow {
    position: absolute; width: ${px(230)}; height: ${px(230)}; left: 50%; top: 34%;
    transform: translate(-50%, -50%); border-radius: 50%;
    background: radial-gradient(circle, ${palette.glow} 0%, transparent 68%);
  }
  .brand {
    position: relative; z-index: 2; display: flex; flex-direction: column;
    align-items: center; padding-top: ${px(106)}; text-align: center;
  }
  .icon {
    width: ${px(76)}; height: ${px(76)}; display: block; margin-bottom: ${px(18)};
    filter: drop-shadow(0 ${px(6)} ${px(14)} ${palette.iconShadow});
  }
  .title {
    font-size: ${px(21)}; font-weight: 600; letter-spacing: -0.025em;
    line-height: 1.15; color: ${palette.title}; margin-bottom: ${px(5)};
  }
  .subtitle {
    font-family: "Segoe UI Variable Text", "Segoe UI", sans-serif; font-size: ${px(11.5)};
    font-weight: 400; letter-spacing: 0.01em; color: ${palette.subtitle}; margin-bottom: ${px(16)};
  }
  .accent-bar {
    width: ${px(30)}; height: ${px(3)}; border-radius: ${px(3)};
    background: ${palette.accent}; opacity: 0.9;
  }
  .graph { position: absolute; left: 0; right: ${borderWidth}px; bottom: 0; height: ${waveHeight}px; z-index: 1; }
  .graph svg { width: 100%; height: 100%; display: block; }
  .edge { position: absolute; top: 0; right: 0; bottom: 0; width: ${borderWidth}px; background: ${palette.edge}; z-index: 3; }`;
}

function speedGraphSvg(palette) {
  return `<svg viewBox="0 0 202 92" preserveAspectRatio="none" xmlns="http://www.w3.org/2000/svg">
    <defs>
      <linearGradient id="waveFill" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="${palette.waveFillTop}" />
        <stop offset="100%" stop-color="${palette.waveFillBottom}" />
      </linearGradient>
      <linearGradient id="waveLine" x1="0" y1="0" x2="1" y2="0">
        <stop offset="0%" stop-color="${palette.accentFade}" />
        <stop offset="18%" stop-color="${palette.accent}" stop-opacity="0.7" />
        <stop offset="82%" stop-color="${palette.accent}" stop-opacity="0.95" />
        <stop offset="100%" stop-color="${palette.accentFade}" />
      </linearGradient>
    </defs>
    <path d="M 0 74 C 24 72, 36 58, 56 54 C 76 50, 88 60, 108 42 C 128 24, 144 36, 164 26 C 178 19, 190 22, 202 18 L 202 92 L 0 92 Z" fill="url(#waveFill)" />
    <path d="M 0 74 C 24 72, 36 58, 56 54 C 76 50, 88 60, 108 42 C 128 24, 144 36, 164 26 C 178 19, 190 22, 202 18" fill="none" stroke="url(#waveLine)" stroke-width="1.75" stroke-linecap="round" />
    <circle cx="164" cy="26" r="3.4" fill="${palette.accent}" stroke="${palette.dotRing}" stroke-width="1.5" />
  </svg>`;
}

function sidebarHtml({ width, height, palette, iconDataUri, productName }) {
  const borderWidth = Math.max(1, Math.round(width / BASE_SIDEBAR_WIDTH));
  const waveHeight = Math.round(height * WAVE_HEIGHT_RATIO);
  const css = sidebarCss({ width, height, palette, borderWidth, waveHeight });
  return `<!doctype html>
<html>
<head><style>${css}</style></head>
<body>
  <div class="dots"></div>
  <div class="glow"></div>
  <div class="brand">
    <img class="icon" src="${iconDataUri}" />
    <div class="title">${escapeHtml(productName)}</div>
    <div class="subtitle">${SUBTITLE}</div>
    <div class="accent-bar"></div>
  </div>
  <div class="graph">${speedGraphSvg(palette)}</div>
  <div class="edge"></div>
</body>
</html>`;
}

await withIconPage(async ({ page, iconDataUri, png }) => {
  const product = readProduct(readFileSync(PRODUCT_PATH, 'utf8'));
  const palettes = loadThemePalettes();
  for (const [dpi, [size]] of WIZARD_SMALL_TIERS) {
    const inset = Math.round(size * SMALL_IMAGE_INSET);
    writeFileSync(join(OUT_DIR, `wizard-small-${dpi}.png`), await png(size, inset));
  }
  for (const [mode, palette] of Object.entries(palettes)) {
    for (const [dpi, [width, height]] of WIZARD_SIDEBAR_TIERS) {
      await page.setViewportSize({ width, height });
      await page.setContent(
        sidebarHtml({ width, height, palette, iconDataUri, productName: product.product.name }),
      );
      await page.screenshot({ path: join(OUT_DIR, `wizard-sidebar-${mode}-${dpi}.png`) });
    }
  }
});
console.log(`Rendered Windows wizard PNG assets in ${OUT_DIR}.`);
