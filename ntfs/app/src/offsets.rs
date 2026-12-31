//! Buffered, queue depth one. Keep setup, packing, and comparisons out of each timer.
use crate::storage;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::Path,
    time::Instant,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_RANDOM_ACCESS,
};

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Access {
    pub first_us: f64,
    pub scatter_us: f64,
    pub hot_us: f64,
    pub write_us: f64,
    pub kept_tag: bool,
}

fn tagged(path: &Path) -> Result<bool> {
    Ok(fs::symlink_metadata(path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}
fn elapsed(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e6
}
const PAGE: usize = 4096;

fn measure(
    path: &Path,
    expected: &[u8],
    nt: &Path,
    workers: &rayon::ThreadPool,
    compressed: bool,
) -> Result<Access> {
    let mut input = File::create_new(path)?;
    input.write_all(expected)?;
    input.sync_all()?;
    drop(input);
    let pack = || -> Result<()> {
        storage::pack(path, nt, workers)?.context("Offset fixture did not compress")?;
        ensure!(tagged(path)?);
        Ok(())
    };
    if compressed {
        pack()?;
    }
    let mut buf = [0u8; PAGE];
    let first = expected.len() - 2 * PAGE;
    let start = Instant::now();
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_RANDOM_ACCESS)
        .open(path)?;
    let n = f.seek_read(&mut buf, first as u64)?;
    let first_us = elapsed(start);
    ensure!(
        n == PAGE && buf == expected[first..first + PAGE],
        "First read mismatch"
    );
    let timed = |offsets: Vec<usize>| -> Result<f64> {
        let mut data = vec![0; offsets.len() * PAGE];
        let start = Instant::now();
        for (&p, out) in offsets.iter().zip(data.as_chunks_mut::<PAGE>().0) {
            ensure!(f.seek_read(out, p as u64)? == PAGE, "Short offset read");
        }
        let us = elapsed(start) / offsets.len() as f64;
        for (&p, out) in offsets.iter().zip(data.as_chunks::<PAGE>().0) {
            ensure!(out == &expected[p..p + PAGE], "Offset mismatch at {p}");
        }
        Ok(us)
    };
    let hot_us = timed(
        (0..256)
            .map(|i| expected.len() - PAGE * (1 + (i * 7) % 16))
            .collect(),
    )?;
    let scatter_us = timed(
        (0..64)
            .map(|i| ((i * 37) % 64) * (expected.len() / 64) + PAGE)
            .collect(),
    )?;
    for p in [
        0,
        1,
        65535,
        262143,
        1048573,
        expected.len() - 7,
        expected.len(),
        expected.len() + 1,
    ] {
        f.seek(SeekFrom::Start(p as u64))?;
        let n = f.read(&mut buf)?;
        ensure!(
            n == PAGE.min(expected.len().saturating_sub(p))
                && buf[..n] == expected[p.min(expected.len())..(p + n).min(expected.len())],
            "Boundary mismatch at {p}"
        );
        ensure!(
            f.stream_position()? == (p + n) as u64,
            "Wrong file position after offset {p}"
        );
    }
    drop(f);
    let kept_tag = tagged(path)?;
    if compressed && !kept_tag {
        pack()?;
    }
    let patch = [0x79; PAGE];
    let at = 1048576 - 13;
    let start = Instant::now();
    let w = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_RANDOM_ACCESS)
        .open(path)?;
    ensure!(w.seek_write(&patch, at as u64)? == PAGE);
    w.sync_all()?;
    let write_us = elapsed(start);
    for p in [0, 2 * 1048576 - 1, expected.len() - PAGE] {
        ensure!(w.seek_write(&patch, p as u64)? == PAGE);
    }
    w.sync_all()?;
    drop(w);
    let mut check = expected.to_vec();
    for p in [at, 0, 2 * 1048576 - 1, expected.len() - PAGE] {
        check[p..p + PAGE].copy_from_slice(&patch);
    }
    ensure!(
        fs::read(path)? == check,
        "Random writes changed unrelated bytes"
    );
    fs::remove_file(path)?;
    Ok(Access {
        first_us,
        scatter_us,
        hot_us,
        write_us,
        kept_tag,
    })
}

pub fn compare(
    dir: &Path,
    expected: &[u8],
    nt: &Path,
    workers: &rayon::ThreadPool,
) -> Result<[Access; 2]> {
    const N: usize = 5;
    let mut samples: [Vec<Access>; 2] = Default::default();
    for i in 0..N {
        for j in [i % 2, 1 - i % 2] {
            let path = dir.join(format!("offsets-{i}-{j}.bin"));
            samples[j].push(measure(&path, expected, nt, workers, j != 0)?);
        }
    }
    Ok(samples.map(|rows| {
        let rows: [Access; N] = std::array::from_fn(|i| rows[i]);
        let median = |mut a: [f64; N]| {
            a.sort_by(f64::total_cmp);
            a[N / 2]
        };
        Access {
            first_us: median(rows.map(|r| r.first_us)),
            scatter_us: median(rows.map(|r| r.scatter_us)),
            hot_us: median(rows.map(|r| r.hot_us)),
            write_us: median(rows.map(|r| r.write_us)),
            kept_tag: rows.iter().all(|r| r.kept_tag),
        }
    }))
}
