use ruda_transport::identity::{DeviceIdentity, IdentityError, KeyringStore, SecretStore};
use std::cell::RefCell;

/// A secret store in memory, standing in for the OS one.
#[derive(Default)]
struct MemStore {
    secret: RefCell<Option<Vec<u8>>>,
    writes: RefCell<usize>,
}

impl SecretStore for MemStore {
    fn load(&self) -> Result<Option<Vec<u8>>, IdentityError> {
        Ok(self.secret.borrow().clone())
    }

    fn save(&self, secret: &[u8]) -> Result<(), IdentityError> {
        *self.writes.borrow_mut() += 1;
        *self.secret.borrow_mut() = Some(secret.to_vec());
        Ok(())
    }
}

#[test]
fn first_run_generates_and_stores_an_identity() {
    let store = MemStore::default();
    let id = DeviceIdentity::load_or_create(&store).unwrap();
    assert_eq!(*store.writes.borrow(), 1);
    assert_eq!(
        store.secret.borrow().as_deref(),
        Some(&id.secret_key().to_bytes()[..])
    );
}

#[test]
fn later_runs_keep_the_same_peer_id() {
    let store = MemStore::default();
    let first = DeviceIdentity::load_or_create(&store).unwrap();
    let second = DeviceIdentity::load_or_create(&store).unwrap();
    assert_eq!(first.peer_id(), second.peer_id());
    assert_eq!(*store.writes.borrow(), 1);
}

#[test]
fn peer_id_is_the_iroh_endpoint_id() {
    let store = MemStore::default();
    let id = DeviceIdentity::load_or_create(&store).unwrap();
    assert_eq!(id.peer_id().0, *id.secret_key().public().as_bytes());
}

#[test]
fn a_corrupt_stored_key_is_an_error_not_a_new_identity() {
    let store = MemStore::default();
    *store.secret.borrow_mut() = Some(vec![1, 2, 3]);
    assert!(matches!(
        DeviceIdentity::load_or_create(&store),
        Err(IdentityError::Corrupt)
    ));
    assert_eq!(*store.writes.borrow(), 0);
}

/// Touches the real OS secret store, so it is opt-in:
/// `cargo test -p ruda-transport --test identity -- --ignored`.
#[test]
#[ignore = "uses the OS secret store"]
fn identity_survives_in_the_os_secret_store() {
    let store = KeyringStore::with_names("ruda-test", "device-identity-test").unwrap();
    store.delete().unwrap();
    let first = DeviceIdentity::load_or_create(&store).unwrap();
    let again = KeyringStore::with_names("ruda-test", "device-identity-test").unwrap();
    let second = DeviceIdentity::load_or_create(&again).unwrap();
    store.delete().unwrap();
    assert_eq!(first.peer_id(), second.peer_id());
}
