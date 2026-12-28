use anyhow::{ensure, Result};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

#[cfg(all(
    unix,
    any(
        target_os = "linux",
        test,
        all(feature = "dev-identity", debug_assertions)
    )
))]
pub(crate) mod file;

pub struct Identity {
    secret: Zeroizing<[u8; 32]>,
    public: [u8; 32],
}

impl Identity {
    pub fn generate() -> Self {
        let mut bytes = [0; 32];
        OsRng.fill_bytes(&mut bytes);
        Self::from_secret(bytes)
    }

    /// Import a seed loaded by a trusted platform secret-storage adapter.
    /// The caller must clear any temporary copies after this call.
    pub fn from_secret(bytes: [u8; 32]) -> Self {
        let public = PublicKey::from(&StaticSecret::from(bytes)).to_bytes();
        Self {
            secret: Zeroizing::new(bytes),
            public,
        }
    }

    pub fn secret(&self) -> &[u8; 32] {
        &self.secret
    }
    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public)
    }

    /// Prove possession to an account server without exporting the private key.
    /// The server contributes a fresh X25519 key and a one-use random challenge.
    pub fn account_proof(&self, server_key: &str, challenge: &str) -> Result<String> {
        let key: [u8; 32] = hex::decode(server_key)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid account server key"))?;
        let challenge = hex::decode(challenge)?;
        ensure!(challenge.len() == 32, "invalid device challenge");
        let shared = StaticSecret::from(*self.secret).diffie_hellman(&PublicKey::from(key));
        ensure!(shared.was_contributory(), "invalid account server key");
        let mut hash = Sha256::new();
        hash.update(b"extend.computer/device-proof/v1\0");
        hash.update(shared.as_bytes());
        hash.update(challenge);
        Ok(hex::encode(hash.finalize()))
    }

    /// Explicit debug-only storage. Never reads or exports a Keychain identity.
    #[cfg(all(feature = "dev-identity", debug_assertions, unix))]
    pub fn load_development(root: &std::path::Path) -> Result<Self> {
        file::load(root, "development-identity.key")
    }

    /// Load the platform persistent identity adapter.
    pub fn load_persistent(account: &str) -> Result<Self> {
        crate::platform::load_identity(account)
    }
}

pub fn fingerprint(public: &[u8]) -> String {
    hex::encode(Sha256::digest(public))
}
