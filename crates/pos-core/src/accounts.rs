//! Shared human identity and grants, separate from shop credentials.
use argon2::{password_hash::SaltString, Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const GRANTS: &[&str] = &[
    "checkout",
    "layaways",
    "exchanges",
    "clients",
    "history",
    "corte",
    "configuration",
    "catalog",
    "adjustments",
    "prices",
    "reports",
    "restock",
    "restock_reset",
    "accounts",
];
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: Uuid,
    pub username: String,
    pub grants: Vec<String>,
    pub enabled: bool,
    pub version: i64,
}
impl Account {
    pub fn allows(&self, grant: &str) -> bool {
        self.enabled && self.grants.iter().any(|g| g == grant)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub account: Account,
    pub token: String,
    pub event_token: String,
    pub expires_at: DateTime<Utc>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAccount {
    pub id: Option<Uuid>,
    pub username: String,
    pub password: Option<String>,
    pub grants: Vec<String>,
    pub enabled: bool,
}
impl SaveAccount {
    pub fn validate(&self) -> Result<(), String> {
        if self.username.trim().is_empty()
            || self.username.trim() != self.username
            || self.username.chars().count() > 64
            || self.username.chars().any(char::is_control)
        {
            return Err("Nombre de usuario inválido".into());
        }
        if self.grants.iter().any(|g| !GRANTS.contains(&g.as_str())) {
            return Err("Permiso desconocido".into());
        }
        if self.id.is_none() && self.password.is_none()
            || self
                .password
                .as_ref()
                .is_some_and(|p| p.trim().chars().count() < 8 || p.len() > 1024)
        {
            return Err("La contraseña requiere al menos 8 caracteres".into());
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EventAuth {
    pub actor_id: Uuid,
    pub version: i64,
    pub token: String,
}
impl std::fmt::Debug for EventAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventAuth")
            .field("actor_id", &self.actor_id)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}
pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut rand::rngs::OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}
pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| {
        Argon2::default()
            .verify_password(password.as_bytes(), &h)
            .is_ok()
    })
}

use crate::sync::protocol::SyncEnvelope;
use hmac::{Hmac,Mac};
use sha2::Sha256;
impl EventAuth {
    pub fn sign(session:&Session,event:&SyncEnvelope)->Self {
        let mut auth=Self{actor_id:session.account.id,version:session.account.version,token:String::new()};
        let mac=auth.mac(&session.event_token,event).into_bytes();
        auth.token=mac.iter().map(|b|format!("{b:02x}")).collect();
        auth
    }
    fn mac(&self,key:&str,event:&SyncEnvelope)->hmac::digest::CtOutput<Hmac<Sha256>> {
        let mut mac=Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts arbitrary key length");
        let mut body=event.clone();
        body.auth=None;
        mac.update(&serde_json::to_vec(&(self.actor_id,self.version,body)).expect("typed sync event is JSON"));
        mac.finalize()
    }
    pub fn verify(&self,key:&str,event:&SyncEnvelope)->bool {
        if self.token.len()!=64 || !self.token.is_ascii(){return false}
        let mut bytes=[0;32];
        for (i,b) in bytes.iter_mut().enumerate(){
            let Ok(value)=u8::from_str_radix(&self.token[i*2..i*2+2],16) else{return false};
            *b=value;
        }
        self.mac(key,event)==hmac::digest::CtOutput::<Hmac<Sha256>>::new(bytes.into())
    }
}
