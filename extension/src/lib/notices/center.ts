/**
 * The app's notices in the tab the person is looking at (D65). The app asks every connected browser;
 * this one shows a notice only while it is the program in front and its tab is a web page whose page
 * script can place the notices frame, and tells the app once the notices page has the notice on screen,
 * so the app shows a system notification whenever the notice did not show. Each tab's frame proves
 * itself with the token its page script made, so a website that frames the notices page itself gets
 * nothing. The notices still open are one list that follows the person: turning to another tab takes
 * the frame away and shows them there, so a notice closed anywhere never shows again.
 */
import {
  NOTICE_ANSWER_WAIT_MS,
  type BrowserNotice,
  type Event,
  type NoticeId,
} from '@wirecatch/protocol';
import { fallback, log } from '../diag/log';
import {
  isFromNoticesPage,
  NOTICES_PORT,
  type FromNoticesPage,
  type ToNoticesPage,
} from './messages';

/**
 * How long a frame has to connect before it is taken away: its page left, its website removed it,
 * or did not let it load. The app has told its notices another way by then.
 */
export const CONNECT_WAIT_MS = 3000;

/** What the app asks of the notices: one to show, or one to take back. */
export type NoticeEvent = Extract<Event, { type: 'notice_requested' | 'notice_withdrawn' }>;

/** What the notice center needs from the browser and the app. */
export interface NoticeCenterDeps {
  /** The tab the person is looking at, while the browser is in front and the tab is a web page; null otherwise. */
  focusedTab: () => Promise<number | null>;
  /** Asks the tab's page script to place a fresh notices frame: its token, or null when the page cannot. */
  mount: (tabId: number) => Promise<string | null>;
  /** Asks the tab's page script to take the notices frame away. */
  unmount: (tabId: number) => Promise<void>;
  /** Tells the app the notice is on screen. */
  shown: (id: NoticeId) => Promise<void>;
  /** Tells the app the person pressed one of the notice's buttons, or its text (`button` null). */
  pressed: (id: NoticeId, button: number | null) => Promise<void>;
  /** Milliseconds since some fixed point. */
  now: () => number;
}

/** The part of a `runtime.Port` the notice center uses. */
export interface NoticesPort {
  name: string;
  postMessage: (message: ToNoticesPage) => void;
  disconnect: () => void;
  onMessage: { addListener: (listener: (message: unknown) => void) => void };
  onDisconnect: { addListener: (listener: () => void) => void };
}

/** One tab's notices frame. */
interface Frame {
  token: string;
  /** The notices page's port, once it has proved itself. */
  port: NoticesPort | null;
  /** Notices waiting for the page to connect, with when they came; a moved one was told already. */
  waiting: { notice: BrowserNotice; at: number; moved: boolean }[];
  /** The notices sent to this tab, whose buttons it may press. */
  sent: Set<NoticeId>;
  /** The last notice sent, so an `empty` that crossed a newer notice does not close the frame. */
  last: NoticeId | null;
}

export class NoticeCenter {
  readonly #deps: NoticeCenterDeps;
  readonly #frames = new Map<number, Frame>();
  /** Tabs closed during the latest focus lookup, whose answer may already be out of date. */
  #checking: Set<number> | null = null;
  readonly #pending = new Map<NoticeId, BrowserNotice>();
  /** Frames being placed, so notices that arrive together share one. */
  readonly #placing = new Map<number, Promise<string | null>>();
  /** Notices given and not gone yet, in order, with when their time is up (null: until closed). */
  readonly #open = new Map<NoticeId, { notice: BrowserNotice; until: number | null }>();

  constructor(deps: NoticeCenterDeps) {
    this.#deps = deps;
  }

  /** Does what the app asks of the notices. */
  follow(event: NoticeEvent): Promise<void> {
    if (event.type === 'notice_requested') return this.show(event.data);
    this.withdraw(event.data);
    return Promise.resolve();
  }

  /** A notice can be withdrawn even while the browser is finding the tab or placing its frame. */
  show(notice: BrowserNotice): Promise<void> {
    this.#pending.set(notice.id, notice);
    return this.focusChanged();
  }

