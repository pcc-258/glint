//! Authorization tiers, and the gate every action passes through.
//!
//! Three levels, coarsest last. The point of the hierarchy is that a user answers
//! once at the level they are comfortable with, instead of being interrupted per
//! application forever:
//!
//! ```text
//!   none      nothing is authorized; every action asks
//!   app:<id>  one application, granted by a dialog naming it
//!   machine   the whole machine, granted once by a dialog that says so
//! ```
//!
//! A stronger grant subsumes weaker ones. `machine` is not a wildcard that silently
//! appears: it only exists because a human chose it in a dialog that names the
//! consequence, and it can be revoked to `none` at any time.
//!
//! State lives in `~/Library/Application Support/DSH Computer Use/access.json`
//! (or the platform's equivalent) rather than in a defaults database, so the whole
//! record is easy to audit, back up, and delete by hand.

use crate::platform::{AppIdentity, AccessChoice, Platform};
use crate::protocol::Error;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// The three levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessTier {
    None,
    App,
    Machine,
}

impl AccessTier {
    pub fn name(&self) -> &'static str {
        match self {
            AccessTier::None => "none",
            AccessTier::App => "app",
            AccessTier::Machine => "machine",
        }
    }
}

/// One stored decision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessGrant {
    pub bundle_id: String,
    pub name: String,
    pub granted_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    /// A denial is remembered so the agent stops asking the human to reconsider
    /// every turn. Denials always win over an `app`-level grant.
    #[serde(default)]
    pub denied: bool,
}

/// The persistent authorization state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessState {
    #[serde(default)]
    pub machine: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_granted_at: Option<String>,
    #[serde(default)]
    pub apps: BTreeMap<String, AccessGrant>,
    /// Bumped when the schema changes, so an old file can be migrated rather than
    /// silently misread.
    #[serde(default = "default_version")]
    pub version: u32,
}

fn default_version() -> u32 {
    2
}

impl Default for AccessState {
    fn default() -> Self {
        AccessState {
            machine: false,
            machine_granted_at: None,
            apps: BTreeMap::new(),
            version: default_version(),
        }
    }
}

/// The registry. One per process, guarded by a mutex, written through on every
/// change so a crash cannot lose a decision the user already made.
pub struct AccessRegistry {
    state: Mutex<AccessState>,
    directory: PathBuf,
}

impl AccessRegistry {
    pub fn new(directory: PathBuf) -> Self {
        let registry = AccessRegistry {
            state: Mutex::new(AccessState::default()),
            directory,
        };
        registry.load();
        registry
    }

    pub fn config_path(&self) -> PathBuf {
        self.directory.join("access.json")
    }

    fn load(&self) {
        let path = self.config_path();
        let Ok(text) = std::fs::read_to_string(&path) else { return };
        // The v1 file was a bare map of bundle id to grant. Accepting it means a
        // user's existing per-app approvals survive the upgrade.
        if let Ok(state) = serde_json::from_str::<AccessState>(&text) {
            *self.state.lock().unwrap() = state;
            return;
        }
        if let Ok(apps) = serde_json::from_str::<BTreeMap<String, AccessGrant>>(&text) {
            let state = AccessState { apps, ..Default::default() };
            *self.state.lock().unwrap() = state;
        }
    }

    fn persist(&self, state: &AccessState) {
        if let Err(error) = std::fs::create_dir_all(&self.directory) {
            eprintln!("access.json directory failed: {error}");
            return;
        }
        let path = self.config_path();
        match serde_json::to_string_pretty(state) {
            Ok(text) => {
                if let Err(error) = std::fs::write(&path, text) {
                    eprintln!("access.json write failed: {error}");
                    return;
                }
                // 0600: this file decides which applications an agent may drive.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                }
            }
            Err(error) => eprintln!("access.json encode failed: {error}"),
        }
    }

    /// Read, then write through. Keeps the lock scope small and makes every
    /// mutation durable by the time it returns.
    fn mutate<T>(&self, body: impl FnOnce(&mut AccessState) -> T) -> T {
        let mut guard = self.state.lock().unwrap();
        let result = body(&mut guard);
        let snapshot = guard.clone();
        drop(guard);
        self.persist(&snapshot);
        result
    }

    pub fn is_machine_granted(&self) -> bool {
        self.state.lock().unwrap().machine
    }

