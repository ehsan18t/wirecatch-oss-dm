<script lang="ts">
  // "Media on this page": the video and audio the extension saw on the active tab, each ready to send to Wirecatch. A page with none shows no section at all (D70).
  import { Badge } from '@wirecatch/ui';
  import type { MediaView } from '../../lib/media/center';
  import type { MediaStatus } from '../../lib/popup/model.svelte';
  import MediaItem from './MediaItem.svelte';

  interface Props {
    /** The active tab's list; null while it is on its way. */
    view: MediaView | null;
    statuses: Record<string, MediaStatus>;
    ondownload: (key: string) => void;
  }

  let { view, statuses, ondownload }: Props = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const entries = $derived(view?.page === 'web' ? view.entries : []);
</script>

{#if entries.length > 0}
  <section class="border-t border-line pt-3 pb-1" aria-labelledby={titleId}>
    <div class="mb-2.5 flex items-center gap-2">
      <h2 id={titleId} class="flex-1 text-caption font-bold tracking-caps text-ink-muted uppercase">
        Media on this page
      </h2>
      <Badge size="sm" tone="neutral">{entries.length}</Badge>
    </div>
    <ul class="flex flex-col gap-2">
      {#each entries as entry, index (entry.key)}
        <MediaItem
          {entry}
          primary={index === 0}
          status={statuses[entry.key]}
          ondownload={() => {
            ondownload(entry.key);
          }}
        />
      {/each}
    </ul>
  </section>
{/if}
