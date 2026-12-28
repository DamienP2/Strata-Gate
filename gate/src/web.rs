//! Les pages : le port 443. Un nom demandé par un Core a son certificat (Let's Encrypt) ; la
//! connexion est déchiffrée ici puis portée jusqu'au Core, qui vérifie tout. Un nom inconnu n'a pas
//! de réponse.
use crate::{cores::Core, ports, Gate};
use futures_util::StreamExt;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use strata_gate_link::{Open, Want, WebState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Host {
    id: String,
    email: String,
    core: Arc<Core>,
    /// Auto-signé, en attendant le vrai.
    own: Arc<rustls::ServerConfig>,
    acme: Option<Acme>,
    state: Arc<Mutex<WebState>>,
}

struct Acme {
    config: Arc<rustls::ServerConfig>,
    challenge: Arc<rustls::ServerConfig>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Acme {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Les noms servis.
#[derive(Default)]
pub struct Hosts(Mutex<HashMap<String, Host>>, Mutex<Vec<(String, WebState)>>);

impl Hosts {
    fn all(&self) -> std::sync::MutexGuard<'_, HashMap<String, Host>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn refused(&self) -> std::sync::MutexGuard<'_, Vec<(String, WebState)>> {
        self.1.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn release(&self, c: &Arc<Core>) {
        self.all().retain(|_, h| !Arc::ptr_eq(&h.core, c));
    }
    #[cfg(test)]
    pub fn states_all(&self) -> usize {
        self.all().len()
    }
    pub fn states(&self, c: &Arc<Core>) -> Vec<WebState> {
        let mut l: Vec<WebState> =
            self.all().values().filter(|h| Arc::ptr_eq(&h.core, c)).map(|h| h.state.lock().unwrap_or_else(|e| e.into_inner()).clone()).collect();
        l.extend(self.refused().iter().filter(|(f, _)| *f == c.fingerprint).map(|(_, s)| s.clone()));
        l.sort_by(|a, b| a.id.cmp(&b.id));
        l
    }
}

fn good_name(h: &str) -> bool {
    h.len() <= 253
        && h.contains('.')
        && h.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
}

/// Met les noms de ce Core en accord avec sa demande (appelé dans tokio).
pub fn apply(g: &Arc<Gate>, me: &Arc<Core>, want: &Want) {
    let mut all = g.web.all();
    let mut refused = g.web.refused();
    refused.retain(|(f, _)| *f != me.fingerprint);
    all.retain(|name, h| !Arc::ptr_eq(&h.core, me) || (h.email == want.email && want.webs.iter().any(|w| w.host == *name && w.id == h.id)));
    for w in &want.webs {
        let mut no =
            |why: String| refused.push((me.fingerprint.clone(), WebState { id: w.id.clone(), host: w.host.clone(), error: Some(why), ..Default::default() }));
        if !good_name(&w.host) {
            no("not a domain name".into());
            continue;
        }
        if let Some(h) = all.get(&w.host) {
            if !Arc::ptr_eq(&h.core, me) {
                no(format!("already used by {}", h.core.name));
            }
            continue;
        }
        let own = match self_signed(&w.host) {
            Ok(c) => c,
            Err(e) => {
                no(e);
                continue;
            }
        };
        let state = Arc::new(Mutex::new(WebState { id: w.id.clone(), host: w.host.clone(), cert: "self".into(), ..Default::default() }));
        let acme = g.acme.then(|| acme(g, &w.host, &want.email, state.clone()));
        all.insert(w.host.clone(), Host { id: w.id.clone(), email: want.email.clone(), core: me.clone(), own, acme, state });
    }
}

fn self_signed(host: &str) -> Result<Arc<rustls::ServerConfig>, String> {
    let ck = rcgen::generate_simple_self_signed(vec![host.to_string()]).map_err(|e| e.to_string())?;
    let key = PrivateKeyDer::try_from(ck.signing_key.serialize_der())?;
    let mut c = rustls::ServerConfig::builder_with_provider(strata_gate_link::tls::crypto())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(ck.cert.der().to_vec())], key)
        .map_err(|e| e.to_string())?;
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(c))
}

fn acme(g: &Arc<Gate>, host: &str, email: &str, st: Arc<Mutex<WebState>>) -> Acme {
    // Un nom par dossier : son échéance s'y lit.
    let dir = g.dir.join("acme").join(host);
    let _ = std::fs::create_dir_all(&dir);
    let mut cfg = rustls_acme::AcmeConfig::new([host.to_string()]).cache(rustls_acme::caches::DirCache::new(dir.clone())).directory_lets_encrypt(true);
    if !email.is_empty() {
        cfg = cfg.contact_push(format!("mailto:{email}"));
    }
    let mut s = cfg.state();
    let (config, challenge) = (s.default_rustls_config(), s.challenge_rustls_config());
    let host = host.to_string();
    let task = tokio::spawn(async move {
        use rustls_acme::EventOk::*;
        while let Some(e) = s.next().await {
            let mut st = st.lock().unwrap_or_else(|e| e.into_inner());
            match e {
                Ok(DeployedCachedCert | DeployedNewCert | CertCacheStore) => {
                    st.cert = "acme".into();
                    st.until = until(&dir);
                    st.error = None;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("certificat de {host} : {e}");
                    st.error = Some(e.to_string());
                }
            }
        }
    });
    Acme { config, challenge, task }
}

/// L'échéance du certificat gardé dans ce dossier.
fn until(dir: &std::path::Path) -> Option<i64> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|f| std::fs::read(f.ok()?.path()).ok())
        .filter_map(|b| {
            let (_, pem) = x509_parser::pem::parse_x509_pem(b.get(find(&b, b"-----BEGIN CERTIFICATE")?..)?).ok()?;
            Some(pem.parse_x509().ok()?.validity().not_after.timestamp())
        })
        .max()
}

