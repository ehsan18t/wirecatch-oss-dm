# lead-2 [P2] NoticeCenter#show skips age check when frame port is already connected

- Where: `extension/src/lib/notices/center.ts`, `NoticeCenter#show`
- Scope: outside (`extension`)
- Category: wrong implementation
- Failure: when a notice frame is already connected on the focused tab, `NoticeCenter#show` awaits `focusedTab()` and then posts directly to `frame.port` without checking `NOTICE_ANSWER_WAIT_MS`, so a note that waited past the app's 1000 ms timeout during `focusedTab()` or transit still renders in the tab after the system notification already appeared.
- Evidence: noted by `verifier-2` while verifying `concurrency-1`.
- Confidence: likely
- Fix direction: stamp arrival time at the start of `NoticeCenter#show` and check `now - arrival < NOTICE_ANSWER_WAIT_MS` before posting even when `frame.port` is already connected.
- Gate check idea: none
