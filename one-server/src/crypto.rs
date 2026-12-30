use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ServerError;

pub const TOKEN_TYPE_HUMAN: &str = "human";
pub const MACHINE_NODE_TOKEN_PREFIX: &str = "one_node_";
pub const REFRESH_TOKEN_PREFIX: &str = "one_rt_";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JwtClaims {
    pub sub: String,
    pub sid: String,
    pub typ: String,
    pub iat: u64,
    pub exp: u64,
}

pub fn sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    hex::encode(hasher.finalize())
}

/// Standard RFC 2104 HMAC-SHA256 using `sha2::Sha256`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let mut h = Sha256::new();
        h.update(key);
        let hashed = h.finalize();
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut o_key_pad = [0x5cu8; BLOCK_SIZE];
    let mut i_key_pad = [0x36u8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        o_key_pad[i] ^= key_block[i];
        i_key_pad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(i_key_pad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(o_key_pad);
    outer.update(inner_digest);
    let out = outer.finalize();
    let mut res = [0u8; 32];
    res.copy_from_slice(&out);
    res
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    let mut rng = rand::rng();
    for b in &mut buf {
        *b = rng.random();
    }
    hex::encode(buf)
}

pub fn random_6digit_code() -> String {
    let mut rng = rand::rng();
    let val: u32 = rng.random_range(0..1_000_000);
    format!("{val:06}")
}

/// Cryptographically random human-readable invite code (`ONE-XXXX-XXXX`) excluding ambiguous chars.
pub fn random_invite_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    let mut part = || -> String {
        (0..4)
            .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
            .collect()
    };
    format!("ONE-{}-{}", part(), part())
}

pub fn otp_digest(secret: &str, email_lower: &str, code: &str) -> String {
    let msg = format!("one-otp-v1:{email_lower}:{code}");
    hex::encode(hmac_sha256(secret.as_bytes(), msg.as_bytes()))
}

pub fn sign_hs256_jwt(secret: &str, claims: &JwtClaims) -> Result<String, ServerError> {
    let header_b64 = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_json =
        serde_json::to_vec(claims).map_err(|e| ServerError::internal(e.to_string()))?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig);
    Ok(format!("{signing_input}.{sig_b64}"))
}

pub fn verify_hs256_jwt(
    secret: &str,
    token: &str,
    now_secs: u64,
) -> Result<JwtClaims, ServerError> {
    let mut parts = token.split('.');
    let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ServerError::unauthorized(
            "auth.invalid_token",
            "Malformed access token",
        ));
    };

    let signing_input = format!("{header_b64}.{payload_b64}");
    let expected_sig = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
    let provided_sig = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| ServerError::unauthorized("auth.invalid_token", "Invalid token signature"))?;
    if !constant_time_eq(&expected_sig, &provided_sig) {
        return Err(ServerError::unauthorized(
            "auth.invalid_token",
            "Invalid token signature",
        ));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| ServerError::unauthorized("auth.invalid_token", "Invalid token payload"))?;
    let claims: JwtClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| ServerError::unauthorized("auth.invalid_token", "Invalid token claims"))?;

    if claims.exp <= now_secs {
        return Err(ServerError::unauthorized(
            "auth.token_expired",
            "Access token expired",
        ));
    }
    Ok(claims)
}
