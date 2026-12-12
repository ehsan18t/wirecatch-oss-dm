import { fallback } from '../diag/log';
import { MAX_MEDIA_URL_LENGTH, type ElementInfo } from './messages';
import { elementInfo, elementSource } from './page-media';
import { pageKey } from './registry';

/** A "nothing to download" answer is asked again after this long (media may show up once playback starts). */
const RECHECK_MS = 3000;

interface Check {
  page: string | null;
  src: string | null;
  /** Null while awaiting the answer. */
  show: boolean | null;
  at: number;
}

// Keep blob addresses local and never hold a large data URL in the cache.
function localKey(url: string): string | null {
  return url.length <= MAX_MEDIA_URL_LENGTH ? pageKey(url) : null;
}

/**
 * Whether the background knows something to download for each media element. Each
 * element is asked about once per page and source, without waiting: a yes is kept, a no is
 * asked again after `RECHECK_MS`.
 */
export class DownloadableChecks {
  readonly #check: (info: ElementInfo) => Promise<boolean>;
  readonly #now: () => number;
  /** Called when an answer comes in, so the button can show. */
  readonly #answered: () => void;
  readonly #known = new WeakMap<HTMLMediaElement, Check>();

  constructor(
    check: (info: ElementInfo) => Promise<boolean>,
    now: () => number,
    answered: () => void,
  ) {
    this.#check = check;
    this.#now = now;
    this.#answered = answered;
  }

  /** The answer known now (false until one comes); asks when it does not know yet. */
  allowed(el: HTMLMediaElement): boolean {
    const page = localKey(el.ownerDocument.URL);
    const src = localKey(elementSource(el));
    const known = this.#known.get(el);
    if (known?.page === page && known.src === src) {
      if (known.show !== false) return known.show ?? false;
      if (this.#now() - known.at < RECHECK_MS) return false;
    }

    const pending: Check = { page, src, show: null, at: 0 };
    this.#known.set(el, pending);
    this.#check(elementInfo(el))
      .catch(fallback('page', 'Could not ask whether to offer this media', false))
      .then((show) => {
        // A reused player may already be waiting for another answer.
        if (this.#known.get(el) !== pending) return;
        pending.show = show;
        pending.at = this.#now();
        this.#answered();
      })
      .catch(fallback('page', 'Could not record whether to offer this media', undefined, 'error'));
    return false;
  }
}
