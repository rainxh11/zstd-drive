# Implementation instructions

Start with 01-roadmap.md. Implement one numbered milestone at a time. Keep a results ledger with commit, OS, SDK/runtime, Cargo.lock hash, commands, seeds, failures and artifacts. Mark unrun Windows checks pending. Run all tests directly on the Windows 11 host. Read 07-host-scratch.md first. No virtualization, host reset, intentional host storage exhaustion or global environment changes. Use only disposable test directories and copies. Isolate the daily scratch volume from destructive test fixtures. Require identical correctness gates for scratch and persistent workloads. Never reformat the host drive or modify ntfs.sys.

- Stable Rust, x86_64-pc-windows-msvc for integration. Keep the core independent of WinFsp and Windows link libraries. Commit Cargo.lock. Isolate unsafe code at platform boundaries with safety comments.
- Separate format changes from optimization. Preserve golden volume fixtures and require explicit migration for incompatible formats. Refuse unknown versions.
- Run cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings and cargo test --workspace on Windows. Run core tests on every platform. Record a reproduction for every regression.
- Do not silently drop data, ACLs or unsupported streams during migration. Never return success for an unimplemented mutation. No telemetry or file contents in logs.
- Stop performance tuning on a data mismatch, hang, stale read, leaked access or lost flush. Reduce to a deterministic failing test and fix first.