    // ---- queries ----

    /// The effective tier for one application, and whether it is usable now.
    ///
    /// Order of precedence: an explicit denial beats everything for that app; the
    /// machine grant beats a per-app grant; otherwise the per-app grant decides.
    pub fn tier(&self, bundle_id: &str) -> (AccessTier, bool) {
        let state = self.state.lock().unwrap();
        if let Some(grant) = state.apps.get(bundle_id) {
            if grant.denied {
                return (AccessTier::None, false);
            }
        }
        if state.machine {
            return (AccessTier::Machine, true);
        }
        if let Some(grant) = state.apps.get(bundle_id) {
            if !grant.denied {
                return (AccessTier::App, true);
            }
        }
        (AccessTier::None, false)
    }

    pub fn is_denied(&self, bundle_id: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .apps
            .get(bundle_id)
            .map(|grant| grant.denied)
            .unwrap_or(false)
    }

    // ---- mutations ----

    pub fn allow_app(&self, bundle_id: &str, name: &str) {
        let now = now_iso();
        self.mutate(|state| {
            let grant = state.apps.entry(bundle_id.to_string()).or_insert_with(|| AccessGrant {
                bundle_id: bundle_id.to_string(),
                name: name.to_string(),
                granted_at: now.clone(),
                last_used_at: None,
                denied: false,
            });
            grant.denied = false;
            grant.granted_at = now.clone();
            grant.name = name.to_string();
        });
    }

    pub fn deny_app(&self, bundle_id: &str, name: &str) {
        let now = now_iso();
        self.mutate(|state| {
            state.apps.insert(bundle_id.to_string(), AccessGrant {
                bundle_id: bundle_id.to_string(),
                name: name.to_string(),
                granted_at: now.clone(),
                last_used_at: None,
                denied: true,
            });
        });
    }

    /// Grant the whole machine. Called only after a dialog that names the level.
    pub fn allow_machine(&self) {
        let now = now_iso();
        self.mutate(|state| {
            state.machine = true;
            state.machine_granted_at = Some(now.clone());
        });
    }

    /// Withdraw every grant: machine, per-app approvals, and denials alike.
    pub fn revoke_all(&self) {
        self.mutate(|state| {
            *state = AccessState::default();
        });
    }

    pub fn revoke_app(&self, bundle_id: &str) {
        self.mutate(|state| {
            state.apps.remove(bundle_id);
        });
    }

    pub fn touch(&self, bundle_id: &str) {
        let now = now_iso();
        self.mutate(|state| {
            if let Some(grant) = state.apps.get_mut(bundle_id) {
                if !grant.denied {
                    grant.last_used_at = Some(now.clone());
                }
            }
        });
    }

    // ---- reporting ----

    /// A JSON-safe summary of the whole authorization state.
    pub fn snapshot(&self) -> serde_json::Value {
        let state = self.state.lock().unwrap();
        let mut result = serde_json::json!({
            "machine": state.machine,
            "effective_tier": if state.machine { "machine" } else { "app" },
            "config_file": self.config_path().display().to_string(),
            "version": state.version,
        });
        if let Some(granted) = &state.machine_granted_at {
            result["machine_granted_at"] = serde_json::json!(granted);
        }
        let mut apps: Vec<serde_json::Value> = state
            .apps
            .values()
            .map(|grant| {
                let mut entry = serde_json::json!({
                    "bundle_id": grant.bundle_id,
                    "name": grant.name,
                    "allowed": !grant.denied,
                    "granted_at": grant.granted_at,
                });
                if let Some(used) = &grant.last_used_at {
                    entry["last_used_at"] = serde_json::json!(used);
                }
                entry
            })
            .collect();
        apps.sort_by(|a, b| {
            let left = a["name"].as_str().unwrap_or("").to_lowercase();
            let right = b["name"].as_str().unwrap_or("").to_lowercase();
            left.cmp(&right)
        });
        result["apps"] = serde_json::json!(apps);
        result
    }
}

/// Gate every action through the tier table, prompting only when it must.
///
/// Errors with `APP_NOT_AUTHORIZED` when the human declined, with a message telling
/// the model to stop rather than retry.
pub fn authorize_app(platform: &dyn Platform, registry: &AccessRegistry,
                     pid: i32, action: &str) -> Result<AppIdentity, Error> {
    authorize_identity(platform, registry, platform.identify(pid), action)
}

