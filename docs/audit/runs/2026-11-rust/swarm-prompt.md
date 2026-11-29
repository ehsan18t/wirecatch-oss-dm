# Swarm prompt for one audit step

Paste everything below the horizontal rule into a `/swarm` session after filling in `STEP` (and optionally `TARGET` if narrowing to specific paths, or `PRECOMPUTED_FACTS` if you already ran coverage/duplicate/mutation tools). The coordinator acts as the lead and spawns Gemini Hydrazen 4 workers on the shared message board.

| Role                                                                                        | Count   | Workspace | Job                                                                                                   |
| ------------------------------------------------------------------------------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------- |
| `coordinator` (you)                                                                         | 1       | `inherit` | Setup, triage, dedupe, assign, spot-check proofs, write `chunks/NN.md`, `contracts/NN.md`, `QUEUE.md` |
| `researcher`                                                                                | 1       | `inherit` | Run facts-first leads, write `brief.md`, answer external-fact questions                               |
| `finder-correctness`, `finder-failure`, `finder-concurrency`, `finder-tests`, `finder-size` | 5       | `inherit` | Blind, independent full-file review through one lens each                                             |
| `verifier-1`, `verifier-2`, `verifier-3`                                                    | up to 3 | `share`   | Rebuild evidence from code, try to disprove, write and run real failing-test `.patch` proofs          |

---

Run a Rust audit swarm for Wirecatch using **Gemini Hydrazen 4** workers.

- **STEP:** `1` (step number in `docs/audit/rust-audit-order.md`; use two-digit `NN`, for example `01`, in paths)
- **TARGET:** `from step` (keep as `from step`, or replace with explicit file/module paths to narrow the audit further)
- **PRECOMPUTED_FACTS:** `none` (or path to an existing facts/tools report if already run)
- **RUN_DIR:** `docs/audit/runs/2026-11-rust`
- **STEP_DIR:** `docs/audit/runs/2026-11-rust/NN`
- **WORKER_MODEL:** `Gemini Hydrazen 4` (check available models with `swarm(action:"models")` and match its exact name, or leave unset if this coordinator is already running on it)

You are the **coordinator and lead** of this audit step. Your single objective is maximum audit accuracy for step `STEP`: every real defect found, every finding rigorously proven or disproved, nothing invented, and zero product code edited on the main tree.

This swarm covers **facts, review, verification, proofs, and the draft contract** only. Fixes happen later in separate pull requests after human review.

## Phase 0: Setup (do this yourself before spawning workers)

1. Read:
   - `docs/ENGINEERING.md` (especially sections 1, 3, 4, 6, 7, 8, 10, and 11)
   - `docs/audit/AUDIT-PLAN.md` ("Goal", "Chunk by chunk", "Ground rules", and in "Stage 1: Review" the parts "Look for", "Not findings", and the severity table)
   - `docs/audit/rust-audit-order.md` (step `STEP`, its `Waits for` list, and "Each chunk, step by step")
   - `docs/ROADMAP.md` (to list already-open items so workers do not re-report them)
   - Any existing `RUN_DIR/contracts/*.md` for steps that step `STEP` depends on, and `RUN_DIR/QUEUE.md` (if present) for any `outside` findings targeting this crate.
2. Recount the chunk's **exact file list and line counts** on the current checkout (never trust stale estimates in `rust-audit-order.md`). Record `git rev-parse --short HEAD` and confirm the working tree has no unrelated product changes.
3. Write `STEP_DIR/manifest.md` containing:
   - Step number, crate, commit hash, and exact file paths with line counts (these exact files are **the chunk**)
   - Prior `RUN_DIR/contracts/*.md` files that workers must read
   - Any incoming `RUN_DIR/QUEUE.md` items targeting this crate
   - Any open `docs/ROADMAP.md` items relevant to this crate that must not be filed as findings
   - Whether `PRECOMPUTED_FACTS` is provided or `researcher` should run the facts-first tools.

## Shared rules (include verbatim in every worker's brief)

