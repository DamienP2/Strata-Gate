//! Les Core reliés : la poignée de main, puis leurs demandes.
use crate::{out, ports, store, update, web, Gate};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU32, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::Duration,
};
use strata_gate_link::{flows::Flows, read, tls, write, Open, PortState, State, ToCore, ToGate, Want, VERSION};
use tokio::sync::mpsc;

/// Un Core relié.
pub struct Core {
    pub name: String,
    pub fingerprint: String,
    pub conn: quinn::Connection,
    pub flows: Arc<Flows>,
    /// Les messages vers lui.
    pub tx: mpsc::UnboundedSender<ToCore>,
    next: AtomicU32,
    open: Mutex<HashMap<strata_gate_link::Port, ports::Opened>>,
    /// Sa dernière demande : ce qui a été refusé est réessayé.
    want: tokio::sync::Mutex<Want>,
}

impl Core {
    pub fn tell(&self, m: ToCore) {
        let _ = self.tx.send(m);
    }
    /// Un numéro de flux ouvert par Gate : pair (ceux du Core sont impairs).
    pub fn flow_id(&self) -> u32 {
        self.next.fetch_add(2, Relaxed)
    }
}

#[derive(Default)]
pub struct Cores(Mutex<HashMap<String, Arc<Core>>>);

impl Cores {
    fn all(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Core>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub fn serve(g: Arc<Gate>, port: u16) -> Result<impl std::future::Future<Output = ()>, String> {
    let at = format!("[::]:{port}").parse().expect("address");
    let cfg = tls::server(&g.id)?;
    // Sans IPv6 sur la machine : IPv4 seul.
    let ep = quinn::Endpoint::server(cfg.clone(), at)
        .or_else(|_| quinn::Endpoint::server(cfg, ([0, 0, 0, 0], port).into()))
        .map_err(|e| format!("port UDP {port} : {e}"))?;
    Ok(async move {
        while let Some(inc) = ep.accept().await {
            // Une adresse qui n'est pas prouvée ne fait rien calculer.
            if !inc.remote_address_validated() {
                let _ = inc.retry();
                continue;
            }
            let g = g.clone();
            tokio::spawn(async move {
                let from = inc.remote_address();
                let Ok(Ok(c)) = tokio::time::timeout(Duration::from_secs(10), async { inc.await }).await else { return };
                if let Err(e) = core(g, c).await {
                    tracing::info!("{from} : {e}");
                }
            });
        }
    })
}

async fn core(g: Arc<Gate>, conn: quinn::Connection) -> Result<(), String> {
    let fingerprint = tls::peer(&conn).ok_or("no certificate")?;
    let (mut w, mut r) = tokio::time::timeout(Duration::from_secs(10), conn.accept_bi()).await.map_err(|_| "silent")?.map_err(|e| e.to_string())?;
    let hello = tokio::time::timeout(Duration::from_secs(10), read::<ToGate>(&mut r)).await.map_err(|_| "silent")?.map_err(|e| e.to_string())?;
    let ToGate::Hello { v, name, proof } = hello else { return Err("no hello".into()) };
    let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
    let answer = welcome(&g, &conn, &fingerprint, v, &name, proof).await;
    write(&mut w, &answer).await.map_err(|e| e.to_string())?;
    if let ToCore::Refused { why } = &answer {
        let _ = w.finish();
        let _ = tokio::time::timeout(Duration::from_secs(2), w.stopped()).await;
        return Err(format!("{name} refusé ({why})"));
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let me = Arc::new(Core {
        name,
        fingerprint: fingerprint.clone(),
        conn: conn.clone(),
        flows: Default::default(),
        tx,
        next: AtomicU32::new(2),
        open: Default::default(),
        want: Default::default(),
    });
    // Le même Core qui revient remplace sa liaison d'avant.
    let before = g.cores.all().insert(fingerprint.clone(), me.clone());
    if let Some(b) = before {
        b.conn.close(1u32.into(), b"replaced");
        release(&g, &b);
    }
    tracing::info!("{} relié depuis {}", me.name, conn.remote_address());
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if write(&mut w, &m).await.is_err() {
                break;
            }
        }
    });
    let datagrams = {
        let (c, f) = (conn.clone(), me.flows.clone());
        tokio::spawn(async move {
            while let Ok(d) = c.read_datagram().await {
                f.deliver(d).await;
            }
        })
    };
    let streams = tokio::spawn(streams(g.clone(), me.clone()));
    let state = tokio::spawn(state(g.clone(), me.clone()));
    let mut forgotten = false;
    while let Ok(m) = read::<ToGate>(&mut r).await {
        match m {
            ToGate::Want(want) => {
                let mut w = me.want.lock().await;
                *w = want;
                apply(&g, &me, w.clone()).await;
                me.tell(ToCore::State(now(&g, &me)));
            }
            ToGate::FlowOk { flow } => {
                if let Some(f) = me.flows.get(flow) {
                    f.go(&me.conn);
                }
            }
            ToGate::FlowEnd { flow } => {
                me.flows.remove(flow);
            }
            ToGate::Dial { flow, host, port } => {
                tokio::spawn(out::dial(g.clone(), me.clone(), flow, host, port));
            }
            ToGate::Forget => {
                forgotten = true;
                break;
            }
            ToGate::Hello { .. } => break,
        }
    }
    for t in [writer, datagrams, streams, state] {
        t.abort();
    }
    conn.close(0u32.into(), b"");
    {
        let mut all = g.cores.all();
        if all.get(&fingerprint).is_some_and(|c| Arc::ptr_eq(c, &me)) {
            all.remove(&fingerprint);
        }
    }
    release(&g, &me);
    if forgotten {
        store::forget(&g.dir, &fingerprint)?;
    }
    tracing::info!("{} {}", me.name, if forgotten { "oublié" } else { "n'est plus relié" });
    Ok(())
}

