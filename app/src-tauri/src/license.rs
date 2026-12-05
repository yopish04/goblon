//! Licence: a 14 day trial per PC, then a licence key. The licence server (Supabase edge
//! function `license`, see license/supabase) answers with a token signed with Ed25519;
//! this checks it with the public key below, keeps it in the app config folder and
//! allows the exports while it is good. The network calls are made by the frontend
//! (license.js); a token is only taken when its signature and PC are right.
//!
//! A token stays good offline until its `check_by` (30 days after the last check), a
//! trial until its end, a licence until its `exp` (never for a lifetime licence).

use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use super::en;

/// the licence server
pub const SERVER: &str = "https://oepnwjjjzmvfxfyirrpc.supabase.co/functions/v1/license";
/// public key of the licence tokens (base64url, 32 bytes)
const PUBKEY: &str = "BKhQx-Tl5mAqCfM9E94qLk6-j6G5KMjFMro0PExraow";
/// trial without a server answer yet (first start offline)
const TRIAL_DAYS: i64 = 14;
/// ask the server again after this long (seconds), when online
const RECHECK: i64 = 86400;

/// what a token says
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Claims {
    pub v: u32,
    /// "license" or "trial"
    pub kind: String,
    pub device: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    /// licence end (unix seconds), None = never
    #[serde(default)]
    pub exp: Option<i64>,
    #[serde(default)]
    pub trial_end: Option<i64>,
    pub iat: i64,
    pub check_by: i64,
}

/// the stored tokens (license.json in the app config folder)
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    trial: Option<String>,
    /// first start (unix seconds): the trial when the server was never reached
    #[serde(default)]
    first_run: Option<i64>,
    /// this PC when it has no machine id of its own (random, kept)
    #[serde(default)]
    own_id: Option<String>,
}

/// the licence state for the app
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Status {
    /// "licensed", "trial", "trial_over", "expired", "offline_too_long"
    pub state: &'static str,
    pub can_export: bool,
    /// the frontend should ask the server (when online)
    pub needs_check: bool,
    pub name: Option<String>,
    pub plan: Option<String>,
    /// the licence key (to check it again / free this PC)
    pub key: Option<String>,
    pub exp: Option<i64>,
    pub days_left: Option<i64>,
    /// the last day the app works offline without a check (unix seconds)
    pub check_by: Option<i64>,
}

struct Lic {
    path: PathBuf,
    store: Store,
    device: String,
    device_name: String,
}

static LIC: OnceLock<Mutex<Lic>> = OnceLock::new();

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn b64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
}

/// the claims of `token` when it is signed with `pubkey` and made for `device`
pub fn verify(token: &str, pubkey: &[u8; 32], device: &str) -> Option<Claims> {
    let (body, sig) = token.split_once('.')?;
    let (body, sig) = (b64(body)?, b64(sig)?);
    let key = VerifyingKey::from_bytes(pubkey).ok()?;
    let sig = Signature::from_slice(&sig).ok()?;
    key.verify(&body, &sig).ok()?;
    let c: Claims = serde_json::from_slice(&body).ok()?;
    (c.v == 1 && c.device == device).then_some(c)
}

fn pubkey() -> [u8; 32] {
    b64(PUBKEY).and_then(|v| v.try_into().ok()).expect("licence public key")
}

/// the state from the stored tokens at time `t`
fn status_of(store: &Store, device: &str, pk: &[u8; 32], t: i64) -> Status {
    let none = Status { state: "trial_over", can_export: false, needs_check: true, name: None, plan: None, key: None, exp: None, days_left: None, check_by: None };
    if let Some(c) = store.license.as_deref().and_then(|tk| verify(tk, pk, device)).filter(|c| c.kind == "license") {
        let base = Status { name: c.name.clone(), plan: c.plan.clone(), key: c.key.clone(), exp: c.exp, check_by: Some(c.check_by), ..none.clone() };
        if c.exp.is_some_and(|e| t >= e) {
            return Status { state: "expired", ..base };
        }
        if t > c.check_by {
            return Status { state: "offline_too_long", ..base };
        }
        return Status { state: "licensed", can_export: true, needs_check: t - c.iat > RECHECK, days_left: c.exp.map(|e| (e - t + 86399) / 86400), ..base };
    }
    if let Some(c) = store.trial.as_deref().and_then(|tk| verify(tk, pk, device)).filter(|c| c.kind == "trial") {
        let end = c.trial_end.unwrap_or(0);
        if t < end {
            return Status { state: "trial", can_export: true, needs_check: false, days_left: Some((end - t + 86399) / 86400), ..none };
        }
        return Status { needs_check: false, days_left: Some(0), ..none };
    }
    // the server never answered: a local trial from the first start
    let start = store.first_run.unwrap_or(t);
    let end = start + TRIAL_DAYS * 86400;
    if t < end {
        return Status { state: "trial", can_export: true, days_left: Some((end - t + 86399) / 86400), ..none };
    }
    none
}

