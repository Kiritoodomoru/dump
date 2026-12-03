use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chacha20poly1305::{
    aead::{Aead, KeyInit},
    ChaCha20Poly1305, Nonce,
};
use dump_protocol::{CodeType, EncryptedEnvelope};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::Zeroize;

pub const CONTEXT_CHAT: &[u8] = b"dump-e2ee-v1:chat";
pub const CONTEXT_LOCATION: &[u8] = b"dump-e2ee-v1:location";

const CROCKFORD_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("invalid base64 encoding")]
    InvalidBase64,
    #[error("invalid key length")]
    InvalidKeyLength,
    #[error("invalid signature")]
    InvalidSignature,
    #[error("hkdf expansion failed")]
    HkdfError,
    #[error("aead encryption failed")]
    EncryptError,
    #[error("aead decryption failed")]
    DecryptError,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceKeyBundle {
    pub ed25519_secret_b64: String,
    pub ed25519_pubkey_b64: String,
    pub x25519_secret_b64: String,
    pub x25519_pubkey_b64: String,
}

impl DeviceKeyBundle {
    pub fn generate() -> Self {
        let mut rng = OsRng;
        let signing = SigningKey::generate(&mut rng);
        let verifying = signing.verifying_key();

        let x_secret = X25519StaticSecret::random_from_rng(&mut rng);
        let x_public = X25519PublicKey::from(&x_secret);

        Self {
            ed25519_secret_b64: B64.encode(signing.to_bytes()),
            ed25519_pubkey_b64: B64.encode(verifying.to_bytes()),
            x25519_secret_b64: B64.encode(x_secret.to_bytes()),
            x25519_pubkey_b64: B64.encode(x_public.to_bytes()),
        }
    }

    pub fn sign(&self, message: &[u8]) -> Result<String, CryptoError> {
        let bytes = decode_32(&self.ed25519_secret_b64)?;
        let signing = SigningKey::from_bytes(&bytes);
        let sig = signing.sign(message);
        Ok(B64.encode(sig.to_bytes()))
    }

    pub fn encrypt_for(
        &self,
        recipient_device_id: Uuid,
        recipient_x25519_pubkey_b64: &str,
        context: &[u8],
        plaintext: &[u8],
    ) -> Result<EncryptedEnvelope, CryptoError> {
        let sender_secret = X25519StaticSecret::from(decode_32(&self.x25519_secret_b64)?);
        let recipient_pub = X25519PublicKey::from(decode_32(recipient_x25519_pubkey_b64)?);
        let mut shared = sender_secret.diffie_hellman(&recipient_pub).to_bytes();

        let key = derive_aead_key(&shared, context)?;
        shared.zeroize();

        let cipher = ChaCha20Poly1305::new_from_slice(&key).map_err(|_| CryptoError::EncryptError)?;
        let mut nonce_bytes = [0u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = cipher
            .encrypt(nonce, plaintext)
            .map_err(|_| CryptoError::EncryptError)?;

        Ok(EncryptedEnvelope {
            recipient_device_id,
            sender_x25519_pubkey: self.x25519_pubkey_b64.clone(),
            nonce: B64.encode(nonce_bytes),
            ciphertext: B64.encode(ciphertext),
        })
    }

    pub fn decrypt(
        &self,
        envelope: &EncryptedEnvelope,
        context: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let my_secret = X25519StaticSecret::from(decode_32(&self.x25519_secret_b64)?);
        let sender_pub = X25519PublicKey::from(decode_32(&envelope.sender_x25519_pubkey)?);
        let mut shared = my_secret.diffie_hellman(&sender_pub).to_bytes();

        let key = derive_aead_key(&shared, context)?;
        shared.zeroize();

        let nonce_raw = B64
            .decode(&envelope.nonce)
            .map_err(|_| CryptoError::InvalidBase64)?;
        if nonce_raw.len() != 12 {
            return Err(CryptoError::InvalidKeyLength);
        }
        let ciphertext = B64
            .decode(&envelope.ciphertext)
            .map_err(|_| CryptoError::InvalidBase64)?;

        let cipher = ChaCha20Poly1305::new_from_slice(&key).map_err(|_| CryptoError::DecryptError)?;
        cipher
            .decrypt(Nonce::from_slice(&nonce_raw), ciphertext.as_ref())
            .map_err(|_| CryptoError::DecryptError)
    }
}

pub fn verify_ed25519_signature(
    ed25519_pubkey_b64: &str,
    message: &[u8],
    signature_b64: &str,
) -> Result<(), CryptoError> {
    let pub_bytes = decode_32(ed25519_pubkey_b64)?;
    let verifying = VerifyingKey::from_bytes(&pub_bytes).map_err(|_| CryptoError::InvalidKeyLength)?;
    let sig_raw = B64
        .decode(signature_b64)
        .map_err(|_| CryptoError::InvalidBase64)?;
    let sig_arr: [u8; 64] = sig_raw
        .try_into()
        .map_err(|_| CryptoError::InvalidSignature)?;
    let sig = Signature::from_bytes(&sig_arr);
    verifying
        .verify(message, &sig)
        .map_err(|_| CryptoError::InvalidSignature)
}

pub fn validate_pubkey_b64(pubkey_b64: &str) -> Result<[u8; 32], CryptoError> {
    decode_32(pubkey_b64)
}

/// Generates a high-entropy (80-bit) Crockford Base32 redeem code formatted as:
/// `PREFIX-XXXX-XXXX-XXXX-XXXX`.
pub fn generate_redeem_code(code_type: CodeType) -> String {
    let mut raw = [0u8; 10]; // 80 bits
    OsRng.fill_bytes(&mut raw);

    let mut chars = Vec::with_capacity(16);
    // Pack 80 bits into 16 5-bit symbols
    let mut bit_buf: u32 = 0;
    let mut bits_in_buf: u32 = 0;
    for byte in raw {
        bit_buf = (bit_buf << 8) | (byte as u32);
        bits_in_buf += 8;
        while bits_in_buf >= 5 {
            bits_in_buf -= 5;
            let idx = ((bit_buf >> bits_in_buf) & 0x1F) as usize;
            chars.push(CROCKFORD_ALPHABET[idx] as char);
        }
    }

    format!(
        "{}-{}-{}-{}-{}",
        code_type.prefix(),
        chars[0..4].iter().collect::<String>(),
        chars[4..8].iter().collect::<String>(),
        chars[8..12].iter().collect::<String>(),
        chars[12..16].iter().collect::<String>(),
    )
}

/// Normalizes user-typed redeem codes (uppercase, trims whitespace, ignores dashes)
/// and hashes them with a server pepper so plaintext codes are never persisted.
pub fn hash_redeem_code(code: &str, pepper: &str) -> String {
    let normalized: String = code
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(b"dump-redeem-v1:");
    hasher.update(pepper.as_bytes());
    hasher.update(b":");
    hasher.update(normalized.as_bytes());
    hex_encode(&hasher.finalize())
}

pub fn random_token_b64(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    OsRng.fill_bytes(&mut buf);
    B64.encode(buf)
}

pub fn hash_session_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"dump-session-v1:");
    hasher.update(token.as_bytes());
    hex_encode(&hasher.finalize())
}