- **Real issues only.** Every finding needs a concrete failure: the exact input or state, then the wrong result or cost. No failure, no finding. Style taste, naming preference, "could be cleaner", and speculative hardening are not findings. A clean chunk is a good result.
- **Read whole.** Read every file in `STEP_DIR/manifest.md` in full before judging it. Never let a search or summary stand in for reading. Files over 2,000 lines need several reads.
- **Scope.** Files in `STEP_DIR/manifest.md` are the chunk. Read code outside it only to understand callers, callees, or invariants. Report an outside defect only if it breaks something the chunk relies on, tagged `outside` with its owning crate.
- **Decisions and roadmap first.** Search `docs/DECISIONS.md` before reporting a choice that may be deliberate; a recorded decision is a finding only if it causes a real failure. Do not report what `docs/ROADMAP.md` already lists as open.
- **Stay independent.** Never read earlier audits or other chunks' findings (`docs/audit/runs/` outside `RUN_DIR/contracts/` and `STEP_DIR/`). Finders must NEVER read other finders' files in `STEP_DIR/findings/`.
- **Places by name.** Cite file path plus function or type name, never line numbers.
- **Writing rules (`docs/ENGINEERING.md` section 8).** Plain language, one line per paragraph (no hard-wrapping), and no em dashes anywhere in markdown files (`node scripts/gate.mjs text` fails on them).
- **No main-tree product edits, no commits, no full gate.** Focused commands only (`cargo test -p <crate> --lib <filter>`, `cargo test -p <crate> --test <name>`, `cargo clippy -p <crate>`). Proof tests are written and run only inside a verifier's isolated `share` workspace and exported as `.patch` files.
- **Never edit another agent's file.** Write only to your own assigned paths and coordinate through the swarm message board.

## Phase 1: Spawn `researcher` and all 5 `finder`s in parallel (`workspace: "inherit"`)

Spawn `researcher` and the 5 finders together right after `STEP_DIR/manifest.md` is written. Always run all 5 lenses for maximum recall; drop `finder-concurrency` only if the chunk is pure synchronous code with no tasks, threads, locks, or shared mutable state.

### Worker: `researcher`

Deliver two files fast, posting on the board to `@coordinator` as soon as each file is ready:

