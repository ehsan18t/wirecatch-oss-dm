<script lang="ts">
  import PlaySquare from '~icons/lucide/square-play';
  import { Button, cn, Icon, textIfCut, tooltip } from '@wirecatch/ui';
  import { formatBytes } from '@wirecatch/units';
  import type { MediaEntry } from '../../lib/media/center';
  import type { MediaStatus } from '../../lib/popup/model.svelte';

  interface Props {
    entry: MediaEntry;
    primary: boolean;
    /** What became of its Download button's last click. */
    status: MediaStatus | undefined;
    ondownload: () => void;
  }

  let { entry, primary, status, ondownload }: Props = $props();

  const detail = $derived(
    entry.size === null ? entry.detail : `${entry.detail}, ${formatBytes(entry.size)}`,
  );
</script>

<li
  class={cn(
    'flex flex-wrap items-center gap-2 rounded-md p-2.5',
    primary ? 'bg-raised' : 'bg-layer',
  )}
>
  <div class="flex min-w-0 grow basis-54 items-center gap-2">
    <Icon icon={PlaySquare} size="sm" class="text-ink-muted" />
    <div class="flex min-w-0 flex-1 flex-col">
      <span
        class="truncate text-ui font-semibold text-ink"
        {@attach tooltip(() => textIfCut(entry.title))}>{entry.title}</span
      >
      <span
        class="line-clamp-2 text-caption wrap-anywhere text-ink-muted"
        {@attach tooltip(() => textIfCut(detail))}>{detail}</span
      >
      <p
        role="status"
        class={cn(
          'text-small',
          status?.tone === 'success' && 'text-success',
          status?.tone === 'error' && 'text-danger',
          (status === undefined || status.tone === 'busy') && 'text-ink-muted',
        )}
      >
        {status?.text ?? ''}
      </p>
    </div>
  </div>
  <Button
    variant={primary ? 'primary' : 'secondary'}
    size="sm"
    class="ml-auto border-transparent px-2 text-caption font-semibold shadow-none"
    aria-label="Download {entry.title}: {entry.detail}"
    loading={status?.tone === 'busy'}
    onclick={ondownload}>Download</Button
  >
</li>