async fn welcome(g: &Arc<Gate>, conn: &quinn::Connection, fingerprint: &str, v: u32, name: &str, proof: Option<String>) -> ToCore {
    let no = |why: &str| ToCore::Refused { why: why.into() };
    if v != VERSION {
        return no("version");
    }
    let mine = match proof {
        Some(p) => {
            // Le calcul (argon2) ne bloque pas le relais.
            let (d, c, n) = (g.dir.clone(), conn.clone(), store::Known { name: name.into(), fingerprint: fingerprint.into() });
            let r = tokio::task::spawn_blocking(move || {
                let code = store::try_code(&d)?;
                if !tls::proven(&c, &code, tls::Side::Core, &p) {
                    return None;
                }
                let mine = tls::hex(tls::proof(&c, &code, tls::Side::Gate)?);
                store::remember(&d, n).map_err(|e| tracing::error!("{e}")).ok()?;
                store::spend_code(&d);
                Some(mine)
            })
            .await;
            match r {
                Ok(Some(m)) => Some(m),
                _ => return no("code"),
            }
        }
        None if store::cores(&g.dir).iter().any(|c| c.fingerprint == fingerprint) => None,
        None => return no("unknown"),
    };
    ToCore::Welcome { v: VERSION, version: env!("CARGO_PKG_VERSION").into(), system: update::SYSTEM.into(), proof: mine }
}

/// Ferme tout ce que ce Core avait ouvert.
fn release(g: &Arc<Gate>, me: &Arc<Core>) {
    me.open.lock().unwrap_or_else(|e| e.into_inner()).clear();
    g.web.release(me);
}

/// Met les ports et les noms en accord avec ce que le Core demande.
async fn apply(g: &Arc<Gate>, me: &Arc<Core>, want: Want) {
    web::apply(g, me, &want);
    let missing: Vec<_> = {
        let mut open = me.open.lock().unwrap_or_else(|e| e.into_inner());
        // Un port refusé est réessayé.
        open.retain(|p, o| want.ports.contains(p) && o.error.is_none());
        want.ports.into_iter().filter(|p| !open.contains_key(p)).collect()
    };
    for p in missing {
        let o = ports::open(g, me, &p).await;
        if let Some(e) = &o.error {
            tracing::warn!("port {} : {e}", p.port);
        }
        me.open.lock().unwrap_or_else(|e| e.into_inner()).insert(p, o);
    }
}

fn now(g: &Arc<Gate>, me: &Arc<Core>) -> State {
    let mut ports: Vec<PortState> = me
        .open
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(p, o)| PortState { id: p.id.clone(), udp: p.udp, port: p.port, error: o.error.clone() })
        .collect();
    ports.sort_by(|a, b| a.id.cmp(&b.id));
    State { version: env!("CARGO_PKG_VERSION").into(), webs: g.web.states(me), ports }
}

