//! Counted names from sys/name.c. Preserve unpaired UTF-16 code units.
//! The caller supplies the Windows FsRtl legal ANSI character table.
const FAT: u8 = 1;
const NTFS: u8 = 4;
const WILD: u8 = 8;
const STREAM: u8 = NTFS | 16;
const SLASH: u16 = b'\\' as u16;
const COLON: u16 = b':' as u16;

pub struct Names<'a>(pub &'a [u8; 128]);

#[derive(Debug, PartialEq, Eq)]
pub enum Name<'a> {
    File,
    Stream {
        name: &'a [u16],
        explicit_data: bool,
    },
}

impl Names<'_> {
    fn allows(&self, ch: u16, mask: u8) -> bool {
        ch >= 128 || self.0[ch as usize] & mask != 0
    }

    pub fn path<'a>(&self, path: &'a [u16], max: u32, streams: bool) -> Option<Name<'a>> {
        if path.is_empty() {
            return None;
        }
        let mut component = 0;
        let mut stream = None;
        let mut ty = None;
        for (i, &ch) in path.iter().enumerate() {
            match ch {
                SLASH => {
                    if stream.is_some()
                        || i - component > max as usize
                        || path.get(i + 1) == Some(&SLASH)
                    {
                        return None;
                    }
                    component = i + 1;
                }
                COLON if !streams => return None,
                COLON if stream.is_none() => stream = Some(i + 1),
                COLON if ty.is_none() => ty = Some(i),
                COLON => return None,
                _ if !self.allows(ch, if stream.is_some() { STREAM } else { NTFS }) => return None,
                _ => {}
            }
        }
        if path.len() - component > max as usize {
            return None;
        }
        let Some(start) = stream else {
            return Some(Name::File);
        };
        match ty {
            None if start == path.len() => None,
            None => Some(Name::Stream {
                name: &path[start..],
                explicit_data: false,
            }),
            Some(end) => {
                let [36, d, a, t, a2] = &path[end + 1..] else {
                    return None;
                };
                if [d | 32, a | 32, t | 32, a2 | 32] != [100, 97, 116, 97] {
                    return None;
                }
                Some(Name::Stream {
                    name: &path[start..end],
                    explicit_data: true,
                })
            }
        }
    }

    pub fn pattern(&self, text: &[u16], max: u32) -> bool {
        text.len() <= max as usize
            && text
                .iter()
                .all(|&c| c != SLASH && c != COLON && self.allows(c, NTFS | WILD))
    }

    pub fn ea(&self, name: &[u8], is_lead: impl Fn(u8) -> bool) -> bool {
        if !(1..=254).contains(&name.len()) {
            return false;
        }
        let mut bytes = name.iter().copied();
        while let Some(ch) = bytes.next() {
            if is_lead(ch) {
                bytes.next();
            } else if !self.allows(ch.into(), FAT) {
                return false;
            }
        }
        true
    }
}

/// Returned slices may overlap for a root and may include empty components.
pub fn suffix(path: &[u16]) -> (&[u16], &[u16]) {
    let Some(pos) = path.iter().rposition(|&ch| ch == SLASH) else {
        return (path, &path[path.len()..]);
    };
    let end = path[..pos]
        .iter()
        .rposition(|&ch| ch != SLASH)
        .map_or(1, |i| i + 1);
    (&path[..end], &path[pos + 1..])
}
