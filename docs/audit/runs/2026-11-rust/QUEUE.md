# Cross-chunk queue

Findings discovered during a step whose fix belongs in a crate or chunk audited in a later step.

## Open

| Owning crate (step)              | Found in | Severity | Summary                                                                                                                                                                                                                                                                                                                   | Full details                 |
| -------------------------------- | -------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------- |
| `wirecatch-streams` S2 (step 24) | Step 01  | P2       | `streams::download::join::move_to_free_name` omits parent-directory `sync_all()` on Unix when `target == output` before `work.remove()`, risking data loss (`01-9`, `lead-3`). Confidence likely: needs a file system that commits the deletion before the rename                                                         | [chunks/01.md](chunks/01.md) |
| `wirecatch-core` C2 (step 28)    | Step 01  | P2       | `relocate::move_by_copy` deletes the source file on Unix after an unsynced `naming::rename_no_replace`, and `finish_interrupted_move` runs `discard_staged` on restart, risking data loss (`01-8`, `lead-2`). Confidence certain: the copy runs across drives, where no shared journal orders the unlink after the rename | [chunks/01.md](chunks/01.md) |
| `wirecatch-core` C6 (step 32)    | Step 01  | P2       | `core` `media_run::placement` (`move_to_free_name` and `place_noting`) omits parent-directory `sync_all()` on Unix before `discard::file` / `discard::dir`, risking data loss (`01-10`, `lead-4`). Confidence likely: needs a file system that commits the deletion before the rename                                     | [chunks/01.md](chunks/01.md) |