/// Dit l'état quand il change (un certificat arrivé), et retire les flux finis.
async fn state(g: Arc<Gate>, me: Arc<Core>) {
    let mut last = State::default();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        for flow in me.flows.sweep() {
            me.tell(ToCore::FlowEnd { flow, why: "idle".into() });
        }
        let mut s = now(&g, &me);
        if s.ports.iter().any(|p| p.error.is_some()) || s.webs.iter().any(|w| w.cert.is_empty()) {
            let w = me.want.lock().await;
            apply(&g, &me, w.clone()).await;
            s = now(&g, &me);
        }
        if s != last {
            me.tell(ToCore::State(s.clone()));
            last = s;
        }
    }
}

/// Les flux que le Core ouvre : aller chercher quelque chose dehors, ou une version neuve.
async fn streams(g: Arc<Gate>, me: Arc<Core>) {
    while let Ok((w, mut r)) = me.conn.accept_bi().await {
        let g = g.clone();
        tokio::spawn(async move {
            match tokio::time::timeout(Duration::from_secs(10), read::<Open>(&mut r)).await {
                Ok(Ok(Open::Connect { host, port })) => out::connect(&g, &host, port, w, r).await,
                Ok(Ok(Open::Program { version, size, sha256 })) => update::receive(&g, version, size, sha256, w, r).await,
                _ => {}
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use strata_gate_link::{flows, Opened, Port, Web};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn gate(dir: &std::path::Path, https: u16) -> Arc<Gate> {
        std::fs::create_dir_all(dir).unwrap();
        let id = tls::Identity::load(&dir.join("identity.pem")).unwrap();
        Arc::new(Gate { id, https, acme: false, private: true, guard: Default::default(), web: Default::default(), cores: Default::default(), dir: dir.into() })
    }

    async fn join(
        core: &tls::Identity,
        port: u16,
        pin: Option<String>,
        code: Option<&str>,
    ) -> (quinn::Connection, quinn::SendStream, quinn::RecvStream, ToCore) {
        let ep = quinn::Endpoint::client(([127, 0, 0, 1], 0).into()).unwrap();
        let c = ep.connect_with(tls::client(core, pin).unwrap(), ([127, 0, 0, 1], port).into(), "gate").unwrap().await.unwrap();
        let (mut w, mut r) = c.open_bi().await.unwrap();
        let proof = code.map(|k| tls::hex(tls::proof(&c, k, tls::Side::Core).unwrap()));
        write(&mut w, &ToGate::Hello { v: VERSION, name: "essai".into(), proof }).await.unwrap();
        let a = read(&mut r).await.unwrap();
        (c, w, r, a)
    }

    /// L'appairage, puis un port UDP, une page et une sortie : d'un bout à l'autre.
    #[tokio::test(flavor = "multi_thread")]
    async fn from_the_code_to_the_streams() {
        let dir = std::env::temp_dir().join(format!("gate-cores-{}", std::process::id()));
        let g = gate(&dir, 28443);
        tokio::spawn(serve(g.clone(), 27443).unwrap());
        tokio::spawn(web::serve(g.clone()).await.unwrap());
        let me = tls::Identity::load(&dir.join("core.pem")).unwrap();
        let refused = |why: &str| ToCore::Refused { why: why.into() };
        assert_eq!(join(&me, 27443, None, None).await.3, refused("unknown"));
        let code = store::new_code(&dir).unwrap();
        assert_eq!(join(&me, 27443, None, Some("AAAA-AAAA")).await.3, refused("code"));
        // Tapé en minuscules, sans le tiret.
        let (c, .., a) = join(&me, 27443, None, Some(&code.to_lowercase().replace('-', ""))).await;
        let ToCore::Welcome { proof: Some(p), .. } = a else { panic!("{a:?}") };
        assert!(tls::proven(&c, &code, tls::Side::Gate, &p) && !tls::proven(&c, "AAAA-AAAA", tls::Side::Gate, &p));
        let pin = tls::peer(&c).unwrap();
        assert_eq!(pin, g.id.fingerprint());
        assert_eq!(join(&me, 27443, None, Some(&code)).await.3, refused("code"), "a code is used once");
        // Reconnu ensuite, sans code ; un autre Gate ne l'est pas.
        let bad = quinn::Endpoint::client(([127, 0, 0, 1], 0).into()).unwrap();
        assert!(bad.connect_with(tls::client(&me, Some("00".into())).unwrap(), ([127, 0, 0, 1], 27443).into(), "gate").unwrap().await.is_err());
        let (c, mut w, mut r, a) = join(&me, 27443, Some(pin), None).await;
        assert!(matches!(a, ToCore::Welcome { proof: None, .. }), "{a:?}");

        let want = Want {
            webs: vec![Web { id: "call".into(), host: "call.gate.test".into() }],
            ports: vec![Port { id: "srt".into(), udp: true, port: 29004 }],
            ..Default::default()
        };
        write(&mut w, &ToGate::Want(want)).await.unwrap();
        let ToCore::State(s) = read(&mut r).await.unwrap() else { panic!() };
        assert_eq!((s.ports[0].error.clone(), s.webs[0].cert.as_str()), (None, "self"));

        // UDP : un gros paquet (deux datagrammes) arrive entier, et la réponse revient.
        let out = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        out.connect("127.0.0.1:29004").await.unwrap();
        let big: Vec<u8> = (0..1400).map(|i| i as u8).collect();
        out.send(&big).await.unwrap();
        let flow = loop {
            if let ToCore::Flow { flow, id, from } = read(&mut r).await.unwrap() {
                assert!(id == "srt" && from.starts_with("127.0.0.1:"));
                break flow;
            }
        };
        let there = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let mine = Arc::new(flows::bind(([127, 0, 0, 1], 0).into()).unwrap());
        let fs = Arc::new(Flows::default());
        let f = flows::Flow::new(flow, mine, there.local_addr().unwrap(), true);
        fs.add(f.clone());
        tokio::spawn(flows::back(f, c.clone(), fs.clone()));
        tokio::spawn({
            let c = c.clone();
            async move {
                while let Ok(d) = c.read_datagram().await {
                    fs.deliver(d).await;
                }
            }
        });
        write(&mut w, &ToGate::FlowOk { flow }).await.unwrap();
        let mut b = [0; 2000];
        let (n, back) = there.recv_from(&mut b).await.unwrap();
        assert_eq!(&b[..n], &big[..]);
        there.send_to(b"ok", back).await.unwrap();
        let n = tokio::time::timeout(Duration::from_secs(5), out.recv(&mut b)).await.unwrap().unwrap();
        assert_eq!(&b[..n], b"ok");

        // Une page : déchiffrée par Gate, portée au Core avec l'adresse du visiteur.
        let mut roots = rustls::ClientConfig::builder_with_provider(tls::crypto())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth();
        roots.dangerous().set_certificate_verifier(tls::any_server());
        let tcp = tokio::net::TcpStream::connect("127.0.0.1:28443").await.unwrap();
        let mut page = tokio_rustls::TlsConnector::from(Arc::new(roots)).connect("call.gate.test".try_into().unwrap(), tcp).await.unwrap();
        page.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        let (mut tw, mut tr) = c.accept_bi().await.unwrap();
        let Open::Web { id, from, turn } = read(&mut tr).await.unwrap() else { panic!() };
        assert!(id == "call" && !turn && from.starts_with("127.0.0.1:"));
        let n = tr.read(&mut b).await.unwrap().unwrap();
        assert!(b[..n].starts_with(b"GET / "));
        tw.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        tw.finish().unwrap();
        let mut said = String::new();
        let _ = page.read_to_string(&mut said).await;
        assert!(said.starts_with("HTTP/1.1 200"));

        // Aller chercher dehors.
        let far = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (mut cw, mut cr) = c.open_bi().await.unwrap();
        write(&mut cw, &Open::Connect { host: "127.0.0.1".into(), port: far.local_addr().unwrap().port() }).await.unwrap();
        let (mut s, _) = far.accept().await.unwrap();
        assert_eq!(read::<Opened>(&mut cr).await.unwrap().error, None);
        s.write_all(b"flux").await.unwrap();
        cr.read_exact(&mut b[..4]).await.unwrap();
        assert_eq!(&b[..4], b"flux");

        // Une version abîmée est refusée.
        let (mut pw, mut pr) = c.open_bi().await.unwrap();
        write(&mut pw, &Open::Program { version: "9.9.9".into(), size: 3, sha256: "00".into() }).await.unwrap();
        pw.write_all(b"abc").await.unwrap();
        assert!(read::<Opened>(&mut pr).await.unwrap().error.unwrap().contains("checksum"));
        assert!(!dir.join(update::PROGRAM).exists());

        // Oublié : il faut un nouveau code.
        write(&mut w, &ToGate::Forget).await.unwrap();
        c.closed().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(store::cores(&dir).is_empty() && g.web.states_all() == 0);
        assert!(tokio::net::UdpSocket::bind("0.0.0.0:29004").await.is_ok(), "the port is closed");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