/// The same gate for an identity already in hand (for example an installed app
/// that is not running yet, so it has no pid to identify by).
pub fn authorize_identity(platform: &dyn Platform, registry: &AccessRegistry,
                          identity: AppIdentity, action: &str) -> Result<AppIdentity, Error> {
    if !identity.approvable {
        return Err(Error::permission(format!(
            "{action} targets {}, which is not an app that can be authorized",
            identity.name
        )));
    }

    let (_, allowed) = registry.tier(&identity.bundle_id);
    if allowed {
        registry.touch(&identity.bundle_id);
        return Ok(identity);
    }
    if registry.is_denied(&identity.bundle_id) {
        return Err(Error::new("APP_NOT_AUTHORIZED", format!(
            "the user declined access to {} (bundle {}); do not retry, ask the user to \
             grant it with glint_access",
            identity.name, identity.bundle_id,
        )));
    }

    let reason = format!("智能体想要{action}{}。", identity.name);
    match platform.ask_access(&identity, &reason) {
        AccessChoice::ThisApp => {
            registry.allow_app(&identity.bundle_id, &identity.name);
            Ok(identity)
        }
        AccessChoice::WholeMachine => {
            registry.allow_machine();
            registry.allow_app(&identity.bundle_id, &identity.name);
            Ok(identity)
        }
        AccessChoice::Deny => {
            registry.deny_app(&identity.bundle_id, &identity.name);
            Err(Error::new("APP_NOT_AUTHORIZED", format!(
                "the user declined access to {}; stop and ask the user before touching \
                 this app again",
                identity.name,
            )))
        }
    }
}

/// An ISO-8601 UTC timestamp.
///
/// Deliberately not a date-crate dependency. The conversion below is the standard
/// days-from-civil inverse: it walks whole years and then whole months, which is
/// exact for every date this code will ever see and needs no libc, no locale, and
/// no platform conditional.
pub fn now_iso() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let mut rest = seconds.rem_euclid(86_400);
    let hour = rest / 3_600;
    rest %= 3_600;
    let minute = rest / 60;
    let second = rest % 60;

    // 1970-01-01 was a Thursday; start the search from that day.
    let (year, month, day) = civil_from_days(days);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Convert a count of days since 1970-01-01 into (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's `civil_from_days`, the canonical shift-based form. The
    // 719468 offset moves the epoch to 0000-03-01 so leap years land at the end
    // of the year and the four-year cycle becomes arithmetic.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11], March-based
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_tier_subsumes_app_tier() {
        let dir = std::env::temp_dir().join(format!("glint-access-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let registry = AccessRegistry::new(dir.clone());

        assert_eq!(registry.tier("com.example.a").0, AccessTier::None);

        registry.allow_app("com.example.a", "A");
        assert_eq!(registry.tier("com.example.a").0, AccessTier::App);
        assert_eq!(registry.tier("com.example.b").0, AccessTier::None);

        registry.allow_machine();
        assert_eq!(registry.tier("com.example.b").0, AccessTier::Machine);

        // A denial still wins over the machine grant, per the precedence rule.
        registry.deny_app("com.example.c", "C");
        assert_eq!(registry.tier("com.example.c"), (AccessTier::None, false));

        registry.revoke_all();
        assert_eq!(registry.tier("com.example.a").0, AccessTier::None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timestamps_are_iso_utc() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(1), (1970, 1, 2));
        assert_eq!(civil_from_days(365), (1971, 1, 1)); // 1970 was not a leap year
        assert_eq!(civil_from_days(366), (1971, 1, 2));
        assert_eq!(civil_from_days(11_017), (2000, 3, 1));
        let stamp = now_iso();
        assert_eq!(stamp.len(), 20, "unexpected stamp: {stamp}");
        assert!(stamp.ends_with('Z'));
    }

    #[test]
    fn state_survives_a_reopen() {
        let dir = std::env::temp_dir().join(format!("glint-access-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let registry = AccessRegistry::new(dir.clone());
            registry.allow_machine();
            registry.allow_app("com.example.a", "A");
        }
        let reopened = AccessRegistry::new(dir.clone());
        assert!(reopened.is_machine_granted());
        assert!(reopened.tier("com.example.a").1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
