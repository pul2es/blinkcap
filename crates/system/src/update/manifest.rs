//! `latest.json`, which says what the newest version is, and its signature.

use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;

use super::{State, UpdateError};

/// No version of the program comes near it. It keeps a mistake from filling the memory.
const LARGEST: u64 = 200 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// Three numbers, as in "0.1.0".
    pub version: String,
    #[serde(default)]
    pub notes: String,
    /// The name of the program in the release.
    pub asset: String,
    pub size: u64,
    /// In lower case.
    pub sha256: String,
}

impl From<Manifest> for State {
    fn from(manifest: Manifest) -> State {
        State::Ready {
            version: manifest.version,
            notes: manifest.notes,
        }
    }
}

/// Reads a manifest only after its signature was found right. `key` and `signature` are the
/// contents of minisign's files, and `present` is the version that is running.
pub fn verify(
    manifest: &[u8],
    signature: &str,
    key: &str,
    present: &str,
) -> Result<Manifest, UpdateError> {
    let key = PublicKey::decode(key.trim()).map_err(|_| UpdateError::Key)?;
    let signature = Signature::decode(signature).map_err(|_| UpdateError::Signature)?;
    key.verify(manifest, &signature, false)
        .map_err(|_| UpdateError::Signature)?;

    let mut found: Manifest =
        serde_json::from_slice(manifest).map_err(|_| UpdateError::Manifest)?;
    let new = numbers(&found.version).ok_or(UpdateError::Manifest)?;
    if new <= numbers(present).ok_or(UpdateError::Manifest)? {
        return Err(UpdateError::NotNewer);
    }
    // Both become parts of an address or of a file name.
    found.sha256.make_ascii_lowercase();
    let is_hex = found.sha256.len() == 64 && found.sha256.bytes().all(|b| b.is_ascii_hexdigit());
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    if !is_hex
        || found.asset.is_empty()
        || !found.asset.bytes().all(is_plain)
        || found.size > LARGEST
    {
        return Err(UpdateError::Manifest);
    }
    Ok(found)
}

fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.split('.').map(|part| part.parse().ok()).collect();
    parts?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use minisign::{KeyAlgorithm, KeyPair};

    use super::*;

    #[test]
    fn only_a_newer_signed_manifest_is_taken() {
        let pair = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let key = pair.pk.to_box().unwrap().into_string();
        let sign = |text: &str| {
            let signature = minisign::sign(None, &pair.sk, text.as_bytes(), None, None);
            signature.unwrap().into_string()
        };
        let text = |version: &str, asset: &str| {
            let sha256 = "Ab".repeat(32);
            format!(
                r#"{{"version":"{version}","asset":"{asset}","size":3,"sha256":"{sha256}","new":1}}"#
            )
        };
        let good = text("0.10.0", "blinkcap.exe");
        let signature = sign(&good);
        let check = |text: &str, signature: &str, present: &str| {
            verify(text.as_bytes(), signature, &key, present)
        };

        let found = check(&good, &signature, "0.9.9").unwrap();
        assert_eq!(found.sha256, "ab".repeat(32));
        for present in ["0.10.0", "0.10.1", "1.0.0"] {
            let refused = check(&good, &signature, present);
            assert!(matches!(refused, Err(UpdateError::NotNewer)), "{present}");
        }
        let changed = check(&text("0.11.0", "blinkcap.exe"), &signature, "0.9.9");
        assert!(matches!(changed, Err(UpdateError::Signature)));
        let path = text("0.10.0", r"..\\a.exe");
        let refused = check(&path, &sign(&path), "0.9.9");
        assert!(matches!(refused, Err(UpdateError::Manifest)));
    }
}
