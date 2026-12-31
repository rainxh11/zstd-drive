use sha2::{Digest, Sha256};
pub fn digest(input: &[u8]) -> String {
    Sha256::digest(input)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}
