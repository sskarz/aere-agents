use aere_wire::{DeviceKind, Grants};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

/// Which word of this machine about what its devices may counts: another one after each change ([`Identity::grant_voucher`]).
pub struct GrantStamp(Zeroizing<[u8; 32]>);

impl GrantStamp {
    pub(crate) fn new() -> Self {
        Self(crate::random())
    }

    pub(crate) fn from_secret(secret: Zeroizing<[u8; 32]>) -> Self {
        Self(secret)
    }

    pub(crate) fn secret(&self) -> &[u8; 32] {
        &self.0
    }
}

/// A machine's lasting key. [`Identity::id`] is its public half, which is what others know it by.
pub struct Identity {
    key: SigningKey,
    id: String,
}

impl Identity {
    #[allow(
        clippy::new_without_default,
        reason = "each one is another; nothing should make one by the way"
    )]
    pub fn new() -> Self {
        Self::from_secret(&crate::random())
    }

    pub(crate) fn from_secret(secret: &[u8; 32]) -> Self {
        let key = SigningKey::from_bytes(secret);
        let id = STANDARD.encode(key.verifying_key().as_bytes());
        Self { key, id }
    }

    /// For the [`crate::KeyStore`] only.
    pub(crate) fn secret(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.key.to_bytes())
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// This machine's word that the person allowed `device` here. A list of devices alone is a file that other programs can write;
    /// this needs the key. The kind is part of it: a phone in that list can't be made a Mac by changing a word.
    pub fn voucher(&self, device: &str, kind: DeviceKind) -> String {
        self.sign(&allowed(device, kind))
    }

    pub fn has_vouched(&self, device: &str, kind: DeviceKind, voucher: &str) -> bool {
        // Only a key: "phone …" as a Mac's id would be signed the same as a phone's.
        is_id(device) && is_signed(&allowed(device, kind), &self.id, voucher)
    }

    /// This machine's word that the person gave `device` these. The list of devices is a file that other programs can write; this needs the
    /// key. `stamp` is another one after each change, so a word from before that somebody kept doesn't count again.
    pub fn grant_voucher(&self, device: &str, grants: Grants, stamp: &GrantStamp) -> String {
        self.sign(&granted(device, grants, stamp))
    }

    pub fn has_granted(
        &self,
        device: &str,
        grants: Grants,
        stamp: &GrantStamp,
        voucher: &str,
    ) -> bool {
        is_id(device) && is_signed(&granted(device, grants, stamp), &self.id, voucher)
    }

    /// The same for a machine that the person opens over SSH at this address. The address is part of it, or another program could send
    /// this machine elsewhere.
    pub fn ssh_voucher(&self, device: &str, address: &str) -> String {
        self.sign(&opened_at(device, address))
    }

    pub fn has_vouched_for_ssh(&self, device: &str, address: &str, voucher: &str) -> bool {
        is_id(device) && is_signed(&opened_at(device, address), &self.id, voucher)
    }

    /// "I am here", on the line with this [`crate::SecureLine::binding`] and no other ([`aere_wire::DirectWord::ItsMe`]).
    pub fn presence(&self, binding: &str) -> String {
        self.sign(&here(binding))
    }

    pub(crate) fn sign(&self, bytes: &[u8]) -> String {
        STANDARD.encode(self.key.sign(bytes).to_bytes())
    }
}

/// Whether the machine with the key `id` said that it is here, on the line with this `binding`.
pub fn is_presence(proof: &str, id: &str, binding: &str) -> bool {
    is_signed(&here(binding), id, proof)
}

/// A short mark of a machine's key. One that is known is found by it without its name being said to the whole network.
pub fn sign_of(id: &str) -> String {
    short_hash(&format!("aere-direct sign {id}"))
}

/// A mark that somebody else wrote, as [`sign_of`] writes it. `None`: it is none.
pub fn clean_sign(text: &str) -> Option<String> {
    let is_one = text.len() == 16 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_one.then(|| text.to_ascii_lowercase())
}

/// Eight bytes of the hash, in hexadecimal.
pub(crate) fn short_hash(text: &str) -> String {
    let hash = Sha256::digest(text);
    hash[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 32 bytes in Base64, written the one way there is.
pub(crate) fn read_32(text: &str) -> Option<Zeroizing<[u8; 32]>> {
    // 44 characters are 33 bytes at the most: nothing longer is even decoded.
    if text.len() != 44 {
        return None;
    }
    let mut bytes = Zeroizing::new([0; 33]);
    let count = STANDARD.decode_slice(text, &mut *bytes).ok()?;
    let secret = bytes.first_chunk().filter(|_| count == 32)?;
    Some(Zeroizing::new(*secret))
}

pub(crate) fn is_id(text: &str) -> bool {
    read_32(text).is_some()
}

/// Whether `signature` (base64) over `bytes` was made by the Ed25519 key `id`
/// (base64, 32 bytes). Strict: a weak key's signature that fits every message
/// is refused. For signed files whose signer is known in advance, such as the
/// update feed.
pub fn verifies(bytes: &[u8], id: &str, signature: &str) -> bool {
    is_signed(bytes, id, signature)
}

pub(crate) fn is_signed(bytes: &[u8], id: &str, signature: &str) -> bool {
    let check = || {
        let key = VerifyingKey::from_bytes(&*read_32(id)?).ok()?;
        if signature.len() != 88 {
            return None;
        }
        let signature = Signature::from_slice(&STANDARD.decode(signature).ok()?).ok()?;
        // Strict: there are keys whose signature fits every message.
        key.verify_strict(bytes, &signature).ok()
    };
    check().is_some()
}

fn allowed(device: &str, kind: DeviceKind) -> Vec<u8> {
    match kind {
        DeviceKind::Mac => format!("aere-allowed {device}"),
        DeviceKind::Phone => format!("aere-allowed phone {device}"),
    }
    .into_bytes()
}

fn granted(device: &str, grants: Grants, stamp: &GrantStamp) -> Vec<u8> {
    let Grants { screen, terminal } = grants;
    let (screen, stamp) = (screen.name(), STANDARD.encode(stamp.secret()));
    format!("aere-granted screen={screen} terminal={terminal} {stamp} {device}").into_bytes()
}

fn opened_at(device: &str, address: &str) -> Vec<u8> {
    format!("aere-ssh {device} {address}").into_bytes()
}

fn here(binding: &str) -> Vec<u8> {
    format!("aere-direct here {binding}").into_bytes()
}
