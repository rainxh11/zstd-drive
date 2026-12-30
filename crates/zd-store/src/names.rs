use super::{Result, StoreError::Invalid};
use std::sync::LazyLock;
pub const RULE: &str = "rtl-upcase-bmp-055db9b3192f5552";
static MAP: LazyLock<Vec<u16>> = LazyLock::new(|| {
    let mut map: Vec<_> = (0..=u16::MAX).collect();
    for (lower, upper) in include!("ordinal.rs") {
        map[lower as usize] = upper;
    }
    map
});

pub fn key(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .flat_map(|u| MAP[u as usize].to_be_bytes())
        .collect()
}
pub fn display(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}
pub fn parse(b: &[u8]) -> Result<String> {
    if !b.len().is_multiple_of(2) || b.len() > 510 {
        return Err(Invalid);
    }
    let s = String::from_utf16(
        &b.as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect::<Vec<_>>(),
    )
    .map_err(|_| Invalid)?;
    validate(&s)?;
    Ok(s)
}
pub fn validate(s: &str) -> Result<()> {
    if s.is_empty()
        || s.ends_with([' ', '.'])
        || s.encode_utf16().count() > 255
        || s.chars().any(|c| c < ' ' || r#"<>:"/\|?*"#.contains(c))
    {
        return Err(Invalid);
    }
    let base = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"));
    if matches!(
        base.as_str(),
        "AUX" | "PRN" | "CON" | "NUL" | "CONIN$" | "CONOUT$"
    ) || device.is_some_and(|n| {
        matches!(
            n,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    }) {
        return Err(Invalid);
    }
    Ok(())
}
