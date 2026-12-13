<script lang="ts">
  import { cn } from '../lib/cn';
  import mark from '../mark.json';
  import { ICON_SIZES, type IconSize } from '../primitives/icon';

  interface Props {
    size?: IconSize;
    class?: string | undefined;
  }

  let { size = 'md', class: className }: Props = $props();
  const drawing = $derived(
    size === 'xs' || size === 'sm' || size === 'md' ? mark.small : mark.regular,
  );
</script>

<svg
  class={cn('shrink-0', ICON_SIZES[size], className)}
  viewBox="0 0 {mark.size} {mark.size}"
  aria-hidden="true"
  focusable="false"
>
  <rect width={mark.size} height={mark.size} rx={mark.radius} fill={mark.tile} />
  <path
    d={drawing.file}
    stroke={mark.paper}
    fill="none"
    stroke-width={drawing.width}
    stroke-linecap="round"
    stroke-linejoin="round"
  />
  <path d={drawing.arrow} fill={mark.ember} />
</svg>
