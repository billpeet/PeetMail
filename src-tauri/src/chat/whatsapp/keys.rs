//! The linked device's session, kept by the library in a SQLite file of its own, with the keys
//! that make it *this* device taken out: those are encrypted like a saved sign-in (secure.rs)
//! and live in chat.db. A copy of the session file alone can't connect as the user.
//!
//! All but two of these methods pass straight through. The lint makes sure none is forgotten:
//! one that is would quietly do what the trait does by default, not what the store does.
#![deny(clippy::missing_trait_methods)]
#![allow(clippy::too_many_arguments)]

use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use whatsapp_rust::async_trait;
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::appstate::processor::AppStateMutationMAC;
use whatsapp_rust::wacore::libsignal::protocol::KeyPair;
use whatsapp_rust::wacore::runtime::BoxFuture;
use whatsapp_rust::wacore::stats::StorageResourceReport;
use whatsapp_rust::wacore::store::device::key_pair_serde;
use whatsapp_rust::wacore::store::error::{Result, StoreError};
use whatsapp_rust::wacore::store::traits::*;
use whatsapp_rust::wacore::store::Device;
use whatsapp_rust::wacore::types::labels::{ChatLabelsView, LabelCommit};
use whatsapp_rust::waproto::whatsapp::ADVEncryptionType;

/// Where the encrypted keys go.
pub trait Vault: Send + Sync + 'static {
    fn load(&self) -> crate::error::Result<Option<Vec<u8>>>;
    fn save(&self, sealed: &[u8]) -> crate::error::Result<()>;
}

/// What the session file doesn't get.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Secrets {
    #[serde(with = "key_pair_serde")]
    noise_key: KeyPair,
    #[serde(with = "key_pair_serde")]
    identity_key: KeyPair,
    #[serde(with = "key_pair_serde")]
    signed_pre_key: KeyPair,
    // These belong with the key above: apart, a crash between the two files could mix them up.
    signed_pre_key_id: u32,
    signed_pre_key_signature: Vec<u8>,
    adv_secret_key: [u8; 32],
}

impl Secrets {
    fn of(d: &Device) -> Self {
        Self {
            noise_key: d.noise_key.clone(),
            identity_key: d.identity_key.clone(),
            signed_pre_key: d.signed_pre_key.clone(),
            signed_pre_key_id: d.signed_pre_key_id,
            signed_pre_key_signature: d.signed_pre_key_signature.to_vec(),
            adv_secret_key: d.adv_secret_key,
        }
    }

    fn put_into(self, d: &mut Device) -> Option<()> {
        d.signed_pre_key_signature = self.signed_pre_key_signature.try_into().ok()?;
        d.noise_key = self.noise_key;
        d.identity_key = self.identity_key;
        d.signed_pre_key = self.signed_pre_key;
        d.signed_pre_key_id = self.signed_pre_key_id;
        d.adv_secret_key = self.adv_secret_key;
        Some(())
    }
}

/// Stands where the keys were. Made up afresh each run: worth nothing to anybody.
fn blank(d: &mut Device) {
    static NOBODY: OnceLock<KeyPair> = OnceLock::new();
    let key = NOBODY.get_or_init(|| Device::new().noise_key);
    d.noise_key = key.clone();
    d.identity_key = key.clone();
    d.signed_pre_key = key.clone();
    d.signed_pre_key_signature = [0; 64];
    d.adv_secret_key = [0; 32];
}

pub struct Sealed<S> {
    inner: S,
    vault: Arc<dyn Vault>,
    /// What the vault has. The device is saved far more often than its keys change.
    kept: Mutex<Option<Secrets>>,
}

fn failed(e: impl std::fmt::Display) -> StoreError {
    StoreError::InvalidConfig(format!("the device's keys: {e}"))
}

/// Off the async threads: on Linux the key to them comes from the keyring, over D-Bus.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> crate::error::Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(failed)?.map_err(failed)
}

impl<S> Sealed<S> {
    pub fn new(inner: S, vault: Arc<dyn Vault>) -> Self {
        Self { inner, vault, kept: Mutex::new(None) }
    }

