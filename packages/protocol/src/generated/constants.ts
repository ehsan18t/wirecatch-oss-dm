// Generated from crates/protocol by `pnpm protocol:generate`. Do not edit; run it again after changing the constants there.

import type { Accent } from './Accent';
import type { Call } from './Call';
import type { ErrorCode } from './ErrorCode';
import type { Event } from './Event';
import type { MediaTables } from './MediaTables';

/**
 * The newest protocol version this build speaks. Raised by every change to the wire format
 * that a peer may need to know about, such as a new call, event, error code or field; a
 * change only this build can see, such as a clearer error message, leaves it (D32).
 */
export const PROTOCOL_VERSION = 2;

/**
 * The oldest protocol version this build still speaks. Raised only by a change an older
 * peer cannot read, which then cannot connect at all and is told to update (D32).
 */
export const MIN_PROTOCOL_VERSION = 2;

/**
 * Request id the app uses for an error it cannot tie to a request (for example an
 * unreadable frame). Clients start their ids at 1.
 */
export const UNKNOWN_REQUEST_ID = 0;

/**
 * How long the bridge waits for the app, in milliseconds, from its first connection
 * attempt to giving up, starting the app included. A client that may make the bridge
 * start the app waits longer than this for the answer to `hello`.
 */
export const BRIDGE_START_BUDGET_MS = 5000;

/**
 * How long the app waits, in milliseconds, for a browser to say it showed a notice
 * ([`Call::NoticeShown`]) before it shows the system notification instead (D65). A browser
 * gives no notice that waited longer for its frame, since the person was told by then.
 */
export const NOTICE_ANSWER_WAIT_MS = 1000;

/**
 * The most links one [`Call::OpenLinks`] hands over; the app keeps the first ones.
 */
export const MAX_OPEN_LINKS = 20;

/**
 * Largest message body in bytes. Browsers refuse messages from a native host larger
 * than 1 MiB; the same cap applies to every local connection so no side can be made to
 * allocate more.
 */
export const MAX_FRAME_LEN = 1048576;

/**
 * Every [`Accent`], in the order settings offer them. The design system in `packages/ui`
 * reads this list and defines a palette for each of these but `system`; its tests fail on
 * an accent without one.
 */
export const ACCENTS: readonly Accent[] = [
  'cyan',
  'purple',
  'blue',
  'green',
  'orange',
  'pink',
  'red',
  'teal',
  'indigo',
  'amber',
  'system',
  'graphite_ember',
];

/**
 * Most redirect addresses kept for a browser download.
 */
export const MAX_DOWNLOAD_REDIRECTS = 20;

/**
 * The most bytes of an answer's body in one [`PageReadPart`]: under `MAX_FRAME_LEN` once in base64 and JSON.
 */
export const MAX_PAGE_READ_PART = 524288;

/**
 * The longest answer body a page read takes; the browser fails a longer one as [`PageReadFailure::TooLarge`].
 */
export const MAX_PAGE_READ_LEN = 33554432;

/**
 * The longest request body a page read carries.
 */
export const MAX_PAGE_READ_BODY = 262144;

/**
 * How long the app waits for the whole answer to a page read, in milliseconds: under yt-dlp's own 20 seconds, so a browser too slow fails the read and the run can read directly.
 */
export const PAGE_READ_TIMEOUT_MS = 15000;

/**
 * Words that make a name a secret's when one of its segments is the word (see the module documentation for how a name is split). `key` alone counts, so `Invalid key: 5` loses its 5: a bare `key=` pair is most often an API key.
 */
export const SECRET_WORDS: readonly string[] = [
  'token',
  'secret',
  'password',
  'passwd',
  'passphrase',
  'pass',
  'pwd',
  'passcode',
  'session',
  'sessionid',
  'sessid',
  'jsessionid',
  'phpsessid',
  'sid',
  'sig',
  'signature',
  'hdnts',
  'key',
  'apikey',
  'accesskey',
  'privatekey',
  'private',
  'auth',
  'authentication',
  'authorization',
  'bearer',
  'credential',
  'credentials',
  'cookie',
  'cookies',
  'csrf',
  'xsrf',
  'jwt',
  'otp',
];

/**
 * Endings that make a segment run together from words a secret's: `accesstoken`, `clientsecret`, `oauth`, `proxyauthorization`, `xapikey`. Only as an ending, so `tokens` and `author` keep their values.
 */
export const SECRET_ENDINGS: readonly string[] = [
  'token',
  'secret',
  'password',
  'passwd',
  'passphrase',
  'passcode',
  'auth',
  'authorization',
  'credential',
  'credentials',
  'cookie',
  'apikey',
  'accesskey',
  'privatekey',
  'sessionid',
  'sessid',
  'signature',
];

/**
 * Secret words that name a password, whose value after a `:` may be several words (`password: correct horse battery staple`).
 */
export const PASSWORD_WORDS: readonly string[] = [
  'password',
  'passwd',
  'passphrase',
  'pass',
  'pwd',
  'passcode',
];

/**
 * Headers that carry the browser's cookies, compared in lowercase. A cookie header's value holds `;`, `=` and quotes, and runs to the end of its field.
 */
export const COOKIE_HEADERS: readonly string[] = ['cookie', 'set-cookie'];

/**
 * Headers that carry a sign-in, compared in lowercase. Their value holds spaces and, for `Digest`, `name=value` pairs of its own, and runs to the end of its field.
 */
export const AUTHORIZATION_HEADERS: readonly string[] = ['authorization', 'proxy-authorization'];

/**
 * Authorization schemes whose next word is a credential, compared in lowercase. `Digest` is not one: its credential is a list of named pairs.
 */
