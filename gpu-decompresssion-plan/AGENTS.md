# Coding handoff

Read the repository's instructions and this plan. Work on the current sparse volume implementation. Preserve unrelated edits, naming conventions, existing CLI and supported volumes. Never initialize over an existing path. Do not add other codecs. Never require DirectStorage, D3D12, a GPU driver or a shader compiler for CPU startup.

1. Produce a repository map with file paths and symbols for each responsibility in milestone 0. Mark missing guarantees and write reproducing tests before changes.
2. Implement in dependency order. Each change includes tests, a rollback switch where appropriate and a short evidence entry with commit, build flags, commands, host details and result. Mark unavailable Windows or hardware tests pending.
3. Run the existing checks plus cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings and cargo test --workspace with the project's pinned toolchain. Add separate builds for CPU-only, DirectStorage, compute and both. Ensure the CPU binary launches on a host without GPU runtime DLLs.
4. Use bounded queues and owned buffers. Never allow a panic through FFI. Do not retain borrowed WinFsp memory past callback lifetime. Keep unsafe Windows bindings isolated and document lifetime, thread and alignment requirements.
5. Run locally on the Windows host only. Restrict fault injection to harness-owned paths and child processes. No reboot, power cycling, driver reset, disk filling, volume formatting or global configuration changes. Stop and preserve the first failing seed. No optimization justifies silent data loss.
6. End each milestone with measured evidence and remaining risks. Never claim GPU execution based solely on successful API calls. If acceleration misses the end-to-end gate, retain CPU as default and report why.
