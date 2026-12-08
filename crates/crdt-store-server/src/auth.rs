//! Authentication.
//!
//! Two kinds of credential:
//! - The **server token** (`CRDT_STORE_SERVER_TOKEN`): a shared secret for trusted backends,
//!   sent as `Authorization: Bearer <token>`. It can do everything, including minting client
//!   tokens.
//! - **Client tokens**: short-lived, scoped to one doc and a permission, minted by the server
//!   for browsers. Format: `v1.<base64url(json claims)>.<base64url(hmac-sha256)>`. The signing
//!   key is derived from the server token, so rotating the server token revokes every
//!   outstanding client token.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Perm {
    Read,
    Write,
}

impl Perm {
    pub fn can_write(self) -> bool {
        self == Perm::Write
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    pub doc: String,
    pub perm: Perm,
    /// Expiry, seconds since the Unix epoch.
    pub exp: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("malformed token")]
    Malformed,
    #[error("bad token signature")]
    BadSignature,
    #[error("token expired")]
    Expired,
}

/// Who a request is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Server,
    Client(Claims),
}

impl Principal {
    /// Whether this principal may access `doc` with at least `perm`.
    pub fn allows(&self, doc: &str, perm: Perm) -> bool {
        match self {
            Principal::Server => true,
            Principal::Client(c) => c.doc == doc && (perm == Perm::Read || c.perm.can_write()),
        }
    }
}

#[derive(Clone)]
pub struct Auth {
    server_token: String,
    signing_key: Vec<u8>,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Auth { .. }")
    }
}

pub const MIN_SERVER_TOKEN_LEN: usize = 24;

impl Auth {
    pub fn new(server_token: impl Into<String>) -> Self {
        let server_token = server_token.into();
        let mut mac = HmacSha256::new_from_slice(server_token.as_bytes()).expect("any key length");
        mac.update(b"crdt-store client token signing key v1");
        let signing_key = mac.finalize().into_bytes().to_vec();
        Self {
            server_token,
            signing_key,
        }
    }

    pub fn mint(&self, claims: &Claims) -> String {
        let body = B64.encode(serde_json::to_vec(claims).expect("claims serialize"));
        let sig = B64.encode(self.mac(body.as_bytes()).finalize().into_bytes());
        format!("v1.{body}.{sig}")
    }

    pub fn verify_client_token(&self, token: &str, now: u64) -> Result<Claims, TokenError> {
        let mut parts = token.split('.');
        let (Some("v1"), Some(body), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(TokenError::Malformed);
        };
        let sig = B64.decode(sig).map_err(|_| TokenError::Malformed)?;
        // Constant-time comparison.
        self.mac(body.as_bytes())
            .verify_slice(&sig)
            .map_err(|_| TokenError::BadSignature)?;
        let claims: Claims = B64
            .decode(body)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or(TokenError::Malformed)?;
        if claims.exp <= now {
            return Err(TokenError::Expired);
        }
        Ok(claims)
    }

    /// Resolves a bearer token to a principal.
    pub fn authenticate(&self, bearer: &str, now: u64) -> Result<Principal, TokenError> {
        if constant_time_eq(bearer.as_bytes(), self.server_token.as_bytes()) {
            return Ok(Principal::Server);
        }
        self.verify_client_token(bearer, now).map(Principal::Client)
    }

    fn mac(&self, data: &[u8]) -> HmacSha256 {
        let mut mac = HmacSha256::new_from_slice(&self.signing_key).expect("any key length");
        mac.update(data);
        mac
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(perm: Perm, exp: u64) -> Claims {
        Claims {
            doc: "d1".into(),
            perm,
            exp,
        }
    }

    #[test]
    fn round_trip_and_expiry() {
        let auth = Auth::new("s".repeat(32));
        let t = auth.mint(&claims(Perm::Write, 100));
        assert_eq!(
            auth.verify_client_token(&t, 99).unwrap(),
            claims(Perm::Write, 100)
        );
        assert_eq!(auth.verify_client_token(&t, 100), Err(TokenError::Expired));
    }

    #[test]
    fn rejects_tampering_and_other_keys() {
        let auth = Auth::new("s".repeat(32));
        let t = auth.mint(&claims(Perm::Read, 100));

        // Swap in a body claiming write access, keep the old signature.
        let forged_body = B64.encode(serde_json::to_vec(&claims(Perm::Write, 100)).unwrap());
        let sig = t.rsplit('.').next().unwrap();
        let forged = format!("v1.{forged_body}.{sig}");
        assert_eq!(
            auth.verify_client_token(&forged, 0),
            Err(TokenError::BadSignature)
        );

        let other = Auth::new("t".repeat(32));
        assert_eq!(
            other.verify_client_token(&t, 0),
            Err(TokenError::BadSignature)
        );

        for bad in ["", "v1", "v1.a", "v2.a.b", "v1.a.b.c", "v1.!!.!!"] {
            assert!(auth.verify_client_token(bad, 0).is_err(), "{bad}");
        }
    }

    #[test]
    fn principals() {
        let auth = Auth::new("s".repeat(32));
        assert_eq!(auth.authenticate(&"s".repeat(32), 0), Ok(Principal::Server));

        let reader = auth
            .authenticate(&auth.mint(&claims(Perm::Read, 10)), 0)
            .unwrap();
        assert!(reader.allows("d1", Perm::Read));
        assert!(!reader.allows("d1", Perm::Write));
        assert!(!reader.allows("d2", Perm::Read));

        let writer = auth
            .authenticate(&auth.mint(&claims(Perm::Write, 10)), 0)
            .unwrap();
        assert!(writer.allows("d1", Perm::Write));
        assert!(Principal::Server.allows("anything", Perm::Write));
    }
}
