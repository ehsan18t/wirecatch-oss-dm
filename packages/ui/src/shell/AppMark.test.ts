import { render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import mark from '../mark.json';
import AppMark from './AppMark.svelte';

describe('AppMark', () => {
  it('is decoration sized from the tokens', () => {
    const { container } = render(AppMark, { size: 'lg' });
    const svg = container.querySelector('svg');
    expect(svg?.getAttribute('aria-hidden')).toBe('true');
    expect(svg?.getAttribute('focusable')).toBe('false');
    expect(svg?.getAttribute('class')).toContain('size-icon-lg');
  });

  it('switches both paths from the small drawing to the popup drawing', async () => {
    const { container, rerender } = render(AppMark, { size: 'md' });
    const paths = () => Array.from(container.querySelectorAll('path'), (p) => p.getAttribute('d'));
    expect(paths()).toEqual([mark.small.file, mark.small.arrow]);
    expect(container.querySelector('path')?.getAttribute('stroke-width')).toBe(
      String(mark.small.width),
    );

    await rerender({ size: '2xl' });
    expect(paths()).toEqual([mark.regular.file, mark.regular.arrow]);
    expect(container.querySelector('path')?.getAttribute('stroke-width')).toBe(
      String(mark.regular.width),
    );
    expect(container.querySelector('rect')?.getAttribute('fill')).toBe(mark.tile);
  });
});
