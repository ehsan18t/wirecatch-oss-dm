# lead-7 [P3] Extension helpers asAnnounce, options text, and redact slice strings by UTF-16 code unit

- Where: `extension/src/lib/media/messages.ts`, `asAnnounce`; `extension/src/lib/options.ts`, `text`; `extension/src/lib/diag/redact.ts`, `redact`
- Scope: outside (`extension`)
- Category: bug
- Failure: slicing strings by `.slice(0, max)` UTF-16 code units in `asAnnounce`, `options.ts` (`text`), or `redact.ts` (`redact`) can cut an astral character (emoji) in half, leaving a lone surrogate in extension state or UI/diagnostics text.
- Evidence: noted by `verifier-1` under `Also here` while verifying `failure-1`.
- Confidence: likely
- Fix direction: check whether any of these three paths causes a concrete failure (corrupted log/JSON/UI or thrown error) or only produces replacement character in DOM, and slice by code points if it breaks a contract.
- Gate check idea: none
