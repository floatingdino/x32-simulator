//! UDP socket and threads around [`Service`]: a receive thread (one datagram -> replies) and a
//! tick thread (subscription blobs every `50 ms x tf`, `/xremote` change pushes, expiry).
//! Threading follows wing-simulator wing-proto `osc/server.rs` @ 957b406, but store changes
//! reach the network through the lock-free [`ChangeFeed`] instead of an unbounded channel.
//!
//! Both threads are network threads: nothing here runs on, or blocks, the audio engine.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use x32_model::ParamStore;

use crate::osc::MAX_PACKET;
use crate::service::{ChangeFeed, Identity, Packet, Service, ServiceConfig};
use crate::X32_OSC_PORT;

/// Tick thread period (change-push latency; subscription timing jitter).
const TICK_PERIOD: Duration = Duration::from_millis(5);

/// Server configuration.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Address to bind (default `0.0.0.0:10023` so broadcast `/xinfo` arrives; tests use port 0).
    pub bind: SocketAddrV4,
    /// Console name (`/xinfo`, `/status`, `/-prefs/name`).
    pub name: String,
    /// IP reported by `/xinfo` and `/status`; default: the bound address, or the interface the
    /// OS routes off-host traffic through.
    pub advertise_ip: Option<Ipv4Addr>,
    pub model: String,
    pub firmware: String,
    pub service: ServiceConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let id = Identity::default();
        ServerConfig {
            bind: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, X32_OSC_PORT),
            name: id.name,
            advertise_ip: None,
            model: id.model,
            firmware: id.firmware,
            service: ServiceConfig::default(),
        }
    }
}

/// The change feed, registered on the store before it is shared.
pub struct Attachment(Arc<ChangeFeed>);

impl Attachment {
    /// Register the change hook on `store` (call before wrapping it in an `Arc`).
    pub fn attach(store: &mut ParamStore) -> Attachment {
        Attachment(ChangeFeed::attach(store))
    }
}

/// The local IPv4 address used for off-host traffic (no packet is sent), else loopback.
pub fn detect_ip() -> Ipv4Addr {
    let probe = || -> io::Result<SocketAddr> {
        let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        s.connect((Ipv4Addr::new(10, 255, 255, 255), 1))?;
        s.local_addr()
    };
    match probe() {
        Ok(SocketAddr::V4(a)) if !a.ip().is_unspecified() => *a.ip(),
        _ => Ipv4Addr::LOCALHOST,
    }
}

/// A bound, not yet running server.
pub struct Server {
    sock: UdpSocket,
    svc: Arc<Service>,
}

impl Server {
    pub fn bind(store: Arc<ParamStore>, att: Attachment, cfg: ServerConfig) -> io::Result<Server> {
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        s.set_reuse_address(true)?;
        s.bind(&SocketAddr::V4(cfg.bind).into())?;
        let ip = cfg.advertise_ip.unwrap_or_else(|| {
            if cfg.bind.ip().is_unspecified() {
                detect_ip()
            } else {
                *cfg.bind.ip()
            }
        });
        let ident = Identity {
            name: cfg.name,
            ip,
            model: cfg.model,
            firmware: cfg.firmware,
        };
        Ok(Server {
            sock: s.into(),
            svc: Arc::new(Service::new(store, att.0, ident, cfg.service)),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }

    pub fn service(&self) -> &Arc<Service> {
        &self.svc
    }

    /// Serve on background threads until the handle is stopped or dropped.
    pub fn spawn(self) -> io::Result<ServerHandle> {
        let addr = self.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicU64::new(0));
        let tick_sock = self.sock.try_clone()?;
        self.sock
            .set_read_timeout(Some(Duration::from_millis(100)))?;

        let (stop_a, req_a, svc_a, sock_a) =
            (stop.clone(), requests.clone(), self.svc.clone(), self.sock);
        let rx = std::thread::Builder::new()
            .name("x32-osc".into())
            .spawn(move || {
                let mut buf = vec![0u8; 65536];
                let mut out = Vec::new();
                while !stop_a.load(Ordering::Relaxed) {
                    let (n, from) = match sock_a.recv_from(&mut buf) {
                        Ok(x) => x,
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                            ) =>
                        {
                            continue
                        }
                        // e.g. ICMP port unreachable reported on Windows: keep serving
                        Err(_) => continue,
                    };
                    if n > MAX_PACKET {
                        continue;
                    }
                    req_a.fetch_add(1, Ordering::Relaxed);
                    svc_a.handle(&buf[..n], from, Instant::now(), &mut out);
                    send_all(&sock_a, &mut out);
                }
            })?;

        let (stop_b, svc_b) = (stop.clone(), self.svc.clone());
        let tick = std::thread::Builder::new()
            .name("x32-osc-tick".into())
            .spawn(move || {
                let mut out = Vec::new();
                while !stop_b.load(Ordering::Relaxed) {
                    svc_b.tick(Instant::now(), &mut out);
                    send_all(&tick_sock, &mut out);
                    std::thread::sleep(TICK_PERIOD);
                }
            })?;

        Ok(ServerHandle {
            stop,
            requests,
            addr,
            svc: self.svc,
            threads: vec![rx, tick],
        })
    }
}

fn send_all(sock: &UdpSocket, out: &mut Vec<Packet>) {
    for p in out.drain(..) {
        let _ = sock.send_to(&p.data, p.to);
    }
}

/// Handle to a running server; stops it on drop.
pub struct ServerHandle {
    stop: Arc<AtomicBool>,
    requests: Arc<AtomicU64>,
    addr: SocketAddr,
    svc: Arc<Service>,
    threads: Vec<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn service(&self) -> &Arc<Service> {
        &self.svc
    }

    /// Datagrams received so far.
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}
