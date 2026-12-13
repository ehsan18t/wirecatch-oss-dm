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

  it('keeps the shared tile and stroke colours on any theme', () => {
    const { container } = render(AppMark);
    expect(container.querySelector('rect')?.getAttribute('fill')).toBe(mark.tile);
    const paths = Array.from(container.querySelectorAll('path'), (path) => ({
      d: path.getAttribute('d'),
      color: path.getAttribute('stroke'),
    }));
    expect(paths).toEqual(mark.strokes);
  });
});
