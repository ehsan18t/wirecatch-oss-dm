<script lang="ts">
  import { cn } from '../lib/cn';
  import mark from '../mark.json';
  import { ICON_SIZES, type IconSize } from '../primitives/icon';

  interface Props {
    size?: IconSize;
    class?: string | undefined;
  }

  let { size = 'md', class: className }: Props = $props();
</script>

<svg
  class={cn('shrink-0', ICON_SIZES[size], className)}
  viewBox="0 0 {mark.size} {mark.size}"
  aria-hidden="true"
  focusable="false"
>
  <rect width={mark.size} height={mark.size} rx={mark.radius} fill={mark.tile} />
  {#each mark.strokes as stroke (stroke.d)}
    <path
      d={stroke.d}
      fill="none"
      stroke={stroke.color}
      stroke-width={mark.strokeWidth}
      stroke-linecap="round"
      stroke-linejoin="round"
    />
  {/each}
</svg>
