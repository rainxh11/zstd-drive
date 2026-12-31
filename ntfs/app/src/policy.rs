use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const GROUPS: [(&str, &str); 6] = [
    (
        "Video",
        "mp4 mkv mov webm avi m4v mpg mpeg ts mts m2ts flv wmv 3gp ogv hevc av1",
    ),
    ("Audio", "mp3 aac flac m4a ogg opus wma alac ac3 mka amr"),
    (
        "Pictures",
        "jpg jpeg png gif webp avif heic heif jxl jp2 jxr ico dng cr2 cr3 nef arw",
    ),
    (
        "Archives",
        "zip 7z rar gz tgz bz2 xz txz zst zstd lz4 lzma cab br sz",
    ),
    (
        "Packages & documents",
        "jar war apk aab ipa nupkg msix appx epub docx xlsx pptx odt ods odp pdf woff woff2",
    ),
    (
        "Disk images & databases",
        "vhd vhdx avhd avhdx vmdk vdi qcow2 iso wim esd mdf ldf sqlite sqlite3 db wal",
    ),
];
pub fn defaults() -> String {
    GROUPS.map(|(_, s)| s).join("\n")
}
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderRules {
    // None inherits. An explicit empty list overrides even a nonempty default.
    pub include: Option<String>,
    pub exclude: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub folders: Vec<PathBuf>,
    pub threads: usize,
    pub exclude: String,
    pub include: String,
    pub rules: std::collections::BTreeMap<PathBuf, FolderRules>,
    pub cache_enabled: bool,
    pub cache_mib: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            folders: vec![],
            threads: 0,
            exclude: defaults(),
            include: String::new(),
            rules: Default::default(),
            cache_enabled: true,
            cache_mib: zd_wire::DEFAULT_CACHE_MIB,
        }
    }
}
impl Settings {
    pub fn workers(&self) -> usize {
        if self.threads == 0 {
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(32)
        } else {
            self.threads.clamp(1, 32)
        }
    }
    pub fn cache_limit(&self) -> u32 {
        if self.cache_enabled {
            self.cache_mib.clamp(1, zd_wire::MAX_CACHE_MIB)
        } else {
            0
        }
    }
    pub fn eligible(&self, root: &Path, path: &Path) -> bool {
        let rules = self.rules.get(root);
        let include = rules
            .and_then(|r| r.include.as_deref())
            .unwrap_or(&self.include);
        let exclude = rules
            .and_then(|r| r.exclude.as_deref())
            .unwrap_or(&self.exclude);
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        let matches = |list: &str, empty: bool| {
            let mut has_rule = false;
            for token in list
                .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
                .filter(|t| !t.is_empty())
            {
                has_rule = true;
                let suffix = token.trim_start_matches("*.").trim_start_matches('.');
                if !suffix.is_empty() && suffix.eq_ignore_ascii_case(ext) {
                    return true;
                }
            }
            !has_rule && empty
        };
        matches(include, true) && !matches(exclude, false)
    }
    pub fn add(&mut self, path: &Path) -> Result<()> {
        let (dos, _) = crate::storage::root(path)?;
        let new = lower(&dos);
        for entry in &self.folders {
            let current = lower(entry);
            ensure!(
                !new.starts_with(&current) && !current.starts_with(&new),
                "Folder already covered or overlaps {}",
                entry.display()
            );
        }
        self.folders.push(dos);
        Ok(())
    }
}
pub fn lower(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}
pub fn dir() -> Result<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA missing")?)
        .join(r"ZstdDrive\NTFS");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}
pub fn write(path: &Path, data: &impl Serialize) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().context("Missing parent")?)?;
    serde_json::to_writer_pretty(&mut f, data)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}
pub fn load(path: &Path) -> Result<Settings> {
    match fs::read(path) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extensions() {
        let mut p = Settings::default();
        let root = Path::new(r"R:\work");
        for name in [
            "a.Mp4", "f.tar.GZ", "x.OPUS", "v.HeIC", "v.AvIf", "x.ZST", "x.vhdx",
        ] {
            assert!(!p.eligible(root, Path::new(name)))
        }
        assert!(p.eligible(root, Path::new("notes.txt")));
        assert!(p.eligible(root, Path::new("image.jpg.txt")));
        p.exclude = ".txt, *.XML;Md".to_owned();
        assert!(!p.eligible(root, Path::new("a.txt")));
        assert!(!p.eligible(root, Path::new("a.xml")));
        assert!(p.eligible(root, Path::new("a.jpg")));
    }
    #[test]
    fn independent_overrides_inheritance_and_old_settings() {
        let mut s: Settings = serde_json::from_str(
            r#"{"folders":["R:\\one","R:\\two"],"exclude":"mp4","threads":4}"#,
        )
        .unwrap();
        assert!(s.cache_enabled);
        assert_eq!(s.cache_limit(), 512);
        let one = s.folders[0].clone();
        let two = s.folders[1].clone();
        assert!(s.eligible(&one, Path::new("README")));
        s.include = " .tXt; *.mp4 ".into();
        assert!(!s.eligible(&one, Path::new("README")));
        assert!(s.eligible(&one, Path::new("sub/report.TXT")));
        assert!(!s.eligible(&one, Path::new("movie.mp4")));
        s.rules.insert(
            one.clone(),
            FolderRules {
                include: None,
                exclude: Some(String::new()),
            },
        );
        assert!(s.eligible(&one, Path::new("movie.MP4")));
        assert!(!s.eligible(&two, Path::new("movie.MP4")));
        s.rules.insert(
            two.clone(),
            FolderRules {
                include: Some("json mp4".into()),
                exclude: None,
            },
        );
        let s: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(s.eligible(&two, Path::new("data.JSON")));
        assert!(!s.eligible(&two, Path::new("data.txt")));
        assert!(!s.eligible(&two, Path::new("movie.mp4")));
        assert!(!s.eligible(&one, Path::new("data.json")));
    }
}