    async fn seal(&self, secrets: Secrets) -> Result<()> {
        if self.kept.lock().unwrap_or_else(|e| e.into_inner()).as_ref() == Some(&secrets) {
            return Ok(());
        }
        let (vault, plain) = (self.vault.clone(), serde_json::to_vec(&secrets).map_err(failed)?);
        blocking(move || vault.save(&crate::secure::protect(&plain)?)).await?;
        *self.kept.lock().unwrap_or_else(|e| e.into_inner()) = Some(secrets);
        Ok(())
    }

    async fn unseal(&self) -> Result<Secrets> {
        let vault = self.vault.clone();
        let plain = blocking(move || match vault.load()? {
            Some(sealed) => crate::secure::unprotect(&sealed),
            None => Err(crate::error::AppError::Other("they're missing".into())),
        })
        .await?;
        let secrets: Secrets = serde_json::from_slice(&plain).map_err(failed)?;
        *self.kept.lock().unwrap_or_else(|e| e.into_inner()) = Some(secrets.clone());
        Ok(secrets)
    }
}

#[async_trait]
impl<S: DeviceStore> DeviceStore for Sealed<S> {
    async fn save(&self, device: &Device) -> Result<()> {
        self.seal(Secrets::of(device)).await?;
        let mut open = device.clone();
        blank(&mut open);
        self.inner.save(&open).await
    }

    async fn load(&self) -> Result<Option<Device>> {
        let Some(mut device) = self.inner.load().await? else { return Ok(None) };
        self.unseal().await?.put_into(&mut device).ok_or_else(|| failed("damaged"))?;
        Ok(Some(device))
    }

    async fn initialize_mobile_device(&self, _: &Device) -> Result<()> {
        Err(failed("PeetMail is never the phone itself"))
    }
    async fn exists(&self) -> Result<bool> {
        self.inner.exists().await
    }
    /// The store makes up keys and writes them to its file. They're replaced before anybody
    /// knows them, by ones that were never in there.
    async fn create(&self) -> Result<i32> {
        let id = self.inner.create().await?;
        let mut device = self.inner.load().await?.ok_or_else(|| failed("no device was made"))?;
        Secrets::of(&Device::new()).put_into(&mut device).ok_or_else(|| failed("damaged"))?;
        self.save(&device).await?;
        Ok(id)
    }
    async fn snapshot_db(&self, name: &str, extra: Option<&[u8]>) -> Result<()> {
        self.inner.snapshot_db(name, extra).await
    }
    async fn resource_report(&self) -> StorageResourceReport {
        self.inner.resource_report().await
    }
    async fn maintenance(&self) -> Result<()> {
        self.inner.maintenance().await
    }
}

macro_rules! delegate {
    ($tr:ident { $($body:tt)* }) => { delegate!(@fns $tr [] $($body)*); };
    (@fns $tr:ident [$($done:tt)*]) => {
        #[async_trait]
        impl<S: $tr> $tr for Sealed<S> { $($done)* }
    };
    (@fns $tr:ident [$($done:tt)*] async fn $f:ident($($a:ident: $t:ty),*) -> $r:ty; $($rest:tt)*) => {
        delegate!(@fns $tr [$($done)* async fn $f(&self, $($a: $t),*) -> $r { $tr::$f(&self.inner, $($a),*).await }] $($rest)*);
    };
    (@fns $tr:ident [$($done:tt)*] fn $f:ident($($a:ident: $t:ty),*) -> $r:ty; $($rest:tt)*) => {
        delegate!(@fns $tr [$($done)* fn $f(&self, $($a: $t),*) -> $r { $tr::$f(&self.inner, $($a),*) }] $($rest)*);
    };
    // The one with lifetimes to name.
    (@fns $tr:ident [$($done:tt)*] $m:item $($rest:tt)*) => {
        delegate!(@fns $tr [$($done)* $m] $($rest)*);
    };
}