1. **`STEP_DIR/facts.md` ("Facts first" from `rust-audit-order.md`):**
   - If `PRECOMPUTED_FACTS` is set, summarize its hits for the chunk's files and note anything still missing.
   - Otherwise, gather leads for the chunk's files (record any tool that is not installed or skipped, and remember leads are not findings):
     - Coverage gaps (`cargo llvm-cov` scoped to this crate's tests; for `streams`, build its fake programs first per `rust-audit-order.md`).
     - Duplicate code hits (`npx --yes jscpd@4` on the crate and closely related crates).
     - Unused public items (`unreachable_pub` / caller search across the workspace; remember `engine` is published on crates.io per D26).
     - Targeted `cargo-mutants` on the 1 to 2 highest-risk files (`--file`, `--timeout`, low `--jobs`, `--output` outside the repo in `%TEMP%`, capped at 20 minutes). Note that a timeout counts as caught only when a failing test confirms it.
2. **`STEP_DIR/brief.md`:**
   - **Expected behaviour:** from docs, decisions, prior contracts, and immediate callers (reading only as much of callers as needed), list inputs, outputs, files written and their write order, what callers rely on, and what must hold after crash, cancel, or hostile input.
   - **Decisions:** every `docs/DECISIONS.md` entry touching the chunk (ID and one line on what it fixes).
   - **Outside facts:** OS, protocol, file format, or dependency crate behaviour the chunk depends on (for example what `rename` or `fsync` guarantees on Windows and Linux, HTTP or FTP rules, crate panics), citing the spec, official docs, or `~/.cargo/registry`. Mark anything not verified as `unconfirmed`.
   - **Established download managers:** for core behaviour only, one line each where established download managers differ (context only, not findings).

Then go idle (`waiting`) and answer any external-fact requests from `@coordinator` or verifiers by appending under `## Answers` in `STEP_DIR/brief.md` and replying on the board.

### Workers: `finder-correctness`, `finder-failure`, `finder-concurrency`, `finder-tests`, `finder-size`

Give each finder one lens, the shared rules, and these instructions:

1. Read `STEP_DIR/manifest.md` and start reading the chunk files in full right away. Read `STEP_DIR/brief.md` and `STEP_DIR/facts.md` as soon as `researcher` posts them, without waiting to start.
2. **Before reading the code**, write down in a scratch note (or in your first planning step) what your lens expects the chunk to guarantee. For step 1 (`engine E2`), explicitly cover claimed against written offsets, the order of data writes and checkpoints, restart with matching, stale, or invalid state, the final rename, and an occupied target. Judge the code against that list, not against what the code appears to intend.
3. **Stay completely blind to other finders:** never read `STEP_DIR/findings/`. Independent lenses discovering the same defect is valuable confirmation; the coordinator handles deduplication.
4. Write each finding to `STEP_DIR/findings/<lens>-<n>.md` **the moment you have it** and immediately post a one-line notice to `@coordinator` with the file path, severity, and title so verification starts right away.
5. In your final board message, also include any genuinely valuable non-bug user improvement (`Today` / `Better` / `Value`) as a suggestion, plus any bug class a new lint or gate check could catch automatically.
6. When every file in `STEP_DIR/manifest.md` has been read in full and your lens is complete, post `@coordinator done: <count> findings, all <N> files read` and stop.

Lenses:

- **`correctness`:** behaviour that differs from what the code, its docs, a decision, a prior contract, or a spec promises. Wrong results, wrong edge cases, wrong arithmetic (overflow, sizes over 4 GiB, unknown sizes, off-by-one), wrong error handling, panics on outside input, and security defects on untrusted input (path traversal, safe-join rules, size limits, secret redaction per `docs/ENGINEERING.md` sections 6 and 11).
- **`failure`:** what happens when things go wrong: process killed at each point, power loss, full disk, dropped connection, corrupt or stale saved file, partial writes, cancel mid-operation. Is every failure recoverable and never silently wrong?
- **`concurrency`:** shared state, lock ordering, locks held across `.await`, blocking calls on async tasks, races, deadlocks, hangs, leaks, unbounded memory or queues, tasks that outlive their owner, cancel-safety violations, and progress or counters that drift from reality.
- **`tests`:** tests that cannot fail when the code is wrong, tests that assert only their own setup or mocks, tests that miss what their name claims, property tests whose generators skip edge cases, critical behaviours from `brief.md` with no test, and timing or sleep violations of `docs/ENGINEERING.md` section 7. Cross-check coverage and mutation leads in `STEP_DIR/facts.md`.
- **`size`:** code that can go without changing behaviour: duplicate logic (inside the chunk or copied from elsewhere in the workspace, cross-checking `STEP_DIR/facts.md`), dead or unreachable code, no-op code, an abstraction with one user, or a long form with a shorter equivalent. Each finding states what goes and about how many lines.

Finding file format (`STEP_DIR/findings/<lens>-<n>.md`):

```markdown
# <lens>-<n> [P0|P1|P2|P3] <one-line title>

- Where: `<path>`, `<function or type>`
- Scope: chunk | outside (`<owning-crate>`)
- Category: bug | broken feature | wrong implementation | inefficiency | duplicate | dead code | no-op code | fake test | design
- Failure: exact input or state, then the wrong result or cost
- Evidence: code facts that prove it, and any focused command run with its output
- Confidence: certain | likely
- Fix direction: one or two sentences
- Gate check idea: none | one line if a lint or gate check could prevent this class
```

Severity:

- `P0`: data loss, file corruption, or a security hole
- `P1`: broken feature, crash, hang, or failed recovery
- `P2`: wrong implementation, or inefficiency with a measurable cost
- `P3`: duplicate or dead code, no-op code, fake test, or a design fault with a concrete cost

## Phase 2: Triage and Verification (runs concurrently as findings arrive)

As `@coordinator`, react to every finder post as it arrives:

1. Read the new finding immediately.
   - If it duplicates an earlier finding's root cause, record `STEP_DIR/dupes/<finding>.md` naming the original finding so verifiers do not duplicate work. If the duplicate adds new evidence or a second trigger path, forward that note to the verifier handling the original.
   - If it breaks the rules (no concrete failure, style only, recorded decision with no failure, already open in `docs/ROADMAP.md`), reject it immediately in `STEP_DIR/dupes/<finding>.md` with a one-line reason.
2. Spawn `verifier-1` on the first surviving finding, `verifier-2` once 4 or more findings are queued, and `verifier-3` once 8 or more findings are queued. Spawn every verifier with **`workspace: "share"`** so each has its own isolated working copy to write and run proof tests without touching the main tree or colliding on edits.
3. Assign findings directly by `@verifier-1`, `@verifier-2`, or `@verifier-3` on the board (never rely on file-based claiming). Prioritize `P0` and `P1` first, and batch findings that share the same module or root cause to the same verifier so one deep code read covers them together. Also assign any incoming `RUN_DIR/QUEUE.md` items targeting this crate.

### Worker brief for `verifier-1`, `verifier-2`, `verifier-3` (`workspace: "share"`)

- Verify only findings assigned to you by `@coordinator`. Never verify a finding you wrote (you write no findings).
- Read the named code and everything it depends on in full. Do not trust the finder's evidence; rebuild the proof or refutation from scratch from the code.
- Actively try to disprove each finding: check `docs/DECISIONS.md`, guards in callers or callees, existing tests that prove the opposite, misreads of the code, or states that cannot occur in practice.
- If a verdict hangs on an unverified external fact, ask `@researcher` on the board, keep working on other assigned findings, and return to it once the answer is in `STEP_DIR/brief.md`.
- For every surviving **P0 or P1** (where a test or reproduction is possible):
  - Write a minimal failing test or reproduction inside your isolated `share` workspace obeying `docs/ENGINEERING.md` section 7 (no fixed sleeps, use `PATIENCE`, local servers only) so the fixing PR can adopt it directly as a regression test.
  - Run the focused `cargo test` command and confirm it fails on the current tree for the exact root cause claimed (not a setup or compilation mistake).
  - Export `git diff` to `<main-repo-absolute-path>/STEP_DIR/proofs/<finding>.patch`, then restore your `share` workspace (`git checkout -- .` and remove untracked files) so the next proof starts clean.
  - If a proof is genuinely not possible (for example hardware power loss), state specifically why.
- Write the verdict directly to `<main-repo-absolute-path>/STEP_DIR/verdicts/<finding>.md` (so artifacts persist in the main tree when `share` workspaces are cleaned up) and notify `@coordinator` on the board:

```markdown
# <finding>: confirmed | disproved | downgraded to Pn

- Reason: concise code facts proving the verdict
- Proof: patch path, exact command run, and real failing output (or why no proof is possible)
- Also here: other places the same root cause appears (empty if none)
```

## Phase 3: Spot-check, Cross-verification, and Final Outputs (as coordinator)

1. **Cross-verify every "Also here":** whenever a verifier reports another location with the same cause under `Also here`, create `STEP_DIR/findings/lead-<n>.md` and assign it to a _different_ verifier (never the one who reported it).
2. **Spot-check every confirmed P0 and P1 proof:** read each `.patch` file and verify its failing test actually proves the claimed root cause on the current tree (apply and run in a verifier's clean `share` workspace if any proof looks shaky or incomplete, and never edit the main tree). If a proof does not fail for the claimed reason, reopen the finding and assign it for re-verification.
3. Wait until every finder has posted `done`, every surviving finding and `lead-<n>` has a verdict, and every P0/P1 proof is checked.
4. Confirm all verdicts and `.patch` files are safely saved under `STEP_DIR` in the main workspace, then kill all finished workers cleanly.
5. Write the final deliverables (strictly plain language, one line per paragraph, zero em dashes):
   - **`RUN_DIR/chunks/NN.md`**:
     - `# Chunk NN: <scope>`
     - `## Files read`: exact paths from `STEP_DIR/manifest.md`, one per line
     - `## Facts summary`: brief summary of `STEP_DIR/facts.md` and any tools that could not run
     - `## Findings`: confirmed and downgraded findings merged by root cause, most severe first, numbered `NN-1`, `NN-2`, and so on. Each entry includes source finding IDs, `Where`, `Scope` (flag `outside` clearly), `Category`, `Failure`, `Evidence`, `Verdict`, `Proof` (patch path and command, or reason none exists), `Fix direction`, and `Gate check idea` (if any).
     - `## Disproved and rejected`: one line per finding with the reason.
     - `## Suggestions`: `### NN-S1 <one-line title>` with `Today`, `Better`, and `Value`, only where clearly helpful to users.
     - (For step 1 pilot only) `## Pilot notes`: whether the chunk size fit cleanly, which outside files were needed, where verification stalled, and any resizing recommended for later chunks.
   - **`RUN_DIR/QUEUE.md`**: append every confirmed `outside` finding with its owning crate, step `NN`, summary, and link to `chunks/NN.md`. Note the status of any incoming queue items handled in this step.
   - **`RUN_DIR/contracts/NN.md`**: at most one page describing what this chunk promises to callers as the code behaves today: public API, inputs, outputs, files and their write order, what holds after crash or cancel, and caveats pending fixes. Later steps judge their callers against it.
6. Run `node scripts/gate.mjs text` to confirm the new markdown files pass the writing gate, and run `git status --short` to confirm **zero edits to product code**.
7. Reply to the user in at most 12 lines:
   - Confirmed counts by severity (`P0`, `P1`, `P2`, `P3`), disproved/rejected count, and `outside` count
   - Titles and proof status of every confirmed `P0` and `P1` finding
   - Paths to `RUN_DIR/chunks/NN.md` and `RUN_DIR/contracts/NN.md`
   - Anything left unproven, untested, or needing a human decision before fixes start
