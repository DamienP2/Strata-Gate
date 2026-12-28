//! Les ports ouverts vers Internet, et les limites par adresse.
use crate::{cores::Core, Gate};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Instant,
};
use strata_gate_link::{flows, write, Open, Port, ToCore};
use tokio::{net::TcpListener, task::JoinHandle};

/// Un port demandé : ouvert (sa tâche), ou pourquoi il ne l'est pas. Lâché, il se ferme.
pub struct Opened {
    pub error: Option<String>,
    task: Option<JoinHandle<()>>,
    udp: Option<(Arc<tokio::net::UdpSocket>, Arc<flows::Flows>)>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
        if let Some((s, f)) = &self.udp {
            f.close(s);
        }
    }
}

pub async fn open(g: &Arc<Gate>, me: &Arc<Core>, p: &Port) -> Opened {
    let r = if p.port < 1024 {
        Err("reserved port".into())
    } else if p.udp {
        udp(g, me, p)
    } else {
        tcp(g, me, p).await.map(|t| (t, None))
    };
    match r {
        Ok((t, udp)) => Opened { error: None, task: Some(t), udp: udp.map(|s| (s, me.flows.clone())) },
        Err(e) => Opened { error: Some(e), task: None, udp: None },
    }
}

type Udp = (JoinHandle<()>, Option<Arc<tokio::net::UdpSocket>>);

fn udp(g: &Arc<Gate>, me: &Arc<Core>, p: &Port) -> Result<Udp, String> {
    let s = flows::bind(([0u16; 8], p.port).into()).or_else(|_| flows::bind(([0, 0, 0, 0], p.port).into())).map_err(|e| e.to_string())?;
    let (g, core, id) = (g.clone(), me.clone(), p.id.clone());
    let admit = move |a: SocketAddr| {
        if core.flows.len() >= 2000 || !g.guard.allow(a.ip()) {
            return None;
        }
        let flow = core.flow_id();
        core.tell(ToCore::Flow { flow, id: id.clone(), from: plain(a).to_string() });
        Some(flow)
    };
    let s = Arc::new(s);
    Ok((tokio::spawn(flows::listen(s.clone(), me.conn.clone(), me.flows.clone(), admit)), Some(s)))
}

async fn tcp(g: &Arc<Gate>, me: &Arc<Core>, p: &Port) -> Result<JoinHandle<()>, String> {
    let l = listener(p.port).await?;
    let (g, me, id) = (g.clone(), me.clone(), p.id.clone());
    Ok(tokio::spawn(async move {
        loop {
            let Ok((s, from)) = l.accept().await else {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            };
            let Some(seat) = g.guard.sit(from.ip()) else { continue };
            let _ = s.set_nodelay(true);
            let (conn, open) = (me.conn.clone(), Open::Tcp { id: id.clone(), from: plain(from).to_string() });
            tokio::spawn(async move {
                let _seat = seat;
                let _ = carry(&conn, open, s).await;
            });
        }
    }))
}

pub async fn listener(port: u16) -> Result<TcpListener, String> {
    match TcpListener::bind(SocketAddr::from(([0u16; 8], port))).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await.map_err(|e| e.to_string()),
    }
}

/// Porte une connexion jusqu'au Core, dans son propre flux.
pub async fn carry(c: &quinn::Connection, open: Open, mut s: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) -> std::io::Result<()> {
    let (mut w, r) = c.open_bi().await?;
    write(&mut w, &open).await?;
    let mut far = tokio::io::join(r, w);
    tokio::io::copy_bidirectional(&mut s, &mut far).await.map(|_| ())
}

/// Une adresse IPv4 reçue par un port IPv6 redevient une adresse IPv4.
pub fn plain(a: SocketAddr) -> SocketAddr {
    SocketAddr::new(a.ip().to_canonical(), a.port())
}

/// Une même adresse ne prend pas tout : ses connexions ouvertes, et celles qu'elle ouvre.
#[derive(Default)]
pub struct Guard(Arc<Mutex<HashMap<IpAddr, Seen>>>);

struct Seen {
    open: usize,
    /// Un seau de jetons : `BURST` d'avance, `RATE` par seconde.
    tokens: f64,
    at: Instant,
}
const OPEN: usize = 256;
const BURST: f64 = 200.0;
const RATE: f64 = 20.0;
const ADDRESSES: usize = 50_000;

/// Une connexion ouverte, rendue quand elle se ferme.
pub struct Seat(Arc<Mutex<HashMap<IpAddr, Seen>>>, IpAddr);

impl Drop for Seat {
    fn drop(&mut self) {
        if let Some(s) = self.0.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&self.1) {
            s.open = s.open.saturating_sub(1);
        }
    }
}

impl Guard {
    pub fn allow(&self, ip: IpAddr) -> bool {
        self.take(ip, 0)
    }

    pub fn sit(&self, ip: IpAddr) -> Option<Seat> {
        self.take(ip, 1).then(|| Seat(self.0.clone(), ip.to_canonical()))
    }

    fn take(&self, ip: IpAddr, seats: usize) -> bool {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > ADDRESSES {
            m.retain(|_, s| s.open > 0 || s.at.elapsed().as_secs() < 60);
            if m.len() > ADDRESSES {
                return false;
            }
        }
        let s = m.entry(ip.to_canonical()).or_insert(Seen { open: 0, tokens: BURST, at: Instant::now() });
        s.tokens = (s.tokens + s.at.elapsed().as_secs_f64() * RATE).min(BURST);
        s.at = Instant::now();
        if s.tokens < 1.0 || s.open + seats > OPEN {
            return false;
        }
        s.tokens -= 1.0;
        s.open += seats;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_does_not_take_everything() {
        let g = Guard::default();
        let (a, b): (IpAddr, IpAddr) = ("192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap());
        let seats: Vec<_> = (0..300).filter_map(|_| g.sit(a)).collect();
        assert!((200..=201).contains(&seats.len()), "{}", seats.len());
        assert!(g.sit(b).is_some(), "the others still come in");
        drop(seats);
        assert_eq!(g.0.lock().unwrap()[&a].open, 0);
        assert_eq!(plain("[::ffff:192.0.2.1]:5".parse().unwrap()).to_string(), "192.0.2.1:5");
    }
}
