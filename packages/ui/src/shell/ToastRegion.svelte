<script lang="ts" module>
  import CircleAlert from '~icons/lucide/circle-alert';
  import CircleCheck from '~icons/lucide/circle-check';
  import Info from '~icons/lucide/info';
  import TriangleAlert from '~icons/lucide/triangle-alert';
  import type { IconComponent } from '../primitives/icon';
  import type { ToastTone } from './toaster.svelte';

  const ICON: Record<ToastTone, IconComponent> = {
    info: Info,
    success: CircleCheck,
    warning: TriangleAlert,
    danger: CircleAlert,
  };
</script>

<script lang="ts">
  // The window's toasts, stacked at the bottom right with the newest nearest the corner, each with its actions and a close button, and one button to clear them all while there are several, always at the bottom. Screen readers hear each new toast once, through two live regions that are always on the page (a region must exist before its text arrives): failures interrupt, the rest wait their turn. While a modal layer is open the page behind it is inert, toasts included: the top layer shows the toasts inside itself (`ModalToasts`), and the window's own stand aside.
  import X from '~icons/lucide/x';
  import { cn } from '../lib/cn';
  import { closestElement, findElement, findElements } from '../lib/dom';
  import { reflow, shift } from '../motion/motion';
  import Button from '../primitives/Button.svelte';
  import Icon from '../primitives/Icon.svelte';
  import IconButton from '../primitives/IconButton.svelte';
  import { FOCUS_RING, TONE_FILL, TONE_TEXT } from '../recipes/control';
  import { FLYOUT_SURFACE } from '../recipes/surface';
  import LiveRegions from '../internal/LiveRegions.svelte';
  import type { Announcement, Toast, Toaster } from './toaster.svelte';

  interface Props {
    toaster: Toaster;
    /** The region's name for screen readers. */
    label?: string;
    /** Laid out where it is placed instead of fixed to the window's corner: for a frame that is itself in the corner, and is as tall as its toasts. */
    inPlace?: boolean;
    /** The modal layer this region is in, which shows the toasts while it is the top one; none for the window's own, which shows them while no layer covers it. */
    layer?: symbol;
    /** What the region says, when not every announcement of the toaster. */
    announcement?: Announcement | null;
  }

  let {
    toaster,
    label = 'Notifications',
    inPlace = false,
    layer,
    announcement = toaster.announcement,
  }: Props = $props();

  const shown = $derived(layer === undefined ? !toaster.covered : toaster.isTop(layer));

  let region = $state<HTMLElement | null>(null);
  let hovered = false;
  let focused = false;
  let returnFocus: HTMLElement | null = null;

  function release() {
    focused = false;
    toaster.hold(null);
    toaster.setPaused(hovered);
  }

  // Move focus before the DOM changes: a withdrawn toast or a disappearing Clear all
  // fires no focusout, which would also leave the other toasts' timers paused.
  $effect.pre(() => {
    const list = toaster.list;
    if (!focused || !region?.contains(document.activeElement)) return;
    const stack = findElements(region, '[data-toast]');
    const index = stack.findIndex((item) => item.contains(document.activeElement));
    const remains = (item: HTMLElement) => list.some((toast) => toast.id === item.dataset.toast);
    const current = stack[index];
    if (current ? remains(current) : list.length > 1) return;

    const next = stack.slice(index + 1).find(remains) ?? stack.findLast(remains);
    const target = next ? findElement(next, '[data-toast-dismiss]') : returnFocus;
    if (!next) release();
    if (target?.isConnected) target.focus();
  });

  // A region that goes away with its dialog fires no pointerleave or focusout, which would hold every countdown.
  $effect(() => () => {
    if (hovered || focused) {
      hovered = false;
      release();
    }
  });

  function onfocusin(event: FocusEvent) {
    if (
      !focused &&
      event.relatedTarget instanceof HTMLElement &&
      !region?.contains(event.relatedTarget)
    ) {
      returnFocus = event.relatedTarget;
    }
    focused = true;
    toaster.setPaused(true);
    const target = event.target;
    const toast = target instanceof Element ? closestElement(target, '[data-toast]') : null;
    toaster.hold(toast?.dataset.toast ?? null);
  }

  function onfocusout(event: FocusEvent) {
    if (!(event.relatedTarget instanceof Node) || !region?.contains(event.relatedTarget)) release();
  }

  function setHovered(next: boolean) {
    hovered = next;
    toaster.setPaused(hovered || focused);
  }

  /** A click on the toast's text: what it is about opens, and the toast goes. */
  function open(toast: Toast) {
    toast.open?.();
    toaster.dismiss(toast.id);
  }