delegate!(SignalStore {
    async fn put_identity(address: &str, key: [u8; 32]) -> Result<()>;
    async fn put_identities_batch(identities: &[(Arc<str>, [u8; 32])]) -> Result<()>;
    async fn load_identity(address: &str) -> Result<Option<[u8; 32]>>;
    async fn load_identities_batch(addresses: &[Arc<str>]) -> Result<Option<Vec<(Arc<str>, [u8; 32])>>>;
    async fn delete_identity(address: &str) -> Result<()>;
    async fn delete_identities_batch(addresses: &[Arc<str>]) -> Result<()>;
    async fn get_session(address: &str) -> Result<Option<Bytes>>;
    async fn put_session(address: &str, session: &[u8]) -> Result<()>;
    async fn put_sessions_batch(sessions: &[(Arc<str>, Bytes)]) -> Result<()>;
    fn supports_atomic_kyber_retirement() -> bool;
    async fn put_sessions_and_retire_kyber_prekeys(sessions: &[(Arc<str>, Bytes)], consumed: &[u32]) -> Result<()>;
    async fn get_sessions_batch(addresses: &[Arc<str>]) -> Result<Vec<(Arc<str>, Bytes)>>;
    async fn delete_session(address: &str) -> Result<()>;
    async fn delete_sessions_batch(addresses: &[Arc<str>]) -> Result<()>;
    async fn has_session(address: &str) -> Result<bool>;
    async fn has_signal_state_for_user(user: &str) -> Result<bool>;
    async fn get_signal_addresses_for_user(user: &str) -> Result<Vec<Arc<str>>>;
    async fn store_prekey(id: u32, record: &[u8], uploaded: bool) -> Result<()>;
    async fn store_prekeys_batch(keys: &[(u32, Bytes)], uploaded: bool) -> Result<()>;
    async fn store_packed_prekeys(keys: PackedPreKeys, uploaded: bool) -> Result<()>;
    async fn load_prekey(id: u32) -> Result<Option<Bytes>>;
    async fn load_prekeys_batch(ids: &[u32]) -> Result<Vec<(u32, Bytes)>>;
    async fn mark_prekeys_uploaded(ids: &[u32]) -> Result<()>;
    async fn remove_prekey(id: u32) -> Result<()>;
    async fn remove_prekeys_batch(ids: &[u32]) -> Result<()>;
    async fn get_max_prekey_id() -> Result<u32>;
    async fn store_signed_prekey(id: u32, record: &[u8]) -> Result<()>;
    async fn load_signed_prekey(id: u32) -> Result<Option<Vec<u8>>>;
    async fn load_all_signed_prekeys() -> Result<Vec<(u32, Vec<u8>)>>;
    async fn remove_signed_prekey(id: u32) -> Result<()>;
    async fn put_sender_key(address: &str, record: &[u8]) -> Result<()>;
    async fn put_sender_keys_batch(sender_keys: &[(Arc<str>, Bytes)]) -> Result<()>;
    async fn get_sender_key(address: &str) -> Result<Option<Vec<u8>>>;
    async fn delete_sender_key(address: &str) -> Result<()>;
    async fn delete_sender_keys_batch(addresses: &[Arc<str>]) -> Result<()>;
    fn supports_kyber_prekeys() -> bool;
    async fn store_kyber_prekeys(keys: &[KyberPreKeyRow]) -> Result<()>;
    async fn load_kyber_prekey(id: u32) -> Result<Option<KyberPreKeyRow>>;
    async fn mark_kyber_prekeys_uploaded(ids: &[u32]) -> Result<()>;
    async fn remove_kyber_prekeys(ids: &[u32]) -> Result<()>;
    async fn load_latest_kyber_last_resort(uploaded: bool) -> Result<Option<KyberPreKeyRow>>;
    async fn reserve_kyber_prekey_ids(count: u32) -> Result<u32>;
    async fn load_kyber_set_plan() -> Result<Option<KyberSetPlan>>;
    async fn set_kyber_set_plan(plan: Option<KyberSetPlan>) -> Result<()>;
    async fn load_pq_migrated() -> Result<bool>;
    async fn set_pq_migrated(migrated: bool) -> Result<()>;
});

