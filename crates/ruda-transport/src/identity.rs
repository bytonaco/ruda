//! The Device Identity: the iroh secret key, generated once and kept in
//! the OS secret store.

use crate::PeerId;
use iroh::SecretKey;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("secret store: {0}")]
    Store(String),
    /// The stored key is unreadable. It is never replaced silently, since
    /// that would change who this Peer is.
    #[error("stored Device Identity is corrupt")]
    Corrupt,
}

/// Where the Device Identity secret lives.
pub trait SecretStore {
    fn load(&self) -> Result<Option<Vec<u8>>, IdentityError>;
    fn save(&self, secret: &[u8]) -> Result<(), IdentityError>;
}

/// The OS secret store via `keyring`: Keychain on macOS, Credential
/// Manager on Windows, Secret Service elsewhere.
pub struct KeyringStore {
    entry: keyring::Entry,
}

impl KeyringStore {
    pub const SERVICE: &str = "ruda";
    pub const USER: &str = "device-identity";

    pub fn new() -> Result<Self, IdentityError> {
        Self::with_names(Self::SERVICE, Self::USER)
    }

    pub fn with_names(service: &str, user: &str) -> Result<Self, IdentityError> {
        let entry = keyring::Entry::new(service, user).map_err(store_err)?;
        Ok(KeyringStore { entry })
    }

    /// Forgets the stored secret.
    pub fn delete(&self) -> Result<(), IdentityError> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(store_err(e)),
        }
    }
}

fn store_err(e: keyring::Error) -> IdentityError {
    IdentityError::Store(e.to_string())
}

impl SecretStore for KeyringStore {
    fn load(&self) -> Result<Option<Vec<u8>>, IdentityError> {
        match self.entry.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(store_err(e)),
        }
    }

    fn save(&self, secret: &[u8]) -> Result<(), IdentityError> {
        self.entry.set_secret(secret).map_err(store_err)
    }
}

/// This Peer's keypair. Its public half is the Peer's iroh EndpointId.
pub struct DeviceIdentity {
    key: SecretKey,
}

impl DeviceIdentity {
    /// Loads the stored identity, or generates and stores one on first run.
    pub fn load_or_create(store: &impl SecretStore) -> Result<Self, IdentityError> {
        if let Some(bytes) = store.load()? {
            let bytes: [u8; 32] = bytes.try_into().map_err(|_| IdentityError::Corrupt)?;
            return Ok(DeviceIdentity {
                key: SecretKey::from_bytes(&bytes),
            });
        }
        let key = SecretKey::generate();
        store.save(&key.to_bytes())?;
        Ok(DeviceIdentity { key })
    }

    pub fn secret_key(&self) -> &SecretKey {
        &self.key
    }

    pub fn peer_id(&self) -> PeerId {
        crate::iroh::peer_id(self.key.public())
    }
}
