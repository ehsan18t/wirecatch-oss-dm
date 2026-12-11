# Audit progress: December 2026

Active plan: [repository code audit](../../AUDIT-PLAN.md). Start revision: `22e1435d532bee63e90e3fab26c946eb0e72c43f`. Scope, checks and dispositions below describe this pass only. A no-change result requires independent review; a fix is complete only on the integration branch after merge.

| ID | Behaviour | Status | Evidence / next step |
| --- | --- | --- | --- |
| W01 | Browser wire compatibility | Verified/no change | At `22e1435d`, v2 hello and correlated responses agree across Rust, TS and native-client fixtures; v1 retirement is intentional (D280). 149 all-feature Rust tests, TS check, 13 helper, 135 protocol and 42 native-client tests passed. Regeneration left no diff. Independent reviewer and validator reconciled two rejected concerns; live browsers and reconnect out of scope. |
| W02 | Product identity and workspace wiring | Merged | Native-host identity agrees at producer and consumers. Eight installer names match release/updater expectations across supported targets. Workspace and lock versions match. W02a landed in [#584](https://github.com/ehsan18t/wirecatch-oss-dm/pull/584); W02b landed in [#585](https://github.com/ehsan18t/wirecatch-oss-dm/pull/585). |
| W02a | Commented workspace membership | Merged | [#584](https://github.com/ehsan18t/wirecatch-oss-dm/pull/584), `109ee96a`: a valid comment no longer hides five shared packages from product drift and policy inputs. Actual pnpm membership, stale-version detection, 30 focused checks and all nine PR CI jobs passed. |
| W02b | Product-name check after a rename | Merged | Verify support for `Wirecatch Pro` and `Acme.Pro` in the Rust and ESLint checks. Both detect the literal configured name and ignore near-misses after regeneration. The independent reviewer and fresh reviewer exercised normal and punctuated names through the actual tooling. [#585](https://github.com/ehsan18t/wirecatch-oss-dm/pull/585) merged at `4491c297` after nine final-head CI jobs passed. |
| W03 | Local connection and reconnect | Verified/no change | At `4491c297`, replies stay with the connection that accepted them and a stale hello cannot take ownership from the replacement. Twelve focused Rust and 22 extension checks passed. Ubuntu/Windows CI on the identical tree exercised the real bridge and sequential clients; local browser ports were simulated and local socket binding was restricted. No installed-browser claim. |
| W04 | Saved record compatibility | Verified/no change | At `109ee96a`: 76 Rust tests passed, covering 38 checked-in fixtures across 17 stored kinds. A real temporary SQLite lock kept the old record visible; after release, close and reopen read the queued update. Independent review verified older media, deletion and ID values retained their meaning. Manager lifecycle and media execution remain separate. |
| W05 | File destination and safe finalization | Merged | Ordinary occupied-name/refusal/retry preserves distinct contents. Both recovery ownership (#586) and cross-filesystem permissions (#588) are fixed on main. |
| W05a | Interrupted move with conflicting destination | Merged | At `4491c297`, recovery could delete the original when two different files had equal lengths. The fix checks content before removing a duplicate and keeps each finished row on the primary and subtitles that actually arrived. Confirmed with real disposable files: mismatch, matching copy, missing source, read failure, and a moved subtitle with two library rows across restarts. See D132.2. [#586](https://github.com/ehsan18t/wirecatch-oss-dm/pull/586) merged at `92b04c0d` after all nine CI jobs passed, including Windows and Linux recovery tests. |
| W05b | Ordinary permissions on a cross-filesystem move | Merged | The real manager used to change both 0750 and private 0600 files to 0644 when moved across Linux filesystems. Its copy now stages privately and applies only ordinary rwx bits before publication. Real cross-volume tests preserved 0750, 0600 and 0440; failed moves left the source bytes and its row intact. [#588](https://github.com/ehsan18t/wirecatch-oss-dm/pull/588) merged at `c4d4657b` after all nine PR checks passed. |
| W06 | Direct transfer ownership | Verified/no change | On `c4d4657b`, one and four connections wrote the same 4,194,441 bytes and left one final file. Pause retained 1,048,576 bytes; resume did not request those ranges again, and saved, reported and final byte counts agreed. Review and validation passed 47 distinct existing checks on Linux using local files and a loopback server. No power-loss or throughput claim. |
| W07 | Transport and pacing | Fix accompanies this entry | With two identical 128 KiB/s limits, the same 512 KiB file took 5.85 s rather than the 4.00 s seen under one limit. Waiting on both budgets together restored 4.01 s without losing either charge. Two downloads still respected one shared ceiling; limit changes, cancellation and three or more caps passed. Ordinary local HTTP, FTP and proxy cases were checked. The default engine's production dependency and feature set stayed unchanged on Linux. Completion is effective when merged. |
| W08a | Pure queue policy | Merged | At `4491c297`, two open queues sharing one slot let the first win every successive completion. A fixed-clock overnight schedule and stop-slot limits behaved correctly. This change carries the last awarded turn across manager reconciliations while preserving queue selection, limits and within-queue order. [#587](https://github.com/ehsan18t/wirecatch-oss-dm/pull/587) merged at `a85e0327` after all nine PR jobs passed. |
| W08b | Site and cookie decisions | Merged | SoundCloud's Tracks search results matched the single-track rule on desktop and in the browser. An exclusion in the shared site data now distinguishes the search route from actual artist tracks. Rust and TypeScript cover the same cases; browser targeting still permits explicit site overrides and generic detection. Ordinary domain and cookie scope checks passed without changes. [#589](https://github.com/ehsan18t/wirecatch-oss-dm/pull/589) merged at `72e8dbf9` after all nine PR checks passed. |
| W08c | Settings persistence | Unstarted |  |
| W09 | Manager restart and download lifecycle | Unstarted |  |
| W10 | Applying policy to active work | Unstarted |  |
| W11 | Browser capture decisions | Unstarted |  |
| W12 | Page reads and browser-mediated retrieval | Unstarted |  |
| W13 | Errors, logs and diagnostics | Unstarted |  |
| W14 | Stream description and output choice | Unstarted |  |
| W15 | Stream execution and child processes | Unstarted |  |
| W16 | Installing and updating media tools | Unstarted |  |
| W17 | Page media and manager orchestration | Unstarted |  |
| W18 | Browser media discovery | Unstarted |  |
| W19 | Browser UI foundations | Unstarted |  |
| W20 | Popup, notices and recovery | Unstarted |  |
| W21 | Native application lifetime | Unstarted |  |
| W22 | Desktop library and navigation | Unstarted |  |
| W23 | Desktop settings and queue editing | Unstarted |  |
| W24 | Desktop download interactions | Unstarted |  |
| W25 | Application update lifecycle | Unstarted |  |
| W26 | Install, register, package | Unstarted |  |
| W27 | Developer and test plumbing | Unstarted |  |
| W28 | Journey close-out | Unstarted |  |