</script>

<div
  bind:this={region}
  role={shown ? 'region' : undefined}
  aria-label={shown ? label : undefined}
  class={cn(
    'pointer-events-none flex w-toast max-w-full flex-col gap-2',
    inPlace ? 'p-2' : 'fixed right-4 bottom-4 z-toast',
  )}
  onpointerenter={() => setHovered(true)}
  onpointerleave={() => setHovered(false)}
  {onfocusin}
  {onfocusout}
>
  <!-- One block for the stack, so a toast handed between layers as one closes appears in place: local transitions play only for a toast added to a shown stack. -->
  {#if shown}
    {#each toaster.list as toast (toast.id)}
      <div
        data-toast={toast.id}
        class={cn(
          FLYOUT_SURFACE,
          'pointer-events-auto relative flex items-start gap-3 overflow-hidden py-3 pr-2 pl-4',
        )}
        in:shift={{ from: 'right', by: 'lg' }}
        out:shift={{ from: 'right', by: 'lg', speed: 'normal' }}
        animate:reflow
      >
        <span class={cn('absolute inset-y-0 left-0 w-1', TONE_FILL[toast.tone])} aria-hidden="true"
        ></span>
        <Icon icon={ICON[toast.tone]} size="lg" class={cn('mt-px', TONE_TEXT[toast.tone])} />
        <div class="flex min-w-0 flex-1 flex-col gap-0.5">
          <svelte:element
            this={toast.open ? 'button' : 'div'}
            type={toast.open ? 'button' : undefined}
            role={toast.open ? 'button' : undefined}
            class={cn(
              'flex min-w-0 flex-col gap-0.5 text-left',
              toast.open && cn('cursor-pointer rounded-sm', FOCUS_RING),
            )}
            onclick={toast.open ? () => open(toast) : undefined}
          >
            {#if toast.title}
              <span class="block truncate text-ui font-semibold text-ink">{toast.title}</span>
            {/if}
            <span class="block text-ui wrap-break-word text-ink-muted">{toast.message}</span>
          </svelte:element>
          {#if toast.actions.length > 0}
            <div class="mt-1 flex flex-wrap gap-x-3">
              {#each toast.actions as action (action.label)}
                <Button
                  variant="link"
                  size="sm"
                  onclick={() => {
                    action.run();
                    toaster.dismiss(toast.id);
                  }}
                >
                  {action.label}
                </Button>
              {/each}
            </div>
          {/if}
        </div>
        <IconButton
          icon={X}
          label="Dismiss"
          tooltip={null}
          size="xs"
          data-toast-dismiss
          onclick={() => toaster.dismiss(toast.id)}
        />
      </div>
    {/each}
    {#if toaster.list.length > 1}
      <!-- Last, below the newest toast, so it stays in the same corner however many toasts there are and comes last with Tab as on screen; on the toasts' own surface, so it reads on whatever is behind the region, a website included. -->
      <div
        class={cn(FLYOUT_SURFACE, 'pointer-events-auto self-end')}
        in:shift={{ from: 'right', by: 'lg' }}
      >
        <Button variant="ghost" size="sm" onclick={() => toaster.clear()}>Clear all</Button>
      </div>
    {/if}
  {/if}
</div>

<LiveRegions {announcement} />
