//! Une version neuve, donnée par le Core : Gate n'a besoin ni de GitHub ni d'une clé.
//!
//! Le fichier reçu est vérifié (sa taille, son empreinte, la version qu'il dit être) et
//! prend la place de l'ancien, puis Gate s'arrête : le service repart sur la version neuve.
use crate::Gate;
use std::{os::unix::fs::PermissionsExt, sync::Arc, time::Duration};
use strata_gate_link::{tls, write, Opened};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Le programme que lance le service, dans le dossier de Gate (il n'est jamais lancé en root).
pub const PROGRAM: &str = "bin/strata-gate";

/// Celui des programmes publiés qui tourne ici.
pub const SYSTEM: &str = if cfg!(target_os = "macos") { "macos-universal" } else { "linux-x86_64" };

pub async fn receive(g: &Arc<Gate>, version: String, size: u64, sha256: String, mut w: quinn::SendStream, r: quinn::RecvStream) {
    let r = take(g, &version, size, &sha256, r).await;
    let ok = r.is_ok();
    let _ = write(&mut w, &Opened { error: r.err() }).await;
    let _ = w.finish();
    let _ = tokio::time::timeout(Duration::from_secs(5), w.stopped()).await;
    if ok {
        tracing::info!("version {version} reçue, redémarrage");
        std::process::exit(0);
    }
}

async fn take(g: &Arc<Gate>, version: &str, size: u64, sha256: &str, r: quinn::RecvStream) -> Result<(), String> {
    if size == 0 || size > 200 << 20 {
        return Err("unexpected size".into());
    }
    let tmp = g.dir.join("strata-gate.part");
    let e = |e: std::io::Error| e.to_string();
    let mut f = tokio::fs::File::create(&tmp).await.map_err(e)?;
    let mut sum = ring::digest::Context::new(&ring::digest::SHA256);
    let (mut r, mut b, mut n) = (r.take(size), vec![0; 64 << 10], 0u64);
    loop {
        let k = tokio::time::timeout(Duration::from_secs(30), r.read(&mut b)).await.map_err(|_| "interrupted")?.map_err(e)?;
        if k == 0 {
            break;
        }
        sum.update(&b[..k]);
        f.write_all(&b[..k]).await.map_err(e)?;
        n += k as u64;
    }
    f.sync_all().await.map_err(e)?;
    drop(f);
    if n != size || !tls::hex(sum.finish()).eq_ignore_ascii_case(sha256) {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err("the file does not match its checksum".into());
    }
    tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).await.map_err(e)?;
    let p = tmp.clone();
    let said = tokio::task::spawn_blocking(move || std::process::Command::new(p).arg("--version").output()).await.map_err(|e| e.to_string())?.map_err(e)?;
    if String::from_utf8_lossy(&said.stdout).trim() != format!("strata-gate {version}") {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err("the new version does not start".into());
    }
    let to = g.dir.join(PROGRAM);
    tokio::fs::create_dir_all(to.parent().unwrap_or(&g.dir)).await.map_err(e)?;
    tokio::fs::rename(&tmp, to).await.map_err(e)
}