export const AUTH_SCHEMES: readonly string[] = ['bearer', 'basic', 'negotiate', 'ntlm'];

/**
 * Shortest word after a scheme other than `Bearer` that is taken for a credential.
 */
export const CREDENTIAL_MIN_CHARS = 8;

/**
 * How services start their keys, compared as written: those of Stripe, Anthropic, `OpenAI`, `GitHub`, `GitLab`, npm, Slack, AWS and Google.
 */
export const KEY_PREFIXES: readonly string[] = [
  'sk_live_',
  'sk_test_',
  'sk-live-',
  'sk-test-',
  'pk_live_',
  'pk_test_',
  'rk_live_',
  'rk_test_',
  'sk-ant-',
  'sk-proj-',
  'ghp_',
  'gho_',
  'ghu_',
  'ghs_',
  'ghr_',
  'github_pat_',
  'glpat-',
  'npm_',
  'xoxa-',
  'xoxb-',
  'xoxp-',
  'xoxr-',
  'xoxs-',
  'AKIA',
  'ASIA',
  'AIza',
];

/**
 * Fewest characters after a key prefix for a word to be taken for a key, so prose that starts the same way (`AKIA` alone) is kept.
 */
export const KEY_MIN_REST = 16;

/**
 * The protocol version that added each call (D32): a client sends a call only on a connection whose version has it.
 */
export const CALL_SINCE: Readonly<Record<Call['method'], number>> = {
  add_download: 1,
  check_download: 2,
  get_options: 2,
  get_shell_config: 2,
  hello: 1,
  invoke_action: 2,
  list_queues: 1,
  notice_pressed: 2,
  notice_shown: 2,
  open_links: 2,
  page_options: 2,
  page_read_answered: 2,
  page_read_failed: 2,
  page_read_part: 2,
  pause_all: 1,
  private_session_ended: 2,
  resume_all: 1,
  set_option: 2,
  show_browser_settings: 2,
  show_window: 1,
  withdraw_download: 1,
};

/**
 * The protocol version that added each event (D32): the app sends an event only on a connection whose version has it.
 */
export const EVENT_SINCE: Readonly<Record<Event['type'], number>> = {
  notice_requested: 2,
  notice_withdrawn: 2,
  options_changed: 2,
  page_read_cancelled: 2,
  page_read_requested: 2,
  queues_changed: 1,
  shell_config_changed: 2,
};

/**
 * The protocol version that added each error code (D32): the app sends a connection only codes its version has.
 */
export const ERROR_CODE_SINCE: Readonly<Record<ErrorCode, number>> = {
  addon_required: 1,
  app_not_running: 1,
  app_unavailable: 1,
  internal: 1,
  invalid_request: 1,
  invalid_url: 1,
  limit_reached: 2,
  not_found: 1,
  not_started: 1,
  unsupported_call: 2,
  unsupported_version: 1,
  update_check_failed: 2,
  wrong_state: 2,
};

/**
 * The tables the extension finds media with before the app first sends its own
 * (`MediaTables::default`, D280).
 */
export const DEFAULT_MEDIA_TABLES: MediaTables = {
  audio_extensions: ['mp3', 'm4a', 'ogg', 'oga', 'opus', 'wav', 'flac', 'aac', 'weba'],
  dash_extensions: ['mpd'],
  dash_types: ['application/dash+xml', 'video/vnd.mpeg.dash.mpd'],
  hls_extensions: ['m3u8'],
  hls_types: [
    'application/vnd.apple.mpegurl',
    'application/x-mpegurl',
    'audio/mpegurl',
    'audio/x-mpegurl',
  ],
  min_direct_bytes: 102400,
  segment_extensions: ['ts', 'm4s', 'm4f', 'm4v-seg', 'cmfv', 'cmfa', 'aac-seg'],
  segment_types: ['video/mp2t', 'video/iso.segment', 'audio/iso.segment'],
  video_extensions: ['mp4', 'm4v', 'webm', 'mkv', 'mov', 'ogv', 'avi', 'flv', '3gp'],
};

/**
 * Most groups an option list holds; the extension leaves out any past it.
 */
export const MAX_OPTION_GROUPS = 32;

/**
 * Most options one group holds; the extension leaves out any past it.
 */
export const MAX_OPTIONS_PER_GROUP = 64;

/**
 * Most choices one option offers; the extension leaves out any past it.
 */
export const MAX_OPTION_CHOICES = 500;

/**
 * Longest text of an option the extension shows, in characters; it cuts anything longer.
 */
export const MAX_OPTION_TEXT_CHARS = 500;

/**
 * How long a capture may wait for the app, in milliseconds, from the browser's event to the
 * app's answer to `check_download`, starting the app included. Past it the download goes on
 * in the browser, and a later acceptance starts nothing.
 */
export const CAPTURE_DEADLINE_MS = 12000;

/**
 * The control kinds an option may name (`shell::kinds`, D280).
 */
export const OPTION_KINDS: Readonly<
  Record<
    'toggle' | 'choice' | 'choices' | 'number' | 'limit' | 'action' | 'note' | 'browser',
    string
  >
> = {
  action: 'action',
  browser: 'browser',
  choice: 'choice',
  choices: 'choices',
  limit: 'limit',
  note: 'note',
  number: 'number',
  toggle: 'toggle',
};

/**
 * The rows a `browser` option may name (`shell::BROWSER_ROWS`).
 */
export const BROWSER_ROWS: readonly string[] = ['shortcut', 'page_site'];

/**
 * The actions the extension's own design runs (`shell::actions`).
 */
export const SHELL_ACTIONS: Readonly<Record<'ignore_site' | 'take_site', string>> = {
  ignore_site: 'ignore_site',
  take_site: 'take_site',
};
