Guest lifecycle and interaction
===============================

Problem switching
-----------------

Selections are serialized and carry a generation check. Flush the editor, disable editing and input, select Instructions. Force halt only when changing problem types. Capture and save the outgoing official student revision before replacing files. A failed outgoing save leaves the outgoing workspace available for retry. Superseded selections do not replace the visible problem.

Same-type selections reuse the runtime and preserve power, terminal state, and disk overlays while clearing/rebuilding 9p from the incoming canonical system and current student maps. Type changes cold-reset and discard disk overlays; different images destroy the old runtime and prepare new VM-owned shares. Select Instructions after replacement. A halted VM remains ready without booting; missing instructions select VM and trigger boot. Step advancement uses the same type-dependent preparation. Problems without a configured image use a synchronous exam file adapter.


VM boot and reboot
------------------

The official file maps and revision state are defined in [VM workspace and editing](vm-workspace.md). Selecting the VM tab boots a ready VM. Selecting the tab while the VM is loading, stopping, or running leaves the active VM intact. A repeated Reboot VM click during shutdown provides forced recovery. Selecting either terminal tab focuses that terminal. VM input, boot, and reboot explicitly flush the editor into the local filesystem before proceeding; they do not wait for TA persistence.

First selection loads the release-versioned riscbox adapter and matching WASM. The VM session prepares the configured HTTP-backed disk and named `workspace` share without booting. Same-type selections retain disk writes; type changes discard them. The guest terminal is connected through its virtio console.

Terminal input is UTF-8 encoded and copied into a queue. Each browser task offers at most 1024 bytes through `consoleInput` and retains bytes that the guest FIFO did not accept. Reset and teardown clear queued input and invalidate input waiting for editor writes. Console output is passed to xterm. Changes to its row or column count call `consoleResize`. The VM cursor blinks; grade output hides its cursor. Reset clears the screen, scrollback, and selection by replacing the parser and renderer, which retires queued old output. Orderly reboot also replaces the parser and renderer, clearing terminal history, selection, and modes before new boot output.

Reboot VM flushes the editor and requests orderly guest reboot. The button stays enabled and changes its label to Reset VM while terminal input is blocked. Boot VM, Reboot VM, and Reset VM use the same fixed width. Editing, saves, and 9p synchronization continue. Clicking again before a runtime halt/restart notification invokes forced reset without flushing editor text. After that notification, clicks resume normal Boot/Reboot behavior. A halted VM boots its retained state.

Second-click reset is emergency recovery: force halt outside the selection queue, retire stalled selections and pending input, cold-reset the machine, discard all disk overlays, clear 9p, rebuild it from current official maps, and boot it. It preserves the dirty editor buffer and submission state. It does not flush editor text, restore originals, or send a Reset/save RPC. There is no separate Reset VM button. Boot/Reboot is disabled while loading/resetting. CodeGrinder's file Reset is independent.

The image lookup maps `riscv` to the RISC-V image and `cinout` to the C image. `cunittest` has no configured image. Problems without a configured image do not show the VM tab.

Guest tools see the workspace at `/home/student`. VM images and their matching runtime are supplied by the [VM publication workflow](vm-images.md).
