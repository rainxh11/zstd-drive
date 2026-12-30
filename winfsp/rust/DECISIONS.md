# Driver decisions

## ADR-001 — All-Rust kernel image

Accepted 2026-12-30. Keep the x64 kernel crate separate from the application. Use the WDK's Windows ABI and keep the stock user-mode WinFsp library compatible. No C object files from WinFsp and no embedded fallback. The reference compiler and tests run separately. The first VM run requires a complete driver.

## ADR-002 — Preserve the VHDX change

Accepted 2026-12-30. The source of truth is WinFsp v2.2 ada6de157df4fa99f5a866b6ac7af66918d6d838 plus [the local patch](../winfsp-2.2-transfer.patch), equivalent to local commit 93fc2de704c286e26fec65e571a521d780bb7bea. Fresh read and write IRPs clear slot 2 before inheriting locks. Queued retries retain the current state.

## ADR-003 — Verification

Use x64 MSVC user-mode reference programs for code that only touches local data. Keep the reference outside Cargo. MSVC kernel macros, Windows exception semantics and OS callbacks require separate checks. Keep guest VHDX runs and host builds separate. Keep production volumes and Docker out of the tests.
