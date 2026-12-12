import type { MediaTables } from '@wirecatch/protocol';
import { fallback } from '../diag/log';
import {
  classifyResponse,
  isNavigation,
  mediaRules,
  requestedBy,
  sentCookies,
  type ObservedRequest,
  type ObservedResponse,
} from './detect';
import { pageKey, type MediaRegistry } from './registry';

/**
 * Most requests whose `Cookie` header is held while their answer is awaited. A request that
 * fails gets no answer, so the oldest are dropped; far more than a page has loading at once.
 */
export const MAX_UNANSWERED_REQUESTS = 256;

export interface WatchDeps {
  /** True when the tab is in a private window. Rejects or resolves true when that cannot be told. */
  isPrivateTab: (tabId: number) => Promise<boolean>;
  /** "Work in private windows" (D82). */
  privateWindowsOn: () => Promise<boolean>;
  /** The same, as far as it is known this moment; unknown counts as off. Without it, a request's `Cookie` header is held until its answer says whether the tab may be watched. */
  privateWindowsNow?: () => boolean;
  /** The app's media tables as last known (D280); the ones the extension ships with until then. */
  mediaTables?: () => MediaTables | null;
  /**
   * Settles once the lists saved by a previous run are restored (`MediaCenter.start`).
   * Responses wait for it, in order, so a navigation that woke the background clears
   * the restored list instead of being undone by it.
   */
  ready?: Promise<unknown>;
}

/**
 * Feeds `webRequest` responses into the registry: a new page in a tab clears its
 * list, media is recorded, and anything outside a tab is ignored, as is anything from a
 * private window while "Work in private windows" is off.
 *
 * Chromium and Firefox differences handled here and in the background script:
 *
 * - Background: Chromium runs a service worker and Firefox an event page. Both can
 *   be stopped when idle and are woken by the `webRequest` listener, which is
 *   registered synchronously at start for that reason. The lists are saved to
 *   `storage.session`, so a restarted background still knows each tab's media.
 * - Requests outside a tab (`tabId` -1): service workers, prefetches, the browser
 *   itself, other extensions. Both browsers report them; they are ignored, so media
 *   a site's service worker fetches is not seen.
 * - Private windows: Firefox marks each request (`incognito`); Chromium does not,
 *   so the tab is asked once (`tabs.get`) and the answer kept until the tab closes.
 * - Pages loading in the background (Chromium prerendering) are skipped; they are
 *   not shown to anyone yet.
 * - Navigation: a new document in the tab clears its list, and so does an address
 *   change without one (history API, back-forward cache), seen through
 *   `tabs.onUpdated`. Firefox lets the listener ask for address changes only.
 */
export class MediaWatcher {
  readonly #registry: MediaRegistry;
  readonly #deps: WatchDeps;
  /** Whether each tab is private; a tab never changes windows between private and normal. */
  readonly #private = new Map<number, boolean>();
  /** A reload gets a new identity even at the same address. */
  readonly #pages = new Map<
    number,
    { address: string | null; id: symbol; beforeRestore?: symbol }
  >();
  /** True once `deps.ready` settled; checked first so later responses do not wait a turn. */
  #restored = false;
  /** The requesting page and, when allowed, the sent header, oldest first. */
  readonly #sent = new Map<string, { page: symbol; cookies: string | null | undefined }>();

  constructor(registry: MediaRegistry, deps: WatchDeps) {
    this.#registry = registry;
    this.#deps = deps;
  }

  /** The browser said whether tab `tabId` is private (`tabs.onUpdated`), so its requests need not wait to be asked about. */
  knowTab(tabId: number, incognito: boolean): void {
    this.#private.set(tabId, incognito);
  }

