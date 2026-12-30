# Implementation references

- [WinFsp project](https://github.com/winfsp/winfsp) and [tutorial](https://winfsp.dev/doc/WinFsp-Tutorial/) for runtime, samples and callback lifecycle. Review GPLv3 terms, the open-source exception and commercial licensing before proprietary distribution. Check the binding license separately.
- [Rust FileSystemContext](https://docs.rs/winfsp/latest/winfsp/filesystem/trait.FileSystemContext.html) for required methods and write flags. The documentation reviewed showed 0.13.3+winfsp-2.1. Pin a tested binding, SDK and installed runtime combination after the mount spike.
- [Zstd bulk API](https://docs.rs/zstd/latest/zstd/bulk/index.html) for independent frames and reusable contexts. Verify decoder limits in the selected version.
- [SQLite WAL](https://sqlite.org/wal.html), [atomic commit](https://sqlite.org/atomiccommit.html) and [PRAGMA reference](https://sqlite.org/pragma.html) for recovery, synchronization and checkpoint behavior. Check the actual SQLite runtime version in CI and record it with test results.
- [rusqlite](https://docs.rs/rusqlite/), [BLAKE3](https://docs.rs/blake3/) and [Windows bindings](https://github.com/microsoft/windows-rs) are candidate implementation dependencies. Confirm feature flags, supported versions and licenses in milestone 0.
