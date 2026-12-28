//! Ce qu'un Core va chercher dehors.
use crate::{cores::Core, Gate};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use strata_gate_link::{flows, write, Opened, ToCore};
use tokio::net::TcpStream;

/// Une adresse d'Internet. Le reste (cette machine, la DMZ, un réseau privé) est refusé : une
/// adresse donnée par un partenaire ne doit pas mener aux voisins de Gate.
pub fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => {
            let [x, y, ..] = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_multicast()
                || a.is_broadcast()
                || a.is_documentation()
                || x == 0
                || x >= 240
                || (x == 100 && (64..128).contains(&y))
                || (x == 198 && (y == 18 || y == 19)))
        }
        // 2000::/3 : les seules adresses IPv6 d'Internet.
        IpAddr::V6(a) => a.segments()[0] & 0xe000 == 0x2000,
    }
}

async fn find(g: &Gate, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let host = host.trim_matches(['[', ']']);
    let l: Vec<SocketAddr> = tokio::time::timeout(Duration::from_secs(8), tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| format!("{host}: no answer from the DNS"))?
        .map_err(|_| format!("{host}: unknown name"))?
        .collect();
    let ok: Vec<SocketAddr> = l.into_iter().filter(|a| g.private || public(a.ip())).collect();
    if ok.is_empty() {
        return Err(format!("{host}: private address refused"));
    }
    Ok(ok)
}

pub async fn connect(g: &Arc<Gate>, host: &str, port: u16, mut w: quinn::SendStream, r: quinn::RecvStream) {
    let r2 = async {
        let mut why = String::new();
        for a in find(g, host, port).await? {
            match tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(a)).await {
                Ok(Ok(s)) => return Ok(s),
                Ok(Err(e)) => why = format!("{host}:{port}: {e}"),
                Err(_) => why = format!("{host}:{port}: no answer"),
            }
        }
        Err(why)
    };
    match r2.await {
        Ok(mut s) => {
            let _ = s.set_nodelay(true);
            if write(&mut w, &Opened { error: None }).await.is_ok() {
                let _ = tokio::io::copy_bidirectional(&mut s, &mut tokio::io::join(r, w)).await;
            }
        }
        Err(e) => {
            let _ = write(&mut w, &Opened { error: Some(e) }).await;
            let _ = w.finish();
        }
    }
}

pub async fn dial(g: Arc<Gate>, me: Arc<Core>, flow: u32, host: String, port: u16) {
    let r = async {
        let a = find(&g, &host, port).await?.remove(0);
        let any: SocketAddr = if a.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
        let s = Arc::new(flows::bind(any).map_err(|e| e.to_string())?);
        Ok::<_, String>(flows::Flow::new(flow, s, a, true))
    };
    match r.await {
        Ok(f) => {
            me.flows.add(f.clone());
            me.tell(ToCore::FlowOk { flow });
            flows::back(f, me.conn.clone(), me.flows.clone()).await;
        }
        Err(why) => me.tell(ToCore::FlowEnd { flow, why }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_internet() {
        for a in ["8.8.8.8", "91.121.4.7", "2a01:e0a::1", "::ffff:8.8.8.8"] {
            assert!(public(a.parse().unwrap()), "{a}");
        }
        for a in [
            "127.0.0.1",
            "10.1.1.200",
            "192.168.1.1",
            "172.20.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "239.1.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "::7f00:1",
        ] {
            assert!(!public(a.parse().unwrap()), "{a}");
        }
    }
}
