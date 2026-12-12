import { noticeId } from '@wirecatch/protocol';
import { cleanup, render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, expect, test } from 'vitest';
import type { FromNoticesPage } from '../src/lib/notices/messages';
import { NoticesPage } from '../src/lib/notices/page.svelte';
import Notices from '../src/ui/notices/Notices.svelte';

afterEach(cleanup);

function failures(count: number) {
  const sent: FromNoticesPage[] = [];
  const page = new NoticesPage((message) => sent.push(message));
  render(Notices, { page });
  for (let id = 1; id <= count; id++) {
    page.show({
      id: noticeId(id),
      kind: 'failed',
      title: 'Download failed',
      body: `file-${String(id)}.zip`,
      buttons: [`Retry ${String(id)}`],
      stays_ms: null,
    });
  }
  flushSync();
  return { page, sent };
}

test('only reports the notices left when the frame has room for them', () => {
  const { page, sent } = failures(5);
  page.withdraw(noticeId(5));
  flushSync();
  expect(screen.getAllByRole('button', { name: 'Dismiss' })).toHaveLength(3);
  const channel = new MessageChannel();
  page.sizesTo(channel.port1);
  page.resized({ wirecatchNoticesWidth: 300, wirecatchNoticesHeight: 270 });
  channel.port1.close();
  expect(sent.filter((m) => m.type === 'shown').map((m) => m.id)).toEqual([
    noticeId(2),
    noticeId(3),
    noticeId(4),
  ]);
});

test('moves focus to a neighbour only when the focused notice is withdrawn', () => {
  const { page } = failures(3);
  const dismiss = screen.getAllByRole('button', { name: 'Dismiss' });
  const retry = screen.getByRole('button', { name: 'Retry 2' });
  retry.focus();
  page.withdraw(noticeId(1));
  flushSync();
  expect(document.activeElement).toBe(retry);
  page.withdraw(noticeId(2));
  flushSync();
  expect(document.activeElement).toBe(dismiss[2]);
});

test('moves focus from Clear all to the last remaining notice when the button disappears', () => {
  const { page } = failures(3);
  const clear = screen.getByRole('button', { name: 'Clear all' });
  const dismiss = screen.getAllByRole('button', { name: 'Dismiss' });
  clear.focus();
  page.withdraw(noticeId(2));
  flushSync();
  expect(document.activeElement).toBe(clear);
  page.withdraw(noticeId(1));
  flushSync();
  expect(document.activeElement).toBe(dismiss[2]);
});
