use sha2::{Digest, Sha256};
pub const DLL: &str = "91D033A687CFA43504C2A8D399E241929F754856668842DED8815FAD2E3B00D7";
pub fn digest(input: &[u8]) -> String {
    Sha256::digest(input)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}