  /** A request is about to go out (`webRequest.onSendHeaders`): holds its `Cookie` header for its answer. */
  onRequest(request: ObservedRequest): void {
    if (request.tabId < 0) return;
    // Unknown tabs follow the private-window rule for reading headers (D280).
    const fromPrivate = request.incognito ?? this.#private.get(request.tabId);
    const allowed = fromPrivate === false || this.#deps.privateWindowsNow?.() === true;
    if (fromPrivate === true && !allowed) return;
    // A redirect keeps the original page but uses the last hop's header.
    const page = this.#sent.get(request.requestId)?.page ?? this.#page(request.tabId);
    this.#sent.delete(request.requestId);
    this.#sent.set(request.requestId, {
      page,
      cookies: allowed ? sentCookies(request) : undefined,
    });
    for (const id of this.#sent.keys()) {
      if (this.#sent.size <= MAX_UNANSWERED_REQUESTS) break;
      this.#sent.delete(id);
    }
  }

  async onResponse(response: ObservedResponse): Promise<void> {
    const { tabId } = response;
    const sent = this.#sent.get(response.requestId);
    this.#sent.delete(response.requestId);
    if (tabId < 0) return;
    const page = await this.#responsePage(response, sent?.page);
    const tables = this.#deps.mediaTables?.();
    const detection = classifyResponse(response, tables ? mediaRules(tables) : undefined);
    if (detection === null || (await this.#leftOut(response, page))) return;
    if (!this.#isCurrent(tabId, page)) return;
    this.#registry.add(
      tabId,
      sent?.cookies === undefined ? detection : { ...detection, sentCookies: sent.cookies },
      response.frameId ?? 0,
      requestedBy(response),
    );
  }

  async #responsePage(response: ObservedResponse, sentFrom: symbol | undefined): Promise<symbol> {
    if (isNavigation(response)) return this.#newPage(response.tabId, pageKey(response.url));
    const page = sentFrom ?? this.#page(response.tabId);
    await this.#whenReady();
    return page;
  }

  async #leftOut(response: ObservedResponse, page: symbol): Promise<boolean> {
    if (!this.#isCurrent(response.tabId, page)) return true;
    // Firefox says on each request; Chromium does not, so the tab is asked once.
    const fromPrivate = response.incognito ?? (await this.#isPrivate(response.tabId));
    return fromPrivate && !(await this.#deps.privateWindowsOn());
  }

  /**
   * The tab's address changed (`tabs.onUpdated`). A full page load was already seen
   * as a navigation response, so this matters for pages that change their address
   * with the history API (single-page sites) and for pages restored from the
   * back-forward cache: both show other media without loading a new document.
   * A change of the fragment (`#...`) alone is not a new page.
   */
  async onUrlChange(tabId: number, url: string): Promise<void> {
    if (tabId < 0) return;
    const address = pageKey(url);
    const page = this.#pages.get(tabId);
    if (page?.address === address) {
      delete page.beforeRestore;
      return;
    }
    await this.#newPage(tabId, address, page === undefined || page.address === null);
  }

  #page(tabId: number): symbol {
    const page = this.#pages.get(tabId);
    if (page !== undefined && page.address !== null) return page.id;
    // Requests sent before restore can finish until the first address update.
    // Only requests sent once the page is known can survive that update.
    const address = this.#registry.page(tabId);
    if (address !== undefined) return this.#startPage(tabId, address, page?.id);
    return page?.id ?? this.#startPage(tabId, null);
  }

  #isCurrent(tabId: number, id: symbol): boolean {
    const page = this.#pages.get(tabId);
    return page?.id === id || page?.beforeRestore === id;
  }

  #startPage(tabId: number, address: string | null, beforeRestore?: symbol): symbol {
    const id = Symbol('page');
    this.#pages.set(tabId, { address, id, beforeRestore });
    return id;
  }

  /** Requests can arrive while the saved lists are loading, so mark the new page before waiting. */
  async #newPage(tabId: number, address: string, firstUpdate = false): Promise<symbol> {
    const id = this.#startPage(tabId, address);
    await this.#whenReady();
    // Only the first address report can confirm a restored list. A reload or
    // a move away and back always starts over, even at the saved address.
    if (this.#pages.get(tabId)?.id !== id) return id;
    if (!firstUpdate || this.#registry.page(tabId) !== address)
      this.#registry.newPage(tabId, address);
    return id;
  }

  async #whenReady(): Promise<void> {
    if (this.#restored || this.#deps.ready === undefined) return;
    await this.#deps.ready.catch(
      fallback('media', 'Restoring the media lists failed', undefined, 'error'),
    );
    this.#restored = true;
  }

  onTabRemoved(tabId: number): void {
    this.#private.delete(tabId);
    this.#pages.delete(tabId);
    this.#registry.clearTab(tabId);
  }

  async #isPrivate(tabId: number): Promise<boolean> {
    const known = this.#private.get(tabId);
    if (known !== undefined) return known;
    let isPrivate: boolean;
    try {
      isPrivate = await this.#deps.isPrivateTab(tabId);
    } catch {
      // Unknown tab (closed meanwhile, or a page loading in the background): treat as private.
      return true;
    }
    this.#private.set(tabId, isPrivate);
    return isPrivate;
  }
}