fn find(b: &[u8], x: &[u8]) -> Option<usize> {
    b.windows(x.len()).position(|w| w == x)
}

pub async fn serve(g: Arc<Gate>) -> Result<impl std::future::Future<Output = ()>, String> {
    let l = ports::listener(g.https).await.map_err(|e| format!("port {} : {e}", g.https))?;
    Ok(async move {
        loop {
            let Ok((s, from)) = l.accept().await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Some(seat) = g.guard.sit(from.ip()) else { continue };
            let g = g.clone();
            tokio::spawn(async move {
                let _seat = seat;
                let _ = connection(g, s, ports::plain(from).to_string()).await;
            });
        }
    })
}

async fn connection(g: Arc<Gate>, s: tokio::net::TcpStream, from: String) -> std::io::Result<()> {
    let _ = s.set_nodelay(true);
    let limit = Duration::from_secs(10);
    let hs = tokio::time::timeout(limit, tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), s)).await??;
    let (cfg, challenge, id, core) = {
        let hello = hs.client_hello();
        let all = g.web.all();
        let Some(h) = hello.server_name().and_then(|n| all.get(&n.to_ascii_lowercase())) else { return Ok(()) };
        match &h.acme {
            Some(a) if rustls_acme::is_tls_alpn_challenge(&hello) => (a.challenge.clone(), true, String::new(), h.core.clone()),
            Some(a) if h.state.lock().unwrap_or_else(|e| e.into_inner()).cert == "acme" => (a.config.clone(), false, h.id.clone(), h.core.clone()),
            _ => (h.own.clone(), false, h.id.clone(), h.core.clone()),
        }
    };
    let mut s = tokio::time::timeout(limit, hs.into_stream(cfg)).await??;
    if challenge {
        return s.shutdown().await;
    }
    // Le premier octet dit si c'est du TURN (le média d'un appel, quand l'UDP est bloqué) ou une page.
    let mut head = [0; 4096];
    let n = tokio::time::timeout(Duration::from_secs(20), s.read(&mut head)).await??;
    if n == 0 {
        return Ok(());
    }
    let (r, w) = tokio::io::split(s);
    let whole = tokio::io::join(std::io::Cursor::new(head[..n].to_vec()).chain(r), w);
    ports::carry(&core.conn, Open::Web { id, from, turn: head[0] <= 1 }, whole).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(good_name("call.gate.exemple.fr"));
        for h in ["localhost", "Call.x.fr", "a..b", "../x.y", "a/b.c", ""] {
            assert!(!good_name(h), "{h}");
        }
        assert!(self_signed("call.gate.exemple.fr").is_ok());
    }
}
