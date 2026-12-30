# ZstdDrive | Adaptive compression and optional GPU reads

Implementation plan for an existing Rust / WinFsp filesystem on Windows 11 x64. Retain the custom sparse .zdrive container. No SQLite, second payload store, kernel modifications or virtual machine. All benchmarks run on the host with disposable fixtures. Users may discard scratch contents, but the filesystem must preserve acknowledged data and report errors correctly.

## Decisions

- Zstd is the sole codec. Raw and Zero describe bytes and holes. Every new compressed chunk contains one standalone dictionary-free frame.
- Foreground default +1. Ordinary idle recompression +3. Optional deep idle +5 is disabled initially. Explicit normal-density writes use +3.
- A CPU-only build must mount, read, write, verify, repair using existing recovery tools and export every supported volume. GPU dependencies load only on request. No backend identifier is needed on disk.
- DirectStorage 1.4 and an independent DirectX 12 compute path are experiments. The endpoint is verified bytes in a WinFsp system-memory buffer. No speedup is assumed.
- The actual repository and disk specification were unavailable when preparing this plan. Proposed API names, policy thresholds and memory budgets are starting points. Map them to the actual implementation in milestone 0 before editing the format.

## Architecture

~~~mermaid
flowchart TD
  W[WinFsp] --> F[Rust filesystem]
  F -->|write| A[Adaptive policy]
  A --> E[CPU Zstd or Raw or Zero]
  E --> P[Atomic publication]
  P --> V[Sparse .zdrive]
  F -->|read| C[Generation keyed RAM cache]
  C -->|miss| S[Pin extent and select backend]
  V --> S
  S --> B[CPU decode or direct copy]
  S --> D[DirectStorage 1.4]
  S --> X[D3D12 compute]
  D --> R[GPU readback]
  X --> R
  R --> I[Validate bytes and generation]
  B --> I
  I --> C
  C -->|verified bytes| W
~~~

## Start here

Give AGENTS.md and 01-delivery.md to the coding agent. Follow 02-format.md and 03-policy.md for CPU work, 04-gpu.md for acceleration and 05-validation.md for acceptance. See 06-sources.md for API verification. defaults.toml is an example configuration. cases.csv is the initial test backlog. results.csv is an empty measurement template. No implementation or fabricated measurements are included.
