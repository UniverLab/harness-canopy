//! The host's VAPID key pair for Web Push (RFC 8292).
//!
//! Stored as PKCS#8 DER in `<data_dir>/remote/vapid_key` (mode 0600,
//! parent 0700), created on first need and reused — the same layout as
//! the host identity key ([`crate::remote::hostkey`]), but a separate
//! key: rotating or revoking pairing must never invalidate push, and
//! the VAPID key never identifies the host anywhere else. The `sub`
//! claim is a fixed project URL, never personal data.

use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use p256::ecdsa::SigningKey;
use p256::elliptic_curve::Generate as _;
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey};

/// The `sub` claim every VAPID JWT carries: the project, never the user.
pub const VAPID_SUBJECT: &str = "https://univerlab.org";

/// Path of the VAPID key inside the canopy data directory.
pub fn vapid_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("remote").join("vapid_key")
}

/// A loaded VAPID key: the signer plus its public point.
pub struct VapidKey {
    signing_key: SigningKey,
}

impl VapidKey {
    /// Load the stored key, creating it (and `<data_dir>/remote`) on first
    /// need.
    pub fn load_or_create(data_dir: &Path) -> Result<Self> {
        let path = vapid_key_path(data_dir);
        let der = match std::fs::read(&path) {
            Ok(der) => der,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let der = generate_pkcs8_der();
                write_private_key(&path, &der)?;
                der
            }
            Err(err) => return Err(err).context("could not read the VAPID key"),
        };
        Self::from_pkcs8_der(&der)
    }

    /// Build a key from PKCS#8 DER.
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self> {
        let signing_key = SigningKey::from_pkcs8_der(der)
            .map_err(|_| anyhow::anyhow!("VAPID key is not a valid P-256 PKCS#8 key"))?;
        Ok(Self { signing_key })
    }

    /// Sign one message, returning the IEEE P1363 form (`r‖s`, 64 bytes).
    pub fn sign_p1363(&self, message: &[u8]) -> [u8; 64] {
        use p256::ecdsa::signature::Signer as _;
        let signature: p256::ecdsa::Signature = self.signing_key.sign(message);
        signature.to_bytes().into()
    }

    /// The uncompressed P-256 point (65 bytes, `0x04` first), the form
    /// `push_key` answers and VAPID's `k` parameter carry.
    pub fn public_point_uncompressed(&self) -> Vec<u8> {
        self.signing_key
            .verifying_key()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec()
    }

    /// The uncompressed point as base64url without padding.
    pub fn public_b64url(&self) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(self.public_point_uncompressed())
    }
}

fn generate_pkcs8_der() -> Vec<u8> {
    let signing_key = SigningKey::generate();
    signing_key
        .to_pkcs8_der()
        .expect("P-256 keys always encode")
        .as_bytes()
        .to_vec()
}

fn write_private_key(path: &Path, der: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("VAPID key path has no parent"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(der)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_a_0600_pkcs8_key_and_reuses_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = VapidKey::load_or_create(dir.path()).expect("create");
        let path = vapid_key_path(dir.path());
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let second = VapidKey::load_or_create(dir.path()).expect("reload");
        assert_eq!(first.public_b64url(), second.public_b64url());
    }

    #[test]
    fn public_key_is_an_uncompressed_point_without_padding() {
        let dir = tempfile::tempdir().expect("tempdir");
        let key = VapidKey::load_or_create(dir.path()).expect("create");
        let point = key.public_point_uncompressed();
        assert_eq!(point.len(), 65);
        assert_eq!(point[0], 0x04);
        assert!(!key.public_b64url().contains('='));
        assert_eq!(key.public_b64url().len(), 87);
    }
}