/// this PC's id: a hash of the machine id (Windows MachineGuid, Linux machine-id), or a
/// random one kept in the store
fn device_id(store: &mut Store) -> String {
    let raw = machine_id().or_else(|| store.own_id.clone()).unwrap_or_else(|| {
        let mut b = [0u8; 16];
        let _ = getrandom(&mut b);
        let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
        store.own_id = Some(id.clone());
        id
    });
    let h = Sha256::digest(format!("studiozea-device:{raw}").as_bytes());
    h.iter().take(16).map(|x| format!("{x:02x}")).collect()
}

/// random bytes without another crate: time, address and process id mixed by SHA-256
fn getrandom(b: &mut [u8]) -> Option<()> {
    let seed = format!("{:?}{:p}{}", std::time::SystemTime::now(), b, std::process::id());
    let h = Sha256::digest(seed.as_bytes());
    for (o, x) in b.iter_mut().zip(h.iter()) {
        *o = *x;
    }
    Some(())
}

#[cfg(windows)]
fn machine_id() -> Option<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let k = winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags("SOFTWARE\\Microsoft\\Cryptography", KEY_READ | KEY_WOW64_64KEY).ok()?;
    let v: String = k.get_value("MachineGuid").ok()?;
    (!v.trim().is_empty()).then(|| v.trim().to_lowercase())
}

#[cfg(not(windows))]
fn machine_id() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"].iter().find_map(|p| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
}

fn device_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default().chars().take(60).collect()
}

fn save(l: &Lic) {
    if let Ok(text) = serde_json::to_string(&l.store) {
        let tmp = l.path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &l.path);
        }
    }
}

/// load the stored tokens (at start)
pub fn init(config_dir: PathBuf) {
    let _ = std::fs::create_dir_all(&config_dir);
    let path = config_dir.join("license.json");
    let mut store: Store = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let first = store.first_run.is_none();
    store.first_run.get_or_insert(now());
    let had_own = store.own_id.clone();
    let device = device_id(&mut store);
    let l = Lic { path, store, device, device_name: device_name() };
    if first || l.store.own_id != had_own {
        save(&l);
    }
    let _ = LIC.set(Mutex::new(l));
}

fn with<T>(f: impl FnOnce(&mut Lic) -> T) -> Option<T> {
    LIC.get().and_then(|m| m.lock().ok()).map(|mut g| f(&mut g))
}

/// the licence state now
pub fn status() -> Status {
    with(|l| status_of(&l.store, &l.device, &pubkey(), now())).unwrap_or(Status {
        state: "trial",
        can_export: true,
        needs_check: false,
        name: None,
        plan: None,
        key: None,
        exp: None,
        days_left: None,
        check_by: None,
    })
}

/// Ok when exports are allowed, else the message for the user
pub fn require_export() -> Result<(), String> {
    let s = status();
    if s.can_export {
        return Ok(());
    }
    Err(match s.state {
        "expired" => tr!(
            "Lisensi StudioZea sudah berakhir. Perpanjang lisensi lalu buka menu Lisensi untuk export lagi.",
            "Your StudioZea licence has ended. Renew it, then open the Licence menu to export again."
        ),
        "offline_too_long" => tr!(
            "Lisensi perlu dicek ulang: sambungkan internet sebentar lalu buka menu Lisensi.",
            "The licence needs a check: connect to the internet for a moment, then open the Licence menu."
        ),
        _ => tr!(
            "Masa coba StudioZea sudah habis. Masukkan kunci lisensi di menu Lisensi untuk export.",
            "The StudioZea trial has ended. Enter a licence key in the Licence menu to export."
        ),
    })
}

#[derive(Serialize)]
pub struct Info {
    pub status: Status,
    pub device_id: String,
    pub device_name: String,
    pub server: &'static str,
    pub app_version: &'static str,
}

/// the licence state and what the frontend needs to ask the server
#[tauri::command]
pub fn license_info() -> Info {
    let (device_id, device_name) = with(|l| (l.device.clone(), l.device_name.clone())).unwrap_or_default();
    Info { status: status(), device_id, device_name, server: SERVER, app_version: env!("CARGO_PKG_VERSION") }
}

/// keep a token from the server (checked: signature and this PC)
#[tauri::command]
pub fn license_store(token: String) -> Result<Status, String> {
    let pk = pubkey();
    with(|l| {
        let c = verify(&token, &pk, &l.device).ok_or_else(|| tr!("Jawaban server lisensi tidak sah", "Invalid answer from the licence server"))?;
        match c.kind.as_str() {
            "license" => l.store.license = Some(token),
            "trial" => l.store.trial = Some(token),
            _ => return Err(tr!("Jawaban server lisensi tidak sah", "Invalid answer from the licence server")),
        }
        save(l);
        Ok(status_of(&l.store, &l.device, &pk, now()))
    })
    .unwrap_or_else(|| Err("licence not ready".into()))
}

