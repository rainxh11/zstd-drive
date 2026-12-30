use super::*;
#[derive(Serialize, Debug)]
pub struct Report {
    pub nodes: u64,
    pub chunks: u64,
    pub logical: u64,
    pub orphans: u64,
    pub full: bool,
}
impl Store {
    pub fn check(&self, full: bool) -> Result<Report> {
        self.check_progress(full, |_| {})
    }
    pub(crate) fn check_progress(&self, full: bool, mut done: impl FnMut(usize)) -> Result<Report> {
        let db = &self.db;
        let mut logical = 0u64;
        let mut orphans = 0;
        let bad = || Corrupt("invalid namespace".into());
        if !db
            .nodes
            .get(&ROOT)
            .is_some_and(|n| n.dir && !n.orphan && n.link.is_none())
        {
            return Err(bad());
        }
        let mut seen = std::collections::HashSet::from([ROOT]);
        for n in db.nodes.values() {
            if db.windows(n.id).is_some_and(|m| m.symlink.is_some())
                && (n.id == ROOT
                    || n.eof != 0
                    || db
                        .entries
                        .range((n.id, Vec::new())..)
                        .next()
                        .is_some_and(|((p, _), _)| *p == n.id))
            {
                return Err(bad());
            }
            if n.id.0 <= 0
                || n.id.0 > db.last
                || n.generation == 0
                || (n.attrs & 16 != 0) != n.dir
                || (n.dir && n.eof != 0)
                || n.times.iter().any(|&t| t > i64::MAX as u64)
            {
                return Err(bad());
            }
            logical = logical
                .checked_add(n.eof)
                .filter(|&s| s <= self.volume.quota)
                .ok_or_else(bad)?;
            if n.orphan {
                if n.link.is_some() {
                    return Err(bad());
                }
                orphans += 1;
                continue;
            }
            let mut current = n;
            let mut chain = vec![];
            while !seen.contains(&current.id) {
                if chain.len() >= db.nodes.len() {
                    return Err(bad());
                }
                chain.push(current.id);
                let (p, name) = current.link.as_ref().ok_or_else(bad)?;
                if db.entries.get(&(*p, names::key(name))) != Some(&current.id) {
                    return Err(bad());
                }
                current = db
                    .nodes
                    .get(p)
                    .filter(|p| p.dir && !p.orphan)
                    .ok_or_else(bad)?;
            }
            seen.extend(chain);
        }
        if db.entries.len() + orphans + 1 != db.nodes.len() {
            return Err(bad());
        }
        let size = self.volume.chunk as u64;
        for (index, (&(id, i), b)) in db.chunks.iter().enumerate() {
            let n = db.nodes.get(&id).ok_or_else(bad)?;
            if i >= n.eof.div_ceil(size)
                || b.extent.len as u64 > size
                || !matches!(b.codec, 0 | 1)
                || (b.codec == 0 && b.extent.len as u64 != size)
            {
                return Err(Damage(id.0, i));
            }
            if full {
                let data = db.load(&self.volume, id, i)?;
                let used = (n.eof - i * size).min(size) as usize;
                if data[used..].iter().any(|&x| x != 0) || data.iter().all(|&x| x == 0) {
                    return Err(Damage(id.0, i));
                }
                done(index + 1);
            }
        }
        Ok(Report {
            nodes: db.nodes.len() as u64,
            chunks: db.chunks.len() as u64,
            logical,
            orphans: orphans as u64,
            full,
        })
    }
}
