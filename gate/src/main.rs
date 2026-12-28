//! Strata Gate : posé dans la DMZ, il reçoit ce qui vient d'Internet et le transporte jusqu'à Strata
//! Core par la liaison que le Core a ouverte. Il ne décide de rien et ne garde rien : ses propres
//! certificats, l'empreinte des Core reconnus, c'est tout.
mod cores;
mod out;
mod ports;
mod store;
mod update;
mod web;

use std::{path::PathBuf, sync::Arc};

pub struct Gate {
    pub dir: PathBuf,
    pub id: strata_gate_link::tls::Identity,
    pub https: u16,
    /// Let's Encrypt : non dans les essais.
    pub acme: bool,
    /// Aller chercher aussi sur des adresses privées (un partenaire relié par un VPN, un essai).
    pub private: bool,
    pub guard: ports::Guard,
    pub web: web::Hosts,
    pub cores: cores::Cores,
}

/// Le dossier de Gate, s'il n'est pas dit.
#[cfg(not(target_os = "macos"))]
const DATA: &str = "/var/lib/strata-gate";
#[cfg(target_os = "macos")]
const DATA: &str = "/Library/Application Support/Strata Gate";

const HELP: &str = "strata-gate — le relais entre Internet et Strata Core

  strata-gate run      démarre le relais (fait par le service)
  strata-gate code     donne un code pour relier un Core (valable une heure)
  strata-gate status   montre les Core reconnus

  --data <dossier>     le dossier de Gate
  --link <port>        le port UDP où les Core se relient (7443)
  --https <port>       le port des pages (443)
  --private            autorise les adresses privées pour ce qu'un Core va chercher";

fn main() {
    let mut a = std::env::args().skip(1);
    let (mut what, mut dir) = (String::new(), PathBuf::from(DATA));
    let (mut link, mut https, mut private) = (strata_gate_link::PORT, 443, false);
    let port = |v: Option<String>| v.and_then(|v| v.parse::<u16>().ok()).unwrap_or_else(|| stop("un numéro de port est attendu"));
    while let Some(x) = a.next() {
        match x.as_str() {
            "--data" => dir = a.next().map(PathBuf::from).unwrap_or_else(|| stop("--data demande un dossier")),
            "--link" => link = port(a.next()),
            "--https" => https = port(a.next()),
            "--private" => private = true,
            "--version" | "-V" => return println!("strata-gate {}", env!("CARGO_PKG_VERSION")),
            "run" | "code" | "status" if what.is_empty() => what = x,
            _ => return println!("{HELP}"),
        }
    }
    if matches!(what.as_str(), "run" | "code") {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            stop(&format!("{} : {e}", dir.display()));
        }
    }
    let r = match what.as_str() {
        "run" => run(dir, link, https, private),
        "code" => store::new_code(&dir).map(|c| println!("{c}")),
        "status" => {
            println!("strata-gate {}", env!("CARGO_PKG_VERSION"));
            for c in store::cores(&dir) {
                println!("relié à {} ({}…)", c.name, &c.fingerprint[..16.min(c.fingerprint.len())]);
            }
            Ok(())
        }
        _ => return println!("{HELP}"),
    };
    if let Err(e) = r {
        stop(&e);
    }
}

fn stop(why: &str) -> ! {
    eprintln!("✗ {why}");
    std::process::exit(1)
}

#[tokio::main]
async fn run(dir: PathBuf, link: u16, https: u16, private: bool) -> Result<(), String> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,rustls_acme=warn".into()))
        .with_ansi(false)
        .init();
    let id = strata_gate_link::tls::Identity::load(&dir.join("identity.pem")).map_err(|e| e.to_string())?;
    let g = Arc::new(Gate {
        id,
        https,
        acme: std::env::var("STRATA_GATE_ACME").as_deref() != Ok("off"),
        private,
        guard: Default::default(),
        web: Default::default(),
        cores: Default::default(),
        dir,
    });
    let http = web::serve(g.clone()).await?;
    let cores = cores::serve(g.clone(), link)?;
    tracing::info!("strata-gate {} : liaison sur le port UDP {link}, pages sur le port {https}", env!("CARGO_PKG_VERSION"));
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|e| e.to_string())?;
    tokio::select! {
        _ = http => Err("le port des pages s'est fermé".into()),
        _ = cores => Err("le port de liaison s'est fermé".into()),
        _ = term.recv() => Ok(()),
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}
