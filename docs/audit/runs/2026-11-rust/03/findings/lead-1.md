# lead-1 [P2] `OpenLinks` prints command-line links with their sign-ins

- Where: `crates/protocol/src` (the type carrying links a second launch hands to the running app, `OpenLinks` or its message), and wherever it is logged or formatted with `{:?}`
- Scope: chunk
- Category: bug
- Failure: a person starts `wirecatch https://user:password@example.com/f.zip` while the app runs; the hand-over carries the link in a type with a derived `Debug`, so any log line, panic or failed assertion that prints it shows the password, against the rule that a secret never prints (docs/ENGINEERING.md sections 6 and 11).
- Evidence: raised by `finder-tests` as a side note (not verified): `OpenLinks` keeps a derived `Debug` while other types carrying addresses (`DownloadCheck`, `CookieRequest`, `Link`) redact by hand.
- Confidence: likely
- Fix direction: carry the links as `Link` (which hides its sign-in) or give the type a redacting `Debug`, and check whether any production code prints it.
- Gate check idea: a test printing a sample of every message with sign-ins planted in each address, failing when a password appears.