delegate!(AppSyncStore {
    fn commit_snapshot_batch<'a>(&'a self, name: &'a str, state: HashState, mutation_macs: &'a mut Vec<AppStateMutationMAC>, label_commit: Option<LabelCommit<'a>>) -> BoxFuture<'a, Result<()>> {
        AppSyncStore::commit_snapshot_batch(&self.inner, name, state, mutation_macs, label_commit)
    }
    async fn read_business_directory() -> Result<Option<Vec<u8>>>;
    async fn replace_business_directory_if_match(expected: &[u8], replacement: &[u8]) -> Result<bool>;
    async fn commit_app_state_with_directory(name: &str, state: HashState, commit: AppStateCommit<'_>, label_commit: Option<LabelCommit<'_>>, directory: Option<Vec<u8>>) -> Result<()>;
    async fn commit_app_state_with_directory_and_lease(name: &str, state: HashState, commit: AppStateCommit<'_>, label_commit: Option<LabelCommit<'_>>, directory: Option<DirectoryWrite>) -> Result<()>;
    async fn get_sync_key(key_id: &[u8]) -> Result<Option<AppStateSyncKey>>;
    async fn set_sync_key(key_id: &[u8], key: AppStateSyncKey) -> Result<()>;
    async fn get_version(name: &str) -> Result<Option<HashState>>;
    async fn delete_version(name: &str) -> Result<()>;
    async fn set_version(name: &str, state: HashState) -> Result<()>;
    async fn put_mutation_macs(name: &str, version: u64, mutations: &[AppStateMutationMAC]) -> Result<()>;
    async fn get_mutation_mac(name: &str, index_mac: &[u8]) -> Result<Option<Vec<u8>>>;
    async fn get_mutation_macs(name: &str, index_macs: &[[u8; 32]]) -> Result<std::collections::HashMap<[u8; 32], Vec<u8>>>;
    async fn delete_mutation_macs(name: &str, index_macs: &[Vec<u8>]) -> Result<()>;
    async fn commit_patch(name: &str, state: HashState, removed_index_macs: &[Vec<u8>], added: &[AppStateMutationMAC]) -> Result<()>;
    async fn clear_mutation_macs(name: &str) -> Result<()>;
    async fn get_latest_sync_key_id() -> Result<Option<Vec<u8>>>;
    async fn commit_patch_with_labels(name: &str, state: HashState, removed_index_macs: &[Vec<u8>], added: &[AppStateMutationMAC], label_commit: Option<LabelCommit<'_>>) -> Result<()>;
    async fn commit_snapshot_with_labels(name: &str, state: HashState, mutation_macs: &[AppStateMutationMAC], label_commit: Option<LabelCommit<'_>>) -> Result<()>;
    async fn set_version_with_labels(name: &str, state: HashState, label_commit: Option<LabelCommit<'_>>) -> Result<()>;
    async fn read_chat_labels() -> Result<ChatLabelsView>;
    async fn read_all_chat_labels() -> Result<ChatLabelsView>;
});

delegate!(ProtocolStore {
    async fn get_sender_key_devices(group_jid: &str) -> Result<Vec<(String, bool)>>;
    async fn set_sender_key_status(group_jid: &str, entries: &[(&str, bool)]) -> Result<()>;
    async fn clear_sender_key_devices(group_jid: &str) -> Result<()>;
    async fn delete_sender_key_device_rows(device_jids: &[&str]) -> Result<()>;
    async fn clear_all_sender_key_devices() -> Result<()>;
    async fn get_lid_mapping(lid: &str) -> Result<Option<LidPnMappingEntry>>;
    async fn get_pn_mapping(phone: &str) -> Result<Option<LidPnMappingEntry>>;
    async fn put_lid_mapping(entry: &LidPnMappingEntry) -> Result<()>;
    async fn put_lid_mappings(entries: &[LidPnMappingEntry]) -> Result<()>;
    async fn get_all_lid_mappings() -> Result<Vec<LidPnMappingEntry>>;
    async fn save_base_key(address: &str, message_id: &str, base_key: &[u8]) -> Result<()>;
    async fn has_same_base_key(address: &str, message_id: &str, current_base_key: &[u8]) -> Result<bool>;
    async fn delete_base_key(address: &str, message_id: &str) -> Result<()>;
    async fn delete_expired_base_keys(cutoff_timestamp: i64) -> Result<u32>;
    async fn update_device_list(record: DeviceListRecord) -> Result<()>;
    async fn update_device_lists(records: Vec<DeviceListRecord>) -> Result<()>;
    async fn get_devices(user: &str) -> Result<Option<DeviceListRecord>>;
    async fn get_devices_batch(users: &[&str]) -> Result<Vec<DeviceListRecord>>;
    fn supports_device_account_types() -> bool;
    fn supports_signal_address_enumeration() -> bool;
    async fn get_device_account_type(user: &str) -> Result<Option<ADVEncryptionType>>;
    async fn get_device_account_types(users: &[&str]) -> Result<Vec<Option<ADVEncryptionType>>>;
    async fn update_device_list_with_account_type(record: DeviceListRecord, update: DeviceAccountTypeUpdate) -> Result<()>;
    async fn update_device_lists_with_account_types(records: Vec<DeviceListRecord>, updates: Vec<DeviceAccountTypeUpdate>) -> Result<()>;
    async fn delete_devices(user: &str) -> Result<()>;
    async fn get_group_metadata(group_jid: &str) -> Result<Option<Vec<u8>>>;
    async fn put_group_metadata(group_jid: &str, blob: &[u8]) -> Result<()>;
    async fn delete_group_metadata(group_jid: &str) -> Result<()>;
    async fn put_group_retirement_intent(group_jid: &str, token: &[u8; 16]) -> Result<()>;
    async fn group_retirement_intent(group_jid: &str) -> Result<Option<[u8; 16]>>;
    async fn clear_group_retirement_intent(group_jid: &str, token: &[u8; 16]) -> Result<bool>;
    async fn get_tc_token(jid: &str) -> Result<Option<TcTokenEntry>>;
    async fn get_tc_tokens(jids: &[String]) -> Result<Vec<Option<TcTokenEntry>>>;
    async fn put_tc_token(jid: &str, entry: &TcTokenEntry) -> Result<()>;
    async fn delete_tc_token(jid: &str) -> Result<()>;
    async fn get_all_tc_token_jids() -> Result<Vec<String>>;
    async fn delete_expired_tc_tokens(token_cutoff: i64, sender_cutoff: i64) -> Result<u32>;
    async fn touch_tc_token_sender_timestamp(jid: &str, sender_timestamp: i64) -> Result<()>;
    async fn store_received_tc_token(jid: &str, token: &[u8], token_timestamp: i64) -> Result<()>;
    async fn store_sent_message(chat_jid: &str, message_id: &str, payload: &[u8]) -> Result<()>;
    async fn store_scheduled_sent_message(chat_jid: &str, message_id: &str, payload: &[u8], scheduled_at: i64) -> Result<()>;
    async fn get_sent_message(chat_jid: &str, message_id: &str) -> Result<Option<Vec<u8>>>;
    async fn take_sent_message(chat_jid: &str, message_id: &str) -> Result<Option<Vec<u8>>>;
    async fn delete_expired_sent_messages(cutoff_timestamp: i64) -> Result<u32>;
    async fn store_pending_inbound(chat: &str, sender: &str, id: &str, message: &[u8]) -> Result<()>;
    async fn get_pending_inbound(chat: &str, sender: &str, id: &str) -> Result<Option<Vec<u8>>>;
    async fn delete_pending_inbound(chat: &str, sender: &str, id: &str) -> Result<()>;
    async fn delete_expired_pending_inbound(cutoff_timestamp: i64) -> Result<u32>;
    async fn read_pending_inbound_bounded(key: PendingInboundKey<'_>, max_bytes: usize, lease: PendingInboundLease) -> Result<Option<PendingInboundRecord>>;
    async fn read_pending_inbound_group_bounded(key: PendingInboundKey<'_>, max_bytes: usize, lease: PendingInboundLease) -> Result<Option<(String, PendingInboundRecord)>>;
    async fn replace_pending_inbound_if(key: PendingInboundKey<'_>, expected: PendingInboundRevision, replacement: PendingInboundPayload, max_bytes: usize) -> Result<PendingInboundMutation>;
    fn supports_pending_insert_batch() -> bool;
    async fn insert_pending_batch_if_missing(rows: &[(PendingInboundKey<'_>, &PendingInboundPayload)], max_bytes: usize) -> Result<PendingInboundMutation>;
    async fn delete_pending_inbound_if(key: PendingInboundKey<'_>, expected: PendingInboundRevision, max_bytes: usize, lease: PendingInboundLease) -> Result<PendingInboundMutation>;
    async fn delete_pending_inbound_batch_if(rows: &[(PendingInboundKey<'_>, PendingInboundRevision)], max_bytes: usize, lease: PendingInboundLease) -> Result<Option<PendingInboundMutation>>;
    async fn store_pending_inbound_batch(rows: &[PendingInboundRow<'_>]) -> Result<()>;
    async fn delete_pending_inbound_batch(keys: &[PendingInboundKey<'_>]) -> Result<()>;
});

delegate!(MsgSecretStore {
    async fn put_msg_secret(chat: &str, sender: &str, msg_id: &str, secret: &[u8; whatsapp_rust::wacore::reporting_token::MESSAGE_SECRET_SIZE]) -> Result<()>;
    async fn put_msg_secrets(entries: Vec<MsgSecretEntry>) -> Result<usize>;
    async fn get_stored_msg_secret(chat: &str, sender: &str, msg_id: &str) -> Result<Option<StoredMessageSecret>>;
    async fn get_msg_secret(chat: &str, sender: &str, msg_id: &str) -> Result<Option<Vec<u8>>>;
    async fn delete_expired_msg_secrets(cutoff_timestamp: i64) -> Result<u32>;
    fn supports_wasa_active_root() -> bool;
    async fn get_wasa_active_root_with_secret(bot_jid: &str) -> Result<Option<WasaHydratedRoot>>;
    async fn apply_wasa_root_update(bot_jid: &str, update: &WasaRootUpdate, now: i64) -> Result<WasaApplyResult>;
});

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::store::SqliteStore;

    #[derive(Default)]
    struct Drawer(Mutex<(Option<Vec<u8>>, usize)>);
    impl Vault for Drawer {
        fn load(&self) -> crate::error::Result<Option<Vec<u8>>> {
            Ok(self.0.lock().unwrap().0.clone())
        }
        fn save(&self, sealed: &[u8]) -> crate::error::Result<()> {
            let mut d = self.0.lock().unwrap();
            *d = (Some(sealed.to_vec()), d.1 + 1);
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_session_file_doesnt_hold_the_keys() {
        crate::secure::init_for_tests();
        let dir = std::env::temp_dir().join(format!("peetmail-wa-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.db").to_string_lossy().into_owned();
        let drawer = Arc::new(Drawer::default());
        let mut device = Device::new();
        device.push_name = "Me".into();
        {
            let sealed = Sealed::new(SqliteStore::open(&path).await.unwrap(), drawer.clone());
            sealed.save(&device).await.unwrap();
            // Saved all the time for other reasons: only sealed again when the keys change.
            device.push_name = "Myself".into();
            sealed.save(&device).await.unwrap();
            assert_eq!(drawer.0.lock().unwrap().1, 1);
        }
        let bare = SqliteStore::open(&path).await.unwrap().load().await.unwrap().unwrap();
        assert!(Secrets::of(&bare).identity_key != device.identity_key && bare.adv_secret_key == [0; 32]);
        let private = device.noise_key.private_key.serialize().to_vec();
        assert!(!std::fs::read(&path).unwrap().windows(32).any(|w| w == private.as_slice()));
        assert!(!drawer.0.lock().unwrap().0.as_ref().unwrap().windows(32).any(|w| w == private.as_slice()));

        let back = Sealed::new(SqliteStore::open(&path).await.unwrap(), drawer.clone()).load().await.unwrap().unwrap();
        assert!(Secrets::of(&back) == Secrets::of(&device) && back.push_name == "Myself");
        // Without the keys the session is no use, and doesn't pass for a new one.
        assert!(Sealed::new(SqliteStore::open(&path).await.unwrap(), Arc::new(Drawer::default())).load().await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_device_works_and_its_keys_were_never_in_the_file() {
        crate::secure::init_for_tests();
        let dir = std::env::temp_dir().join(format!("peetmail-wa-new-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.db").to_string_lossy().into_owned();
        let drawer = Arc::new(Drawer::default());
        // What the library does the first time.
        let store = Sealed::new(SqliteStore::open(&path).await.unwrap(), drawer.clone());
        assert!(!store.exists().await.unwrap());
        store.create().await.unwrap();
        let device = store.load().await.unwrap().unwrap();
        drop(store);
        // And the next: the same device.
        let again = Sealed::new(SqliteStore::open(&path).await.unwrap(), drawer).load().await.unwrap().unwrap();
        assert!(Secrets::of(&again) == Secrets::of(&device) && again.registration_id == device.registration_id);
        for key in [&device.noise_key, &device.identity_key, &device.signed_pre_key] {
            let private = key.private_key.serialize().to_vec();
            for f in ["s.db", "s.db-wal"].map(|f| dir.join(f)).iter().filter(|f| f.exists()) {
                assert!(!std::fs::read(f).unwrap().windows(32).any(|w| w == private.as_slice()));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
