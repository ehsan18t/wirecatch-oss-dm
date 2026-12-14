# Test coverage gaps, December 2026

Source review at [fb97a2f3](https://github.com/ehsan18t/wirecatch-oss-dm/commit/fb97a2f3b8d28b37da08f27554e071767ce7e492). These are missing checks, not known failures. Start with cases that could waste a transfer or leave a speed limit in effect. Reuse the fixtures below rather than adding another end-to-end suite.

## First: transfer results and live limits

### Resume a paused file after moving it and restarting

The [engine pause test](../../../../crates/engine/tests/download.rs#L562) resumes in place. The [running move test](../../../../crates/core/tests/manager/lifecycle.rs#L806) checks progress and final bytes. The [restart test](../../../../crates/core/tests/manager/restart.rs#L95) checks which ranges the engine requests, but the path stays the same. A moved download could finish correctly yet fetch the saved bytes again.

**Check:** Use [`pause_report`](../../../../crates/core/tests/manager/relocate.rs#L10) on a local ranged download. Record the nonempty saved ranges, [move the paused file](../../../../crates/core/src/manager/relocate.rs#L35), then restart. Expect it to stay paused at the new path. Resume against the unchanged file. Check the initial probe sends no body as in the restart test, then use [`asked_again`](../../../../crates/test-support/src/resume.rs#L84) to verify no overlap. Compare the finished file with the server data.

### Apply a global speed change to an existing download

[`limit_changes_apply_to_running_downloads`](../../../../crates/core/tests/manager/limits.rs#L207) lifts a **queue** limit. The [manager policy test](../../../../crates/core/src/manager/tests.rs#L785) checks the initial limiters. Neither would catch Settings showing Unlimited while an existing transfer still runs under the old global cap.

**Check:** In the policy test, set an independent queue cap, keep the limiters from one policy, release the manager lock, then [change the global limit](../../../../crates/core/src/manager/preferences.rs#L393) to a finite rate and clear it. Read both original handles after each edit. The global rate must follow both changes and the queue rate must stay unchanged. No clock or extra download is needed.

### Distinguish a handled CLI error from an abnormal exit

The [file check](../../../../crates/test-support/src/faults.rs#L786) treats every exit other than success as a refusal if no final file exists. A crash could therefore pass the [short response test](../../../../crates/cli/tests/fault_sizes.rs#L49) even though the [command](../../../../crates/cli/src/main.rs#L124) should report an ordinary download error.

**Check:** In the [existing run](../../../../crates/cli/tests/fault_sizes.rs#L13), require the ordinary failure status (1 on Windows and Linux) alongside the absent file for expected refusals. Do not apply that expectation to deliberate interruptions. No extra process is needed.

## Next: form edits and recovery

### Enter a fractional speed in the browser popup

The [popup test](../../../../extension/tests/popup.test.ts#L300) reads 1.5 MB/s and turns the limit off. The [protocol test](../../../../crates/core/tests/manager/protocol.rs#L653) starts with bytes per second. Neither catches the [input](../../../../extension/src/ui/popup/options/NumberOption.svelte#L23) sending the displayed number as bytes.

**Check:** Before switching off, enter 2.5 and press Enter. Expect one `global_speed_limit` edit for 2,621,440 bytes/s using the [sample's scale](../../../../packages/protocol/src/options.sample.json#L344).

### Keep subtitle selections through a redraw and an import

The [download form](../../../../crates/desktop/src/download_windows/media_form.rs#L946) tests filtered track selection. [Settings](../../../../crates/desktop/src/main_window/settings/media.rs#L662) saves language codes immediately and also accepts replacements from imported settings. A redraw could undo a pick or a later edit could drop an imported code.

**Check:** In the video picker, add French to English. Redraw before acknowledging the save and check both remain selected. Then supply saved settings with a valid code absent from the built-in list. Check it appears, no extra save fires, and adding another language preserves that code without editing audio defaults.

### Keep link recovery usable under a wrapped error

If a long error pushes the buttons off screen, a user cannot submit a replacement link by clicking. The [Refresh window test](../../../../crates/desktop/src/main_window/refresh_window.rs#L460) checks opening and replacement, not whether the actions remain reachable.

**Check:** Open Paste a link in the normal window bounds, show a multiline error and verify the input, Back and Use link stay inside the window. Tab to Back and press Enter to return to the waiting view.

## Native Windows check: tray placement and dismissal

[D301](../../../DECISIONS.md#d301-windows-tray-flyouts-keep-the-main-menu-visible) describes the expected interaction. The [tray tests](../../../../crates/desktop/src/tray/popup.rs#L724) supply icon coordinates. The [region test](../../../../crates/desktop/src/tray/popup/region.rs#L169) checks a shape, but [GPUI test windows have no native handle](../../../../crates/desktop/src/tray/popup/region.rs#L72). A real menu could open on the wrong display or intercept clicks outside its panels.

**Check manually:** Use two displays at 100% and 150% scaling. With each as the primary display in turn, right-click the icon on the taskbar and in Explorer's overflow panel. Check the root opens by the icon, the Speed limit panel opens beside its row and the pointer can cross to it. Escape should close the flyout, then the root. Reopen and click outside: the other window should receive the click and the menu should close.
