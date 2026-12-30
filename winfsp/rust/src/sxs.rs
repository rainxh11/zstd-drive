//! Side-by-side service naming from sys/sxs.c.
#[derive(Clone)]
pub struct Instance {
    text: [u16; 33],
    len: u8,
}

impl Instance {
    pub fn from_driver_name(name: &[u16]) -> Self {
        let leaf = name.rsplit(|&ch| ch == 92).next().unwrap_or_default();
        let mut result = Self {
            text: [0; 33],
            len: 0,
        };
        if let Some(pos) = leaf.iter().rposition(|&ch| ch == b'+' as u16) {
            let n = (leaf.len() - pos).min(result.text.len());
            result.text[..n].copy_from_slice(&leaf[pos..pos + n]);
            result.len = n as u8;
        }
        result
    }

    pub fn suffix(&self) -> &[u16] {
        &self.text[..self.len as usize]
    }
    pub fn ident(&self) -> &[u16] {
        self.suffix().get(1..).unwrap_or_default()
    }
}