/// forget the licence on this PC (after freeing it on the server, or when the server
/// says it is revoked / not on this PC)
#[tauri::command]
pub fn license_clear() -> Status {
    with(|l| {
        l.store.license = None;
        save(l);
    });
    status()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn token(sk: &SigningKey, c: &Claims) -> String {
        let body = serde_json::to_vec(c).unwrap();
        let sig = sk.sign(&body);
        let e = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        format!("{}.{}", e.encode(&body), e.encode(sig.to_bytes()))
    }

    fn claims(kind: &str, t: i64) -> Claims {
        Claims { v: 1, kind: kind.into(), device: "dev1".into(), key: Some("SZ-AAAA-BBBB-CCCC-DDDD".into()), name: Some("Toko".into()), plan: Some("lifetime".into()), exp: None, trial_end: Some(t + 3 * 86400), iat: t, check_by: t + 30 * 86400 }
    }

    #[test]
    fn tokens_are_checked_and_give_the_right_state() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let t = 1_800_000_000;
        // a licence: good, for this PC only, not with another key, not changed
        let lic = token(&sk, &claims("license", t));
        assert!(verify(&lic, &pk, "dev1").is_some());
        assert!(verify(&lic, &pk, "dev2").is_none(), "another PC");
        let other = SigningKey::from_bytes(&[8u8; 32]);
        assert!(verify(&token(&other, &claims("license", t)), &pk, "dev1").is_none(), "another signer");
        let (body, sig) = lic.split_once('.').unwrap();
        let mut c = claims("license", t);
        c.plan = Some("owner".into());
        let forged = format!("{}.{sig}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&c).unwrap()));
        assert!(verify(&forged, &pk, "dev1").is_none(), "changed claims");
        assert!(verify(body, &pk, "dev1").is_none() && verify("x.y", &pk, "dev1").is_none());

        let st = |s: &Store, at: i64| status_of(s, "dev1", &pk, at);
        let licensed = Store { license: Some(lic.clone()), ..Default::default() };
        let s = st(&licensed, t + 10);
        assert_eq!((s.state, s.can_export, s.needs_check), ("licensed", true, false));
        assert_eq!(s.key.as_deref(), Some("SZ-AAAA-BBBB-CCCC-DDDD"));
        assert!(st(&licensed, t + 2 * 86400).needs_check, "checked again after a day");
        let s = st(&licensed, t + 31 * 86400);
        assert_eq!((s.state, s.can_export), ("offline_too_long", false));
        // a yearly licence ends
        let mut y = claims("license", t);
        y.exp = Some(t + 5 * 86400);
        y.check_by = t + 5 * 86400;
        let yearly = Store { license: Some(token(&sk, &y)), ..Default::default() };
        assert_eq!(st(&yearly, t + 86400).days_left, Some(4));
        assert_eq!(st(&yearly, t + 6 * 86400).state, "expired");
        // trial: days left, then over
        let trial = Store { trial: Some(token(&sk, &claims("trial", t))), ..Default::default() };
        let s = st(&trial, t + 86400);
        assert_eq!((s.state, s.can_export, s.days_left), ("trial", true, Some(2)));
        let s = st(&trial, t + 4 * 86400);
        assert_eq!((s.state, s.can_export), ("trial_over", false));
        // the licence wins over the trial
        let both = Store { license: Some(lic), trial: Some(token(&sk, &claims("trial", t))), ..Default::default() };
        assert_eq!(st(&both, t + 4 * 86400).state, "licensed");
        // never reached the server: 14 days from the first start
        let local = Store { first_run: Some(t), ..Default::default() };
        let s = st(&local, t + 13 * 86400);
        assert_eq!((s.state, s.can_export, s.needs_check), ("trial", true, true));
        assert_eq!(st(&local, t + 15 * 86400).state, "trial_over");
        // a trial token of another PC does not count
        let mut o = claims("trial", t);
        o.device = "dev2".into();
        let foreign = Store { trial: Some(token(&sk, &o)), first_run: Some(t - 20 * 86400), ..Default::default() };
        assert_eq!(st(&foreign, t).state, "trial_over");
    }

    #[test]
    fn the_built_in_public_key_reads() {
        assert_eq!(pubkey().len(), 32);
        assert!(VerifyingKey::from_bytes(&pubkey()).is_ok());
    }

    /// a token straight from the licence server (run by hand:
    /// SZ_LIVE_TOKEN=... SZ_LIVE_DEVICE=... cargo test live -- --ignored)
    #[test]
    #[ignore]
    fn live_token_from_the_server() {
        let tk = std::env::var("SZ_LIVE_TOKEN").unwrap();
        let dev = std::env::var("SZ_LIVE_DEVICE").unwrap();
        let c = verify(&tk, &pubkey(), &dev).expect("signed by the server");
        println!("{c:?}");
    }
}
