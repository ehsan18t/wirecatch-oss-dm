<script lang="ts">
  import ClipboardCopy from '~icons/lucide/clipboard-copy';
  import Settings from '~icons/lucide/settings';
  import { PRODUCT_NAME } from '@wirecatch/product';
  import { AppMark, IconButton } from '@wirecatch/ui';
  import type { ConnectionStatus } from '../../lib/native/status';
  import ConnectionBadge from '../common/ConnectionBadge.svelte';

  interface Props {
    status: ConnectionStatus | null;
    onsettings: () => void;
    /** Copies the diagnostics, for a support request; null when the popup offers none. */
    oncopy?: (() => void) | null;
  }

  let { status, onsettings, oncopy = null }: Props = $props();
</script>

<!-- A status too long to sit beside the name (a translation, a wider font) moves under it, with the settings button. -->
<header class="mx-4 flex flex-wrap items-center gap-x-2.5 gap-y-1.5 border-b border-line py-3">
  <AppMark size="2xl" />
  <h1 class="font-display text-headline font-bold tracking-display text-ink">{PRODUCT_NAME}</h1>
  <div class="ml-auto flex items-center gap-1">
    {#if status !== null}
      <ConnectionBadge {status} />
    {/if}
    {#if oncopy}
      <IconButton icon={ClipboardCopy} label="Copy diagnostics" size="sm" onclick={oncopy} />
    {/if}
    {#if status !== null}
      <IconButton
        icon={Settings}
        label={`Open ${PRODUCT_NAME} settings`}
        size="sm"
        onclick={onsettings}
      />
    {/if}
  </div>
</header>