  /** Only the latest focus check places notices. Keep the current frame when the browser falls behind. */
  async focusChanged(): Promise<void> {
    const removed = new Set<number>();
    this.#checking = removed;
    const tabId = await this.#deps
      .focusedTab()
      .catch(fallback('notices', 'Could not tell which tab the person is looking at', null));
    if (this.#checking !== removed) return;
    this.#checking = null;
    for (const other of this.#placing.keys()) if (other !== tabId) this.#close(other);
    if (tabId === null || removed.has(tabId)) {
      for (const [id, frame] of this.#frames) if (frame.last === null) this.#close(id);
      this.#pending.clear();
      return;
    }
    for (const other of this.#frames.keys()) if (other !== tabId) this.#close(other);
    const frame = this.#frames.get(tabId);
    if (frame && frame.last !== null) this.#deliver(tabId, frame);
    else await this.#place(tabId, frame);
  }

  /** A fresh frame gets the open list once, before any new notices that came during placement. */
  async #place(tabId: number, frame: Frame | undefined): Promise<void> {
    const now = this.#deps.now();
    const open = [...this.#open.values()].filter(({ until }) => until === null || until > now);
    if (open.length === 0 && this.#pending.size === 0) {
      this.#close(tabId);
      return;
    }
    const placed = frame ?? (await this.#mount(tabId));
    if (placed?.last !== null || this.#checking || this.#frames.get(tabId) !== placed) return;
    for (const { notice, until } of open) {
      if (!this.#open.has(notice.id)) continue;
      this.#give(placed, { ...notice, stays_ms: until === null ? null : until - now }, true);
    }
    this.#deliver(tabId, placed);
  }

  #deliver(tabId: number, frame: Frame): void {
    const now = this.#deps.now();
    for (const notice of this.#pending.values()) {
      this.#open.set(notice.id, {
        notice,
        until: notice.stays_ms === null ? null : now + notice.stays_ms,
      });
      this.#give(frame, notice, false);
    }
    this.#pending.clear();
    // With nothing to show, the page will never send an empty message.
    if (frame.last === null) this.#close(tabId);
  }

  #give(frame: Frame, notice: BrowserNotice, moved: boolean): void {
    frame.sent.add(notice.id);
    frame.last = notice.id;
    if (frame.port) frame.port.postMessage({ type: 'notice', notice });
    else frame.waiting.push({ notice, at: this.#deps.now(), moved });
  }

  /** Register the port's frame even if another focus check is still deciding where the notices go. */
  async #mount(tabId: number): Promise<Frame | null> {
    let placing = this.#placing.get(tabId);
    if (!placing) {
      placing = this.#deps
        .mount(tabId)
        .catch(fallback('notices', 'The page could not take the notices frame', null));
      this.#placing.set(tabId, placing);
    }
    const token = await placing;
    if (this.#placing.get(tabId) !== placing) return null;
    this.#placing.delete(tabId);
    if (token === null) {
      if (!this.#checking) this.#pending.clear();
      return null;
    }
    const frame: Frame = { token, port: null, waiting: [], sent: new Set(), last: null };
    this.#frames.set(tabId, frame);
    setTimeout(() => {
      if (this.#frames.get(tabId) === frame && frame.port === null) this.#close(tabId);
    }, CONNECT_WAIT_MS);
    return frame;
  }

  /** The app took notice `id` back: it leaves every page that shows it, and is not moved again. */
  withdraw(id: NoticeId): void {
    this.#pending.delete(id);
    this.#open.delete(id);
    for (const frame of this.#frames.values()) {
      if (!frame.sent.has(id)) continue;
      frame.waiting = frame.waiting.filter(({ notice }) => notice.id !== id);
      frame.port?.postMessage({ type: 'withdraw', id });
    }
  }

  /** A port opened to the background: a notices page's when its first message carries a frame's token. */
  connect(port: NoticesPort): void {
    if (port.name !== NOTICES_PORT) return;
    let tabId: number | null = null;
    port.onMessage.addListener((message) => {
      if (!isFromNoticesPage(message)) {
        log.warn('notices', 'The notices page sent a message it should not have');
        return;
      }
      if (message.type === 'hello') {
        tabId = this.#adopt(port, message.token);
        if (tabId === null) port.disconnect();
        return;
      }
      if (tabId !== null) this.#fromPage(tabId, port, message);
    });
    port.onDisconnect.addListener(() => {
      if (tabId !== null && this.#frames.get(tabId)?.port === port) this.#frames.delete(tabId);
    });
  }

  /** What the proved notices page of tab `tabId` says over `port`, while that is still its frame's. */
  #fromPage(
    tabId: number,
    port: NoticesPort,
    message: Exclude<FromNoticesPage, { type: 'hello' }>,
  ): void {
    const frame = this.#frames.get(tabId);
    if (frame?.port !== port) return;
    switch (message.type) {
      case 'shown':
        if (frame.sent.has(message.id)) {
          void this.#deps
            .shown(message.id)
            .catch(fallback('notices', 'Could not tell the app a notice showed', undefined));
        }
        return;
      case 'pressed':
        if (frame.sent.has(message.id)) {
          void this.#deps
            .pressed(message.id, message.button)
            .catch(fallback('notices', 'Could not tell the app a notice was pressed', undefined));
        }
        return;
      case 'gone':
        if (frame.sent.has(message.id)) this.#open.delete(message.id);
        return;
      case 'empty':
        if (message.last === frame.last) this.#close(tabId);
        return;
    }
  }

  /** Gives the frame whose token this is its port and its waiting notices; its tab, or null for no such frame. */
  #adopt(port: NoticesPort, token: string): number | null {
    for (const [tabId, frame] of this.#frames) {
      if (frame.token !== token || frame.port !== null) continue;
      frame.port = port;
      // A notice that waited longer than the app does was told in a system notification by now.
      const since = this.#deps.now() - NOTICE_ANSWER_WAIT_MS;
      for (const { notice, at, moved } of frame.waiting.splice(0)) {
        if (moved || at >= since) port.postMessage({ type: 'notice', notice });
        else this.#open.delete(notice.id);
      }
      return tabId;
    }
    return null;
  }

  /** The tab's frame has no notices left, or never connected: it goes. */
  #close(tabId: number): void {
    if (!this.#placing.delete(tabId) && !this.#frames.has(tabId)) return;
    const frame = this.#frames.get(tabId);
    this.#frames.delete(tabId);
    frame?.port?.disconnect();
    void this.#deps
      .unmount(tabId)
      .catch(fallback('notices', 'Could not take the notices frame away', undefined));
  }

  /** The tab closed: its frame went with it. */
  tabRemoved(tabId: number): void {
    this.#checking?.add(tabId);
    if (this.#placing.delete(tabId) && !this.#checking) this.#pending.clear();
    this.#frames.delete(tabId);
  }
}
