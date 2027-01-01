use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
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
/// Each scope serializes exactly one list. A missing folder entry inherits
/// the global rule, including future changes of mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    Include(String),
    Exclude(String),
}
impl Default for Rule {
    fn default() -> Self {
        Self::Exclude(defaults())
    }
}
pub fn extensions(list: &str) -> impl Iterator<Item = &str> {
    list.split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_start_matches("*.").trim_start_matches('.'))
        .filter(|s| !s.is_empty())
}
impl Rule {
    pub fn list(&self) -> &str {
        match self {
            Self::Include(s) | Self::Exclude(s) => s,
        }
    }
    #[cfg(test)]
    fn allows(&self, path: &Path) -> bool {
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        let found = extensions(self.list()).any(|suffix| suffix.eq_ignore_ascii_case(ext));
        match self {
            Self::Include(_) => found,
            Self::Exclude(_) => !found,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(from = "StoredSettings")]
pub struct Settings {
    pub folders: Vec<PathBuf>,
    pub threads: usize,
    #[serde(flatten)]
    pub rule: Rule,
    pub rules: BTreeMap<PathBuf, Rule>,
    pub cache_enabled: bool,
    pub cache_mib: u32,
}

// 0.3.0 saved both global fields and let folders inherit each separately.
// Resolve old overrides before reducing their effective policy to one list.
#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredRule {
    include: Option<String>,
    exclude: Option<String>,
}
impl StoredRule {
    fn resolve(self) -> Rule {
        match (self.include, self.exclude) {
            (None, None) => Rule::default(),
            (None, Some(exclude)) => Rule::Exclude(exclude),
            (Some(include), None) => Rule::Include(include),
            (Some(include), Some(exclude)) => {
                if include
                    .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
                    .all(str::is_empty)
                {
                    return Rule::Exclude(exclude);
                }
                let allowed = extensions(&include)
                    .filter(|inc| !extensions(&exclude).any(|exc| inc.eq_ignore_ascii_case(exc)))
                    .collect::<Vec<_>>()
                    .join(" ");
                Rule::Include(allowed)
            }
        }
    }
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredSettings {
    folders: Vec<PathBuf>,
    threads: usize,
    #[serde(flatten)]
    rule: StoredRule,
    rules: BTreeMap<PathBuf, StoredRule>,
    cache_enabled: Option<bool>,
    cache_mib: Option<u32>,
}
impl From<StoredSettings> for Settings {
    fn from(s: StoredSettings) -> Self {
        let legacy = s.rule.include.is_some() && s.rule.exclude.is_some();
        let rules = s
            .rules
            .into_iter()
            .filter_map(|(path, mut r)| {
                if r.include.is_none() && r.exclude.is_none() {
                    return None;
                }
                if legacy {
                    r.include = r.include.or_else(|| s.rule.include.clone());
                    r.exclude = r.exclude.or_else(|| s.rule.exclude.clone());
                }
                Some((path, r.resolve()))
            })
            .collect();
        Self {
            folders: s.folders,
            threads: s.threads,
            rule: s.rule.resolve(),
            rules,
            cache_enabled: s.cache_enabled.unwrap_or(true),
            cache_mib: s.cache_mib.unwrap_or(zd_wire::DEFAULT_CACHE_MIB),
        }
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            folders: vec![],
            threads: 0,
            rule: Rule::default(),
            rules: Default::default(),
            cache_enabled: true,
            cache_mib: zd_wire::DEFAULT_CACHE_MIB,
        }
    }
}
impl Settings {
    pub fn compression_threads(&self) -> usize {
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
    #[cfg(test)]
    pub fn eligible(&self, root: &Path, path: &Path) -> bool {
        self.rules.get(root).unwrap_or(&self.rule).allows(path)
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
        p.rule = Rule::Exclude(".txt, *.XML;Md".to_owned());
        assert!(!p.eligible(root, Path::new("a.txt")));
        assert!(!p.eligible(root, Path::new("a.xml")));
        assert!(p.eligible(root, Path::new("a.jpg")));
    }
    #[test]
    fn old_settings_keep_the_same_effective_rules() {
        let s: Settings = serde_json::from_str(
            r#"{
            "folders":["R:\\one","R:\\two","R:\\three"],
            "include":"txt *.MP4 .log","exclude":"mp4 zip",
            "rules":{"R:\\one":{"exclude":""},"R:\\two":{"include":"json ZIP"}}
        }"#,
        )
        .unwrap();
        assert!(s.cache_enabled);
        assert_eq!(s.cache_limit(), 512);
        let one = &s.folders[0];
        let two = &s.folders[1];
        let three = &s.folders[2];
        assert_eq!(s.rule, Rule::Include("txt log".into()));
        assert!(s.eligible(one, Path::new("clip.MP4")));
        assert!(!s.eligible(three, Path::new("clip.MP4")));
        assert!(s.eligible(two, Path::new("data.json")));
        assert!(!s.eligible(two, Path::new("data.zip")));
        let json = serde_json::to_value(&s).unwrap();
        assert!(json.get("exclude").is_none());
        assert!(
            json["rules"]
                .as_object()
                .unwrap()
                .values()
                .all(|r| r.as_object().unwrap().len() == 1)
        );
        let s: Settings = serde_json::from_value(json).unwrap();
        assert_eq!(s.rules.len(), 2);
        assert!(!s.eligible(one, Path::new("data.json")));
    }
    #[test]
    fn empty_only_is_fail_closed_and_empty_exclude_allows_everything() {
        let mut s: Settings =
            serde_json::from_str(r#"{"include":"TXT","exclude":".txt"}"#).unwrap();
        let root = Path::new(r"R:\docs");
        for name in ["README", "foo.txt", "other.md"] {
            assert!(!s.eligible(root, Path::new(name)));
        }
        let serialized = serde_json::to_string(&s).unwrap();
        s = serde_json::from_str(&serialized).unwrap();
        assert_eq!(s.rule, Rule::Include(String::new()));
        s.rules.insert(root.into(), Rule::Exclude(String::new()));
        assert!(s.eligible(root, Path::new("README")));
        assert!(s.eligible(root, Path::new("foo.txt")));
        s.rules.remove(root);
        assert!(!s.eligible(root, Path::new("foo.txt")));
    }
    #[test]
    fn one_rule_applies_per_root() {
        let s: Settings = serde_json::from_str(
            r#"{"exclude":"mp4","rules":{"R:\\docs":{"include":"*.MP4 .TXT"}}}"#,
        )
        .unwrap();
        let docs = Path::new(r"R:\docs");
        assert!(s.eligible(docs, Path::new("sub/Clip.mp4")));
        assert!(s.eligible(docs, Path::new("a.txt")));
        assert!(!s.eligible(docs, Path::new("a.zip")));
        assert!(!s.eligible(Path::new(r"R:\other"), Path::new("Clip.mp4")));
    }
}
