use super::*;
use serde_json::Value;
use std::{os::windows::fs::OpenOptionsExt, time::Instant};
use z::gpu::{Backend, Verified, Worker};
use zd_platform as os;
pub fn drives() -> Vec<Value> {
    ('A'..='Z')
        .filter_map(|l| {
            let disk = os::physical_disk(l).ok()?;
            let (free, usable) = z::space(Path::new(&format!(r"{l}:\"))).ok()?;
            Some(json!({"drive":format!("{l}:"),"disk":disk,"free":free,"usable":usable}))
        })
        .collect()
}
fn random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
fn corpus(seed: &mut u64, size: usize) -> Vec<u8> {
    let mut b = vec![0; size];
    for chunk in b.chunks_mut(65536) {
        let n = (random(seed) as usize % 24000 + 2000).min(chunk.len());
        for x in chunk[..n].chunks_mut(8) {
            x.copy_from_slice(&random(seed).to_le_bytes()[..x.len()]);
        }
        for i in n..chunk.len() {
            chunk[i] = chunk[i % n];
        }
    }
    b
}
fn frames(s: &z::Store, id: z::NodeId, first: u64, n: usize) -> Result<Vec<z::Frame>> {
    (first..first + n as u64)
        .map(|i| {
            s.db.frame(&s.volume, id, i)?
                .context("missing benchmark chunk")
        })
        .collect()
}
fn cpu(
    v: &z::Volume,
    id: z::NodeId,
    first: u64,
    src: &[&z::Frame],
    expected: &[Verified],
    workers: usize,
) -> Result<()> {
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = vec![];
        let step = src.len().div_ceil(workers);
        for (k, b) in src.chunks(step).enumerate() {
            let run = move || -> Result<()> {
                for (i, f) in b.iter().enumerate() {
                    let j = k * step + i;
                    ensure!(
                        f.decode(v, id, first + j as u64)?[..] == expected[j].1[..],
                        "CPU mismatch"
                    );
                }
                Ok(())
            };
            if k == 0 && workers == 1 {
                run()?;
            } else {
                jobs.push(scope.spawn(run));
            }
        }
        for j in jobs {
            j.join()
                .map_err(|_| anyhow::anyhow!("decoder worker stopped"))??;
        }
        Ok(())
    })
}
struct Trial {
    name: &'static str,
    device: Option<Worker>,
    error: Option<String>,
    samples: Vec<u64>,
    decode: u64,
    readback: u64,
}
impl Trial {
    fn new(name: &'static str, backend: Option<(Backend, Option<&Path>)>) -> Self {
        let mut error = None;
        let device = backend.and_then(|(b, path)| {
            Worker::open(b, path)
                .map_err(|e| error = Some(e.to_string()))
                .ok()
        });
        Self {
            name,
            device,
            error,
            samples: vec![],
            decode: 0,
            readback: 0,
        }
    }
    fn result(&mut self, bytes: usize) -> Value {
        self.samples.sort_unstable();
        let n = self.samples.len();
        let mid = self.samples.get(n / 2).copied().unwrap_or(0);
        let mib = bytes as f64 / 1048576.;
        json!({"name":self.name,"error":self.error,"device":self.device.as_ref().map(|d|&d.device),
 "mib_s":(mid>0 && self.error.is_none()).then(||mib*1e6/mid as f64),
 "p50_us":mid,"p95_us":self.samples.get((n*95).div_ceil(100).saturating_sub(1)),
 "p99_us":self.samples.get((n*99).div_ceil(100).saturating_sub(1)),"samples_us":self.samples,
 "decode_us":self.decode/n.max(1) as u64,"readback_us":self.readback/n.max(1) as u64})
    }
}
// Run the same data through the real write path. Exclude setup and verification
// from the timer. Each pass overwrites the same range so disk use stays bounded.
fn write_sweep(path: &Path, owner: &[u8]) -> Result<Vec<Value>> {
    let v = z::Store::format(path, owner, 64 << 20, 65536, 3)?;
    let mut engine = z::Engine::mount_checked(path, owner, &v.uuid.to_string())?;
    let id = engine.create(r"\write.bin", false, 0)?;
    let input = corpus(&mut 231, 16 << 20);
    let mut output = vec![0; 1 << 20];
    let mut rows = Vec::new();
    for threads in [1, 2, 4, 6, 8, 12] {
        engine.policy.set_threads(threads)?;
        let mut samples = Vec::new();
        let mut encode = Vec::new();
        for pass in 0..6 {
            let before = engine.policy.stats()?.batch_encode_ns;
            let start = Instant::now();
            for (i, data) in input.chunks(output.len()).enumerate() {
                ensure!(
                    engine.write(id, Some((i << 20) as u64), data, false)? == data.len(),
                    "short benchmark write"
                );
            }
            engine.flush()?;
            let elapsed = start.elapsed().as_micros().max(1) as u64;
            for (i, data) in input.chunks(output.len()).enumerate() {
                ensure!(
                    z::read(engine.db(), &v, id, (i << 20) as u64, &mut output)? == data.len()
                        && data == output,
                    "write verification failed at {threads} threads"
                );
            }
            if pass != 0 {
                samples.push(elapsed);
                encode.push((engine.policy.stats()?.batch_encode_ns - before).max(1));
            }
        }
        samples.sort_unstable();
        encode.sort_unstable();
        rows.push(
            json!({"threads": threads, "encode_mib_s": 16e9 / encode[2] as f64, "encode_ns": encode, "mib_s": 16e6 / samples[2] as f64, "samples_us": samples}),
        );
    }
    engine.shutdown()?;
    let store = offline(path)?;
    ensure!(
        store.volume.uuid == v.uuid && store.check(true)?.logical == input.len() as u64,
        "write test volume changed"
    );
    Ok(rows)
}

pub fn run(drive: &str, qualify: bool) -> Result<()> {
    let d = os::drive(drive)?;
    let l = d.chars().next().context("letter")?;
    let disk = os::physical_disk(l)?;
    let mut parent = PathBuf::from(format!(r"{d}\"));
    if let Some(p) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        && p.starts_with(&parent)
    {
        parent = p;
    }
    let parent = os::plain_path(&parent)?;
    let chunks = if qualify { 40 * 256 } else { 256 };
    let bytes = chunks * 65536;
    z::require_space(&parent, bytes as u64 * 2 + (64 << 20))?;
    let run = uuid::Uuid::new_v4();
    let dir = parent.join(format!(".zdrive-bench-{run}"));
    ensure!(!dir.try_exists()?, "benchmark directory conflict");
    let path = os::backing(&dir.join("sample.zdrive"), true)?;
    let owner = os::owner()?;
    let v = z::Store::format(&path, &owner, 2 << 30, 65536, 1)?;
    let uuid = v.uuid.to_string();
    let mut engine = z::Engine::mount_checked(&path, &owner, &uuid)?;
    let id = engine.create(r"\corpus.bin", false, 0)?;
    let mut seed = 231;
    let mut hash = blake3::Hasher::new();
    let start = Instant::now();
    for i in 0..chunks / 16 {
        let level = if qualify {
            [-5, -3, -1, 1, 3, 5][i % 6]
        } else {
            1
        };
        engine.policy.configure(z::Options {
            fixed: Some(level),
            ..Default::default()
        })?;
        let data = corpus(&mut seed, 1 << 20);
        hash.update(&data);
        engine.write(id, None, &data, false)?;
    }
    engine.flush()?;
    engine.shutdown()?;
    let write_ms = start.elapsed().as_millis();
    // Deny writers and deletion for the full file-source test, including GPU completion.
    let lease = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)?;
    let store = offline(&path)?;
    ensure!(
        store.volume.uuid == v.uuid && store.check(true)?.logical == bytes as u64,
        "benchmark identity changed"
    );
    let allocated = os::allocated(&path)?;
    let direct = match os::direct_read(&path) {
        Ok((size, samples)) => {
            json!({"bytes":size,"mib_s":size as f64/1048576.*1e6/samples[2] as f64,"samples_us":samples})
        }
        Err(e) if e.downcast_ref::<std::io::Error>().is_some() => json!({"error":e.to_string()}),
        Err(e) => return Err(e),
    };
    let mut trials = [
        Trial::new("CPU", None),
        Trial::new("CPU · 2 workers", None),
        Trial::new(
            "DirectStorage · memory",
            Some((Backend::DirectStorage, None)),
        ),
        Trial::new(
            "DirectStorage · file",
            Some((Backend::DirectStorage, Some(&path))),
        ),
        Trial::new("D3D12 · compute", Some((Backend::Compute, None))),
        Trial::new(
            "DirectStorage · CPU control",
            Some((Backend::RuntimeCpu, None)),
        ),
    ];
    let mut actual = blake3::Hasher::new();
    let mut batches = Vec::new();
    for group in 0..chunks / 256 {
        let first = group as u64 * 256;
        let mut reference: Vec<Verified> = Vec::with_capacity(256);
        for (i, f) in frames(&store, id, first, 256)?.into_iter().enumerate() {
            ensure!(f.codec == 1, "corpus not compressible");
            let b = f.decode(&v, id, first + i as u64)?;
            actual.update(&b);
            reference.push((f, b.into()));
        }
        if qualify && group == 0 {
            for n in [1, 4, 16, 64, 256] {
                let mut samples = vec![Vec::new(); trials.len()];
                for rep in 0..6 {
                    let mut order = [0, 1, 2, 3, 4, 5];
                    for j in (1..order.len()).rev() {
                        order.swap(j, random(&mut seed) as usize % (j + 1));
                    }
                    for k in order {
                        let t = &mut trials[k];
                        if t.error.is_some() {
                            continue;
                        }
                        let now = Instant::now();
                        let src = &reference[..n];
                        if let Some(w) = t.device.as_mut() {
                            w.compare(src)
                                .with_context(|| format!("{} batch {n}, seed 231", t.name))?;
                        } else {
                            // Reuse the same owned compressed input as the memory workers.
                            let compressed = src.iter().map(|(f, _)| f).collect::<Vec<_>>();
                            cpu(&v, id, first, &compressed, src, k + 1)?;
                        }
                        if rep > 0 {
                            samples[k].push(now.elapsed().as_micros() as u64);
                        }
                    }
                }
                for (t, mut times) in trials.iter().zip(samples) {
                    if times.is_empty() {
                        continue;
                    }
                    times.sort_unstable();
                    batches.push(json!({"backend":t.name,"count":n,"samples_us":times,"decoded":n*65536,"p50_us":times[2],"p99_us":times[4]}));
                }
            }
        }
        let loops = if group == 0 { 6 } else { 1 };
        for rep in 0..loops {
            let mut order = [0, 1, 2, 3, 4, 5];
            for i in (1..order.len()).rev() {
                order.swap(i, random(&mut seed) as usize % (i + 1));
            }
            for index in order {
                let trial = &mut trials[index];
                if trial.error.is_some() {
                    continue;
                }
                let start = Instant::now();
                let mut timing = z::gpu::Times::default();
                if let Some(worker) = trial.device.as_mut() {
                    let mut batch = vec![];
                    let src = if index == 3 {
                        &reference
                    } else {
                        for (i, f) in frames(&store, id, first, 256)?.into_iter().enumerate() {
                            ensure!(f.payload == reference[i].0.payload, "source changed");
                            batch.push((f, reference[i].1.clone()));
                        }
                        &batch
                    };
                    match worker.compare(src) {
                        Ok(t) => timing = t,
                        Err(e) if e.to_string().contains("mismatch") => anyhow::bail!(
                            "{} seed 231 group {group} {e}, retained {}",
                            trial.name,
                            path.display()
                        ),
                        Err(e) => {
                            trial.error = Some(e.to_string());
                            continue;
                        }
                    }
                } else {
                    cpu(
                        &v,
                        id,
                        first,
                        &frames(&store, id, first, 256)?.iter().collect::<Vec<_>>(),
                        &reference,
                        index + 1,
                    )?;
                }
                if rep != 0 || group > 0 {
                    trial.samples.push(start.elapsed().as_micros() as u64);
                    trial.decode += timing.decode_us;
                    trial.readback += timing.readback_us;
                }
            }
        }
    }
    ensure!(
        hash.finalize() == actual.finalize(),
        "external corpus hash mismatch"
    );
    let mut profiles = vec![];
    if qualify {
        for (index, t) in trials.iter_mut().enumerate() {
            if let Some(w) = t.device.as_mut()
                && t.error.is_none()
                && index != 3
            {
                for size in [16384, 65536, 131072, 262144, 1048576, 65519] {
                    let mut fixture = vec![];
                    for level in [-5, -3, -1, 1, 3, 5] {
                        let mut data = corpus(&mut seed, size);
                        data[size / 2..].fill(level as u8);
                        let payload = zstd::bulk::compress(&data, level)?;
                        ensure!(
                            zstd::bulk::decompress(&payload, size)? == data,
                            "fixture decoder failed"
                        );
                        fixture.push((
                            z::Frame {
                                codec: 1,
                                offset: 0,
                                digest: [0; 32],
                                payload,
                            },
                            data.into(),
                        ));
                    }
                    // The unpadded odd tail is a single request. Keep every output offset DWORD aligned.
                    let result = if size % 4 == 0 {
                        w.compare(&fixture).map(|_| ())
                    } else {
                        fixture
                            .iter()
                            .try_for_each(|p| w.compare(std::slice::from_ref(p)).map(|_| ()))
                    };
                    let error = result.err().map(|e| e.to_string());
                    ensure!(
                        !error.as_ref().is_some_and(|e| e.contains("mismatch")),
                        "{} profile mismatch {size}, retained {}",
                        t.name,
                        path.display()
                    );
                    profiles.push(json!({"backend":t.name,"size":size,"error":error}));
                    if error.is_some() {
                        break;
                    }
                }
            }
        }
    }
    let rows = trials
        .iter_mut()
        .map(|t| t.result(16 << 20))
        .collect::<Vec<_>>();
    drop(trials);
    ensure!(
        os::backing(&path, false)? == path
            && path.parent() == Some(dir.as_path())
            && os::physical_disk(l)? == disk
            && store.volume.uuid.to_string() == uuid,
        "benchmark location changed"
    );
    drop(store);
    drop(lease);
    fs::remove_file(&path)?;
    let writes = write_sweep(&path, &owner)?;
    ensure!(
        os::backing(&path, false)? == path && os::physical_disk(l)? == disk,
        "benchmark location changed"
    );
    fs::remove_file(&path)?;
    fs::remove_dir(&dir)?;
    println!(
        "{}",
        json!({"writes":writes,"drive":d,"disk":disk,"uuid":uuid,"logical":bytes,"allocated":allocated,"write_ms":write_ms,"blake3":actual.finalize().to_hex().to_string(),"seed":231,"frames":chunks,"rows":rows,"profiles":profiles,"batch_sweep":batches,"direct":direct})
    );
    Ok(())
}
