# 1 · Host control and recovery of a running session

[Roadmap](README.md) · [Desktop and tray](02-desktop-and-tray.md) · [Acceptance](03-acceptance.md)

## Reuse the current host

The [host](../crates/zd-windows/src/adapter.rs) creates its pipe before mounting, starts WinFsp, captures the drive mapping and then serves requests. A process ID, pipe name, visible letter or line on stdout alone cannot establish readiness. The [Windows client](../crates/zd-platform/src/win.rs) already checks the pipe server process during unmount, waits up to 15 seconds after `draining`, checks the exit code and verifies that the drive is free. Preserve those checks.

Add `crates/zd-control` for the controller state machine, typed command results and a testable host interface. Put OS-specific pipe, process and mapping operations behind safe functions in `zd-platform`. Keep GPUI, WinFsp and SQLite out of the state machine. Use fake processes, a fake clock and scripted replies for deterministic tests.

## Proposed managed launch

1. Resolve packaged executables relative to the GUI executable. Pass native path arguments directly without a shell, elevation or PATH lookup. Check the selected letter, local backing path and runtime. Preserve offline tools if the runtime is missing.
2. Obtain the expected volume UUID from successful create or offline inspect. Generate a fresh random **mount ID** per launch. A copied container can share a UUID. A second mount of the original file also has the same UUID.
3. Before spawning, atomically persist a pending session record in a private per-user, per-Windows-session location. Include schema version, path, UUID, drive, mount ID and the expected sibling host location. If persistence fails, report it before launch. Keep appearance preferences separate.
4. Add an explicit host command, proposed as `zd-windows.exe mount-managed <path> <drive> --expect-uuid <uuid> --mount-id <id>`. Require every field. Retain the original `mount` invocation for the CLI. In [the engine](../crates/zd-core/src/lib.rs), check the expected UUID on the locked store before entering `Engine::start`. A swapped file must fail before it is marked dirty or exposed. Preserve the owner check and full check after an unclean close.
5. Launch without a visible console or parent-exit termination policy. Retain a waitable process handle. Update the record with PID and creation time. Do not make host lifetime depend on GUI-owned output pipes. Keep diagnostics bounded and tolerate disconnected readers. Never parse the English mount banner for state.
6. Wait asynchronously for verified stats or process exit. Retry transient startup failures with bounded backoff. On a slow full check, show **Still waiting for host** and allow a refresh. A deadline changes the display to unconfirmed and leaves the process supervised. Never start a second host to resolve uncertainty.

## Live control contract

Extend the existing SID-and-letter pipe additively. Keep the existing local ACL, remote-client rejection, CLI messages and size limits. The mount ID distinguishes sessions and conveys no additional permissions.

| Request | Proposed behavior |
|---|---|
| `stats` | Keep existing fields. Add a managed protocol version, mount ID, drive and current result of the host's `SessionDrive::matches()` for managed launches. Require matching UUID, drive, mount ID, pipe server PID, reported PID, original live process and mapping. Reject incompatible versions and incomplete identity. |
| `stop-managed <uuid> <mount-id>` | Check the connected server against the bound process **before writing**. Validate both IDs and the still-current mapping inside the host before using the existing busy and drain logic. An ordinary CLI host must reject this command. No GUI fallback to unqualified stop. |
| Stop response | Map busy, changed mapping, wrong identity, host error and draining to distinct outcomes. Keep the current CLI's response format intact. Only a confirmed clean exit completes shutdown. |

Serialize control traffic because the pipe accepts one client at a time. Coalesce refreshes and let foreground commands take priority. Start with a two-second poll while the dashboard is visible, refresh when the menu opens and monitor process exit even when hidden. Use bounded, cancellable pipe I/O on a worker. The existing one-second wait for pipe availability does not bound a subsequent read. Do not accumulate blocked tasks or retry a stop after an ambiguous response.

## One lifecycle for both windows

Keep the selected offline volume, owned session and pending job distinct. Tag each request with its operation ID and session generation. Ignore outdated completions, including stats received after a stop began. Track last verified sample time, health, writable space, pending exit and last error separately.

| State or event | Controller action |
|---|---|
| Empty or offline | Allow select, create and recovery. Mount requires a verified selection, free letter and no owned or unresolved session. |
| Starting | Disable duplicate operations. Publish Mounted only on a verified reply. On early failure retain the selection and show the cause. Never choose a replacement letter silently. |
| Mounted | Recheck the binding immediately before opening the drive root or stopping. A latched error prioritizes diagnostics and controlled stop. A zero write budget still permits Open and Unmount. |
| Stop requested | Confirm the specific filename and letter. Suspend polls and send one bound stop. The host decides whether open handles block shutdown. |
| Busy | Keep the session, cancel any pending exit and offer **Retry** after the user closes files. Allow the host's existing Explorer watch handling to run. |
| Draining | Keep the icon visible. Wait for the original process to exit successfully and the mapping to clear. Never treat a pipe disconnect as a successful stop. |
| Stale, mismatched or timed out | Mark data stale with its timestamp, disable drive actions and offer **Refresh status** and **View details**. Continue observing the exact process. A reused letter never becomes a new target. |
| Confirmed clean stop | Clear the session record, return to offline summary or complete the requested exit. If the letter was reassigned, report the mapping change separately and never act on its new owner. |
| Unexpected or failed exit | Surface the exit result, preserve the backing directory and sidecars, and clear any pending exit. Once closure is established, offer offline verification. Never infer a successful flush from a missing process. |

## Restart and ownership

Use a per-user, per-session single-instance guard. A second launch activates the first window. On GUI restart, read only its own session record. Reopen a process handle and check Windows session, executable, creation time and PID when recorded, plus the live pipe and managed identity. If the controller died between spawn and PID persistence, reconcile the pending record using the unique mount ID and verified server process. Rebind only after all available evidence agrees.

For an absent or damaged record, never adopt a drive by letter, enumerate volumes or automatically mount a file. Explain how to inspect the known drive with the existing CLI. If an old process is gone, distinguish an unverified previous exit from a clean one. Before offering recovery on the original path require the offline tool to acquire its normal exclusive lock. A busy lock keeps recovery blocked. Discarding an obsolete controller record must never remove a container, stop a replacement host or imply a clean shutdown.

During Windows sign-out, attempt the same controlled stop within the available time. Preserve unresolved state for the next launch. Never force-close handles or kill a host to make the UI exit.
