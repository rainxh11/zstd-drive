# Pinned driver inventory

Table from `rust-anything map target/upstream/src/sys --crates winfsp/rust`. These are scanner assessments of the C inputs. The tool has no WDK callback bridge and reports zero fully migrated units. The scanner's `keep` suggestion for meta.c is incompatible with the all-Rust requirement. See [coverage](MAP.md) for the Rust code and remaining work.

| Unit | Status | Lines | Exports | Readiness |
| --- | --- | ---: | ---: | ---: |
| `lockctl.c` | caution | 88 | 2 | 85 |
| `close.c` | caution | 86 | 2 | 81 |
| `sxs.c` | caution | 41 | 3 | 80 |
| `trace.c` | ready | 102 | 0 | 72 |
| `devtimer.c` | caution | 77 | 5 | 74 |
| `name.c` | caution | 186 | 5 | 66 |
| `statistics.c` | caution | 56 | 3 | 77 |
| `shutdown.c` | caution | 13 | 1 | 94 |
| `cleanup.c` | caution | 190 | 2 | 74 |
| `flush.c` | caution | 128 | 2 | 70 |
| `fsext.c` | caution | 121 | 3 | 66 |
| `wq.c` | caution | 128 | 2 | 71 |
| `debug.c` | caution | 300 | 6 | 69 |
| `devctl.c` | caution | 272 | 3 | 67 |
| `mountdev.c` | caution | 155 | 5 | 69 |
| `psbuffer.c` | caution | 223 | 5 | 56 |
| `callbacks.c` | caution | 236 | 12 | 66 |
| `security.c` | caution | 263 | 4 | 62 |
| `silo.c` | caution | 307 | 8 | 60 |
| `meta.c` | keep | 225 | 7 | 52 |
| `iop.c` | caution | 302 | 13 | 55 |
| `mup.c` | caution | 310 | 4 | 55 |
| `ea.c` | caution | 540 | 4 | 49 |
| `read.c` | caution | 526 | 4 | 52 |
| `write.c` | caution | 591 | 4 | 51 |
| `volinfo.c` | caution | 429 | 4 | 46 |
| `ioq.c` | caution | 512 | 15 | 33 |
| `fsctl.c` | caution | 627 | 2 | 46 |
| `device.c` | caution | 686 | 20 | 41 |
| `driver.c` | caution | 430 | 3 | 25 |
| `dirctl.c` | caution | 826 | 3 | 30 |
| `util.c` | caution | 1302 | 45 | 18 |
| `volume.c` | caution | 1252 | 13 | 19 |
| `create.c` | caution | 1330 | 3 | 15 |
| `file.c` | caution | 2065 | 57 | 0 |
| `fileinfo.c` | caution | 1926 | 9 | 0 |
