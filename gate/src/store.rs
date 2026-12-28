//! Ce que Gate garde : les Core reconnus et le code d'appairage en cours.
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use strata_gate_link::tls;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Known {
    pub name: String,
    pub fingerprint: String,
}

/// Un code vaut une heure, et dix essais.
#[derive(Serialize, Deserialize)]
struct Code {
    code: String,
    until: u64,
    left: u8,
}
const HOUR: u64 = 3600;
const TRIES: u8 = 10;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn save(dir: &Path, name: &str, v: &impl Serialize) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let b = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    let f = dir.join(name);
    tls::private(&f, &b).map_err(|e| format!("{}: {e}", f.display()))?;
    // Lancé par root (« sudo strata-gate code »), le fichier reste au service.
    if let Ok(m) = std::fs::metadata(dir) {
        let _ = std::os::unix::fs::chown(&f, Some(m.uid()), Some(m.gid()));
    }
    Ok(())
}

pub fn cores(dir: &Path) -> Vec<Known> {
    std::fs::read(dir.join("cores.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn remember(dir: &Path, k: Known) -> Result<(), String> {
    let mut l = cores(dir);
    l.retain(|c| c.fingerprint != k.fingerprint);
    l.push(k);
    save(dir, "cores.json", &l)
}

pub fn forget(dir: &Path, fingerprint: &str) -> Result<(), String> {
    let mut l = cores(dir);
    l.retain(|c| c.fingerprint != fingerprint);
    save(dir, "cores.json", &l)
}

pub fn new_code(dir: &Path) -> Result<String, String> {
    let code = tls::new_code();
    save(dir, "code.json", &Code { code: code.clone(), until: now() + HOUR, left: TRIES })?;
    Ok(code)
}

/// Le code en cours, un essai en moins.
pub fn try_code(dir: &Path) -> Option<String> {
    let mut c: Code = serde_json::from_slice(&std::fs::read(dir.join("code.json")).ok()?).ok()?;
    if c.left == 0 || now() > c.until {
        return None;
    }
    c.left -= 1;
    save(dir, "code.json", &c).ok()?;
    Some(c.code)
}

pub fn spend_code(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("code.json"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_wears_out() {
        let d = std::env::temp_dir().join(format!("gate-store-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(try_code(&d), None);
        let c = new_code(&d).unwrap();
        assert_eq!(c.len(), 9);
        for _ in 0..TRIES {
            assert_eq!(try_code(&d).as_deref(), Some(c.as_str()));
        }
        assert_eq!(try_code(&d), None, "ten tries");
        new_code(&d).unwrap();
        spend_code(&d);
        assert_eq!(try_code(&d), None, "used once");
        remember(&d, Known { name: "a".into(), fingerprint: "1".into() }).unwrap();
        remember(&d, Known { name: "b".into(), fingerprint: "1".into() }).unwrap();
        assert_eq!(cores(&d), [Known { name: "b".into(), fingerprint: "1".into() }]);
        forget(&d, "1").unwrap();
        assert!(cores(&d).is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