/// Human-verifiable safety fingerprint for `/whois`, e.g., `A4F2:91C0:E3B7:08D1`.
pub fn safety_fingerprint(ed25519_pubkey_b64: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"dump-fp-v1:");
    hasher.update(ed25519_pubkey_b64.as_bytes());
    let digest = hasher.finalize();
    format!(
        "{:02X}{:02X}:{:02X}{:02X}:{:02X}{:02X}:{:02X}{:02X}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7]
    )
}

fn derive_aead_key(shared_secret: &[u8; 32], context: &[u8]) -> Result<[u8; 32], CryptoError> {
    let hk = Hkdf::<Sha256>::new(Some(b"dump-salt-v1"), shared_secret);
    let mut okm = [0u8; 32];
    hk.expand(context, &mut okm)
        .map_err(|_| CryptoError::HkdfError)?;
    Ok(okm)
}

fn decode_32(b64: &str) -> Result<[u8; 32], CryptoError> {
    let raw = B64.decode(b64).map_err(|_| CryptoError::InvalidBase64)?;
    raw.try_into().map_err(|_| CryptoError::InvalidKeyLength)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_e2ee_chat_and_context_separation() {
        let alice = DeviceKeyBundle::generate();
        let bob = DeviceKeyBundle::generate();
        let bob_dev_id = Uuid::new_v4();

        let secret_msg = b"meet at Shibuya crossing at 22:00";
        let env = alice
            .encrypt_for(bob_dev_id, &bob.x25519_pubkey_b64, CONTEXT_CHAT, secret_msg)
            .expect("encrypt");

        let decrypted = bob.decrypt(&env, CONTEXT_CHAT).expect("decrypt");
        assert_eq!(decrypted, secret_msg);

        // Wrong context must fail AEAD authentication
        assert!(bob.decrypt(&env, CONTEXT_LOCATION).is_err());

        // Third party cannot decrypt
        let eve = DeviceKeyBundle::generate();
        assert!(eve.decrypt(&env, CONTEXT_CHAT).is_err());
    }

    #[test]
    fn ed25519_sign_and_verify() {
        let dev = DeviceKeyBundle::generate();
        let challenge = b"nonce-12345";
        let sig = dev.sign(challenge).expect("sign");
        assert!(verify_ed25519_signature(&dev.ed25519_pubkey_b64, challenge, &sig).is_ok());
        assert!(verify_ed25519_signature(&dev.ed25519_pubkey_b64, b"wrong", &sig).is_err());
    }

    #[test]
    fn redeem_code_format_and_normalization() {
        let code = generate_redeem_code(CodeType::Inv);
        assert!(code.starts_with("INV-"));
        assert_eq!(code.len(), 23); // INV-XXXX-XXXX-XXXX-XXXX
        assert_eq!(CodeType::from_code(&code), Some(CodeType::Inv));

        let h1 = hash_redeem_code(&code, "pepper");
        let h2 = hash_redeem_code(&code.to_lowercase().replace('-', ""), "pepper");
        assert_eq!(h1, h2);
    }
}
