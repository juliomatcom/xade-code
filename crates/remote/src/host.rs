//! `str0m` host driver: one DataChannel (`"xade-v1"`, negotiated, id 0) between the desktop
//! and one browser, gated by the user's approval of the 4-digit code.
//!
//! The host uses str0m's direct API, so no SDP is parsed on this side: the offer payload
//! carries the credentials and the answer payload supplies the peer's. The browser gets
//! equivalent SDPs from [`crate::sdp`].

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use str0m::channel::{ChannelConfig, ChannelId};
use str0m::config::Fingerprint;
use str0m::ice::IceCreds;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::chunk::{Chunker, Reassembler};
use crate::payload::{AnswerPayload, OfferPayload};
use crate::proto::{ClientMsg, HostMsg};
use crate::stun::{
    binding_request, discover_srflx, is_public, parse_binding_response, random_txn,
    DEFAULT_STUN_SERVER,
};
use crate::{sas_code, RemoteError};

pub const CHANNEL_LABEL: &str = "xade-v1";
/// Negotiated (out-of-band) stream id; the browser creates it with `negotiated: true, id: 0`.
pub const CHANNEL_ID: u16 = 0;
/// How long the public-address lookup may delay the QR code.
const STUN_WAIT: Duration = Duration::from_millis(800);
/// How long the QR accepts an answer from the relay worker.
pub const PAIR_TTL: Duration = Duration::from_secs(60);
/// How long a pasted answer is accepted. Longer than the QR's [`PAIR_TTL`]: pairing over mobile
/// data means copying the answer across devices, and a pasted answer carries no token.
pub const MANUAL_TTL: Duration = Duration::from_secs(180);
/// While waiting for an answer, and for as long as a phone may reconnect, the public address is
/// re-asked this often so the router keeps the mapping and a change is noticed.
const SRFLX_REFRESH: Duration = Duration::from_secs(20);
/// Datagrams read while waiting for an answer are kept (up to this many) and handed to the
/// connection once it exists: they are the phone's first checks, and with its LAN address hidden
/// behind mDNS they are the only way the host learns where the phone is.
const EARLY_MAX: usize = 64;

/// How often `str0m` emits `Event::PeerStats` for live latency and throughput metrics.
const STATS_INTERVAL: Duration = Duration::from_secs(2);

/// Live transport metrics for an active Remote Relay peer, updated periodically from `str0m`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkMetrics {
    /// Most recent ICE round-trip time, if measured.
    pub rtt: Option<Duration>,
    /// Total bytes sent to the phone over this sharing session.
    pub bytes_tx: u64,
    /// Total bytes received from the phone over this sharing session.
    pub bytes_rx: u64,
    /// Recent outbound rate in bytes per second.
    pub tx_bps: u64,
    /// Recent inbound rate in bytes per second.
    pub rx_bps: u64,
    /// `Some(true)` on a private LAN/loopback path, `Some(false)` over WAN/mobile.
    pub is_lan: Option<bool>,
    /// The phone's address on the active path.
    pub peer: Option<SocketAddr>,
    /// Number of reconnects completed during this sharing session.
    pub reconnects: u32,
}

fn is_lan_addr(addr: SocketAddr) -> bool {
    match addr {
        SocketAddr::V4(v4) => {
            v4.ip().is_private() || v4.ip().is_loopback() || v4.ip().is_link_local()
        }
        SocketAddr::V6(v6) => {
            let first = v6.ip().segments()[0];
            v6.ip().is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// How far the first connection to an answering phone has come, for the desktop to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkStage {
    /// Checking every address; nothing heard from the phone yet.
    Searching = 0,
    /// The phone's checks arrive: it is reachable.
    PhoneReached = 1,
    /// A network path works; the encrypted session is being set up.
    Securing = 2,
}
const WRITE_RETRY: Duration = Duration::from_millis(5);
/// A rejected datagram is logged at most this often.
const INPUT_WARN_EVERY: Duration = Duration::from_secs(10);
const MAX_IDLE: Duration = Duration::from_millis(100);
/// How often the desktop sends a STUN Binding Indication to the phone's last address while
/// parked (`Reconnecting`) or `IceConnectionState::Disconnected` to keep NAT pinholes open.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// How long a half-open peer may stay `IceConnectionState::Disconnected` while reconnect is
/// enabled before the desktop shows `Reconnecting` and stops sending app traffic.
const PAUSE_AFTER: Duration = Duration::from_secs(15);
/// How often a paused peer re-adds the phone's last address to ICE. Well under the page's 12 s
/// grace for a failed connection, so a waking phone gets a desktop check before it gives up.
const REARM_INTERVAL: Duration = Duration::from_secs(3);
/// Backstop cap on queued outgoing SCTP chunks so a stalled peer cannot grow memory unboundedly.
const MAX_OUT_BYTES: usize = 4 * 1024 * 1024;
/// How long a reconnect candidate may try to complete ICE/DTLS before being discarded.
const RECONNECT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Minimum interval between dial-back peer starts so junk STUN floods cannot spin up peers.
const DIAL_BACK_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// DTLS is up: show the code and wait for the user. Nothing flows until `approve()`.
    AwaitingApproval {
        sas_code: u16,
    },
    /// The transport dropped while reconnect is enabled; the listener is open for the phone.
    Reconnecting,
    /// The phone reconnected using its session reconnect token and pinned DTLS identity.
    /// Carries the newly rotated reconnect token to send in `Hello`.
    Reconnected {
        reconnect_token: String,
    },
    ClientMessage(ClientMsg),
    Disconnected(String),
}

/// Format version of [`SavedPairing`] on disk.
pub const SAVED_PAIRING_VERSION: u8 = 1;

/// A paired phone persisted across desktop restarts: the desktop's own DTLS identity and ICE
/// credentials, the phone's approved answer, and the current reconnect tokens.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPairing {
    pub version: u8,
    /// Unix seconds UTC when this snapshot was written.
    pub saved_at: i64,
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub local_ufrag: String,
    pub local_pwd: String,
    pub udp_port: u16,
    /// Packed [`AnswerPayload`] with candidates cleared, validated on restore.
    pub peer_answer: String,
    /// 32-char lowercase hex.
    pub current_token: String,
    /// 32-char lowercase hex.
    pub previous_token: Option<String>,
}

impl std::fmt::Debug for SavedPairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedPairing")
            .field("version", &self.version)
            .field("saved_at", &self.saved_at)
            .field("cert_der", &format_args!("<{} bytes>", self.cert_der.len()))
            .field("key_der", &"<redacted>")
            .field("local_ufrag", &self.local_ufrag)
            .field("local_pwd", &"<redacted>")
            .field("udp_port", &self.udp_port)
            .field("peer_answer", &"<redacted>")
            .field("current_token", &"<redacted>")
            .field(
                "previous_token",
                &self.previous_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl SavedPairing {
    pub fn is_expired(&self, now_unix: i64, max_age_secs: i64) -> bool {
        now_unix.saturating_sub(self.saved_at) > max_age_secs
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn token_to_hex(token: [u8; 16]) -> String {
    let mut hex = String::with_capacity(32);
    for b in token {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn token_from_hex(hex: &str) -> Result<[u8; 16], RemoteError> {
    if hex.len() != 32 || !hex.is_ascii() {
        return Err(RemoteError::Payload("reconnect token"));
    }
    let mut out = [0u8; 16];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .map_err(|_| RemoteError::Payload("reconnect token"))?;
    }
    Ok(out)
}

/// RFC 5389 STUN Binding Indication (type 0x0011, 0 attributes) used to keep NAT pinholes open.
fn stun_binding_indication() -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&0x0011u16.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&0x2112_a442u32.to_be_bytes());
    pkt[8..20].copy_from_slice(&Uuid::new_v4().as_bytes()[..12]);
    pkt
}

/// True when `data` has an RFC 5389 STUN Binding Request header (type 0x0001 + magic cookie).
fn is_stun_binding_request(data: &[u8]) -> bool {
    data.len() >= 20
        && data[0..2] == 0x0001u16.to_be_bytes()
        && data[4..8] == 0x2112_a442u32.to_be_bytes()
}

/// Reads the 64-bit tie-breaker from an RFC 8445 `ICE-CONTROLLED` (0x8029) attribute in a STUN
/// Binding Request. Each peer connection generates a fresh tie-breaker, so a live peer's backup
/// interface probes and NAT port changes share the same value while a reloaded tab has a new one.
fn stun_ice_controlled(data: &[u8]) -> Option<u64> {
    if !is_stun_binding_request(data) {
        return None;
    }
    let msg_len = usize::from(u16::from_be_bytes([data[2], data[3]]));
    let end = 20usize.checked_add(msg_len)?.min(data.len());
    let mut off = 20;
    while off + 4 <= end {
        let attr_type = u16::from_be_bytes([data[off], data[off + 1]]);
        let attr_len = usize::from(u16::from_be_bytes([data[off + 2], data[off + 3]]));
        let val_start = off + 4;
        let val_end = val_start.checked_add(attr_len)?;
        if val_end > end {
            return None;
        }
        if attr_type == 0x8029 && attr_len == 8 {
            let bytes: [u8; 8] = data[val_start..val_end].try_into().ok()?;
            return Some(u64::from_be_bytes(bytes));
        }
        let padded = (attr_len + 3) & !3;
        off = val_start.checked_add(padded)?;
    }
    None
}

/// True when `data` is a DTLS handshake record carrying a ClientHello (content type 22 at byte 0,
/// handshake type 1 at byte 13). Only a brand-new peer connection sends a ClientHello; a paused
/// peer resuming on a new NAT port never does.
fn is_dtls_client_hello(data: &[u8]) -> bool {
    data.len() >= 14 && data[0] == 22 && data[13] == 1
}

fn rtc_err(e: impl std::fmt::Display) -> RemoteError {
    RemoteError::Rtc(e.to_string())
}

fn random_alnum<const N: usize>() -> [u8; N] {
    const ALPHABET: &[u8; 62] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut out = [0u8; N];
    let mut pool = Vec::with_capacity(N + 16);
    while pool.len() < N {
        pool.extend_from_slice(Uuid::new_v4().as_bytes());
    }
    for (o, b) in out.iter_mut().zip(pool) {
        *o = ALPHABET[usize::from(b) % ALPHABET.len()];
    }
    out
}

/// Active reconnect token plus the previous one while the phone has not yet confirmed receipt.
#[derive(Clone, Copy)]
pub(crate) struct ReconnectTokens {
    pub current: [u8; 16],
    pub previous: Option<[u8; 16]>,
}

/// Cloneable handle for the manual "paste answer" path.
#[derive(Clone)]
pub struct AnswerSender(mpsc::Sender<AnswerPayload>);

impl AnswerSender {
    pub fn submit(&self, answer: AnswerPayload) -> Result<(), RemoteError> {
        self.0.try_send(answer).map_err(|_| RemoteError::Closed)
    }
}

/// What the host's `Rtc` is made from, kept for the initial connection and any reconnects.
#[derive(Clone)]
struct LocalRtc {
    provider: Arc<str0m::crypto::CryptoProvider>,
    cert: str0m::config::DtlsCert,
    creds: IceCreds,
    lan_ips: Vec<Ipv4Addr>,
    udp_port: u16,
    srflx: Option<SocketAddrV4>,
    fast_ice: bool,
    stats_interval: Duration,
    /// The router's forward of the UDP port, held for as long as any connection may use it.
    _port_lease: Option<Arc<crate::portmap::Lease>>,
    /// Whether `udp_port` was chosen in settings rather than picked free.
    fixed_port: bool,
}

/// The relay's UDP port and how the phone reaches it from outside, for the desktop to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetInfo {
    /// This computer's address on the local network.
    pub lan_ip: Ipv4Addr,
    /// The local UDP port.
    pub udp_port: u16,
    /// Whether that port was fixed in settings.
    pub fixed: bool,
    /// The public address advertised to the phone, if any.
    pub public: Option<SocketAddrV4>,
    /// `"UPnP"` or `"NAT-PMP"` when the router forwards the port.
    pub forwarded_by: Option<&'static str>,
}

/// How the relay's UDP port is chosen and published, and how the phone's answer can arrive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetOptions {
    /// A fixed UDP port (for a manual port-forward rule on the router); 0 picks a free one.
    pub udp_port: u16,
    /// Ask the router to forward the port (UPnP, then NAT-PMP).
    pub map_port: bool,
    /// The worker the phone may post its sealed answer to, for pairing and reconnects.
    pub worker: Option<String>,
}

impl LocalRtc {
    /// Every address a phone may try from outside: the advertised one (the router's forward or
    /// the fixed port) and the mapping STUN reports, which is the working one when the router
    /// changed the port and has no forward rule.
    fn public_addrs(&self, stun: Option<SocketAddrV4>) -> Vec<SocketAddrV4> {
        let mut out: Vec<SocketAddrV4> = self.srflx.into_iter().collect();
        out.extend(stun.filter(|a| Some(*a) != self.srflx));
        for ip in &self.lan_ips {
            let addr = SocketAddrV4::new(*ip, self.udp_port);
            if !out.contains(&addr) {
                out.push(addr);
            }
        }
        out
    }

    fn net_info(&self) -> NetInfo {
        NetInfo {
            lan_ip: self.lan_ips[0],
            udp_port: self.udp_port,
            fixed: self.fixed_port,
            public: self.srflx,
            forwarded_by: self._port_lease.as_ref().map(|l| l.protocol()),
        }
    }

    /// Builds the `Rtc` with the certificate the offer's fingerprint came from, its
    /// candidates and the negotiated data channel.
    fn build(self) -> Result<(Rtc, ChannelId), RemoteError> {
        let mut cfg = Rtc::builder()
            .set_crypto_provider(self.provider)
            .set_dtls_cert(self.cert)
            .set_local_ice_credentials(self.creds)
            .set_stats_interval(Some(self.stats_interval));
        if self.fast_ice {
            cfg.set_initial_stun_rto(Duration::from_millis(50));
            cfg.set_max_stun_rto(Duration::from_millis(100));
            cfg.set_max_stun_retransmits(3);
        }
        let mut rtc = cfg.build(Instant::now());
        for ip in &self.lan_ips {
            let cand = Candidate::host(SocketAddr::new((*ip).into(), self.udp_port), "udp")
                .map_err(rtc_err)?;
            rtc.add_local_candidate(cand);
        }
        if let Some(public) = self.srflx {
            let base = SocketAddr::new(self.lan_ips[0].into(), self.udp_port);
            match Candidate::server_reflexive(SocketAddr::V4(public), base, "udp") {
                Ok(cand) => {
                    rtc.add_local_candidate(cand);
                }
                Err(e) => tracing::debug!("remote: public address not usable: {e}"),
            }
        }
        let channel = {
            let mut api = rtc.direct_api();
            api.set_ice_controlling(true);
            api.create_data_channel(ChannelConfig {
                label: CHANNEL_LABEL.into(),
                negotiated: Some(CHANNEL_ID),
                ..ChannelConfig::default()
            })
        };
        Ok((rtc, channel))
    }
}

/// The result of binding the relay's UDP socket and looking up its public reach.
struct BoundNet {
    socket: UdpSocket,
    udp_port: u16,
    /// The advertised public address, if any.
    srflx: Option<SocketAddrV4>,
    /// The address STUN reported, for noticing changes while paired.
    stun_seen: Option<SocketAddrV4>,
    /// Where STUN refreshes are sent, resolved once so refreshing never awaits a lookup.
    stun_target: Option<SocketAddr>,
    /// The router's forward of the UDP port, held for as long as any connection may use it.
    lease: Option<Arc<crate::portmap::Lease>>,
}

/// Binds the UDP socket on `bind_ip` and learns its public reach (STUN and optional router
/// port mapping), shared by fresh pairing and resuming a saved pairing.
async fn bind_net(
    bind_ip: Ipv4Addr,
    bind_port: u16,
    net: &NetOptions,
    fixed_port: bool,
) -> Result<BoundNet, RemoteError> {
    let socket = match UdpSocket::bind((bind_ip, bind_port)).await {
        Err(e) if bind_port != 0 && e.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(RemoteError::PortInUse(bind_port));
        }
        r => r?,
    };
    let udp_port = socket.local_addr()?.port();
    // The public address of this socket, for reaching it across NATs, and the router's
    // forward of it, asked together. Never on loopback, so tests and offline machines make
    // no network call.
    let (stun_srflx, lease) = if bind_ip.is_loopback() {
        (None, None)
    } else {
        let mapping = async {
            if net.map_port {
                crate::portmap::map_udp(bind_ip, udp_port).await
            } else {
                None
            }
        };
        tokio::join!(
            discover_srflx(&socket, DEFAULT_STUN_SERVER, STUN_WAIT),
            mapping
        )
    };
    // What the phone dials from outside: the router's forward when there is one; with a
    // fixed port, the public IP at that port (the user's own forward rule); else STUN's.
    let srflx = match &lease {
        Some(l) => {
            tracing::info!(
                "remote: router forwards udp {} to port {udp_port} ({})",
                l.external(),
                l.protocol()
            );
            Some(l.external())
        }
        None => {
            if net.map_port && !bind_ip.is_loopback() {
                tracing::info!(
                    "remote: router offered no port forward (UPnP and NAT-PMP unavailable)"
                );
            }
            match stun_srflx {
                Some(a) if fixed_port => Some(SocketAddrV4::new(*a.ip(), bind_port)),
                other => other,
            }
        }
    };
    // Resolved now, so refreshing the public address while waiting never awaits a lookup.
    let stun_target = match stun_srflx {
        Some(_) => tokio::net::lookup_host(DEFAULT_STUN_SERVER)
            .await
            .ok()
            .and_then(|mut addrs| addrs.find(SocketAddr::is_ipv4)),
        None => None,
    };
    Ok(BoundNet {
        socket,
        udp_port,
        srflx,
        stun_seen: stun_srflx,
        stun_target,
        lease: lease.map(Arc::new),
    })
}

/// Offer published, waiting for the phone's answer.
pub struct PendingHost {
    offer: OfferPayload,
    qr_url: String,
    socket: UdpSocket,
    local: LocalRtc,
    manual_tx: mpsc::Sender<AnswerPayload>,
    manual_rx: mpsc::Receiver<AnswerPayload>,
    /// When a pasted answer stops being accepted.
    manual_deadline: tokio::time::Instant,
    /// When the QR stops accepting an answer from the worker (the pairing TTL).
    qr_deadline: tokio::time::Instant,
    /// The STUN server re-asked while waiting, when the public address was learned.
    stun_target: Option<SocketAddr>,
    /// The public address STUN reported, to notice it changing while pairing.
    stun_seen: Option<SocketAddrV4>,
    /// The worker the phone may post its answer to, also heard for reconnects.
    worker: Option<String>,
}

impl PendingHost {
    /// Binds the UDP socket on `bind_ip` and builds the offer advertising
    /// `lan_ips` (each at the UDP port). Pass `lan_ips = [bind_ip]` unless every advertised
    /// address reaches this socket.
    pub async fn start(
        bind_ip: Ipv4Addr,
        lan_ips: Vec<Ipv4Addr>,
        pair_ttl: Duration,
    ) -> Result<Self, RemoteError> {
        Self::start_with(bind_ip, lan_ips, pair_ttl, NetOptions::default()).await
    }

    /// `start` with a chosen UDP port and, optionally, a router port forward.
    pub async fn start_with(
        bind_ip: Ipv4Addr,
        lan_ips: Vec<Ipv4Addr>,
        pair_ttl: Duration,
        net: NetOptions,
    ) -> Result<Self, RemoteError> {
        if !(1..=3).contains(&lan_ips.len()) {
            return Err(RemoteError::Payload("lan ip count"));
        }
        let bound = bind_net(bind_ip, net.udp_port, &net, net.udp_port != 0).await?;
        let BoundNet {
            socket,
            udp_port,
            srflx,
            stun_seen,
            stun_target,
            lease,
        } = bound;
        let token = *Uuid::new_v4().as_bytes();

        let ufrag = random_alnum::<4>();
        let pwd = random_alnum::<22>();
        let creds = IceCreds {
            ufrag: String::from_utf8_lossy(&ufrag).into_owned(),
            pass: String::from_utf8_lossy(&pwd).into_owned(),
        };
        // The certificate is made now so the QR can carry its fingerprint, but the `Rtc` (whose
        // DTLS handshake clock starts when it is built) only exists once an answer arrives:
        // pasting an answer can take far longer than the handshake allows.
        let provider = Arc::new(str0m::crypto::from_feature_flags());
        let cert = provider
            .dtls_provider
            .generate_certificate()
            .ok_or_else(|| RemoteError::Rtc("could not make a dtls certificate".into()))?;
        let fingerprint: [u8; 32] = Sha256::digest(&cert.certificate).into();
        let local = LocalRtc {
            provider,
            cert,
            creds,
            lan_ips: lan_ips.clone(),
            udp_port,
            srflx,
            fast_ice: false,
            stats_interval: STATS_INTERVAL,
            _port_lease: lease,
            fixed_port: net.udp_port != 0,
        };

        let offer = OfferPayload {
            fingerprint,
            ufrag,
            pwd,
            session_token: token,
            http_port: 0,
            udp_port,
            lan_ips,
            srflx: srflx.map(|a| (*a.ip(), a.port())),
            worker: net.worker.clone(),
        };
        let qr_url = offer.to_qr_url()?;
        let (manual_tx, manual_rx) = mpsc::channel(1);
        Ok(Self {
            offer,
            qr_url,
            socket,
            local,
            manual_tx,
            manual_rx,
            manual_deadline: tokio::time::Instant::now() + MANUAL_TTL.max(pair_ttl),
            qr_deadline: tokio::time::Instant::now() + pair_ttl,
            stun_target,
            stun_seen,
            worker: net.worker,
        })
    }

    pub fn offer(&self) -> &OfferPayload {
        &self.offer
    }

    /// The UDP port and its public reach.
    pub fn net_info(&self) -> NetInfo {
        self.local.net_info()
    }

    pub fn qr_url(&self) -> &str {
        &self.qr_url
    }

    pub fn udp_port(&self) -> u16 {
        self.offer.udp_port
    }

    #[doc(hidden)]
    pub fn set_fast_ice_for_test(&mut self) {
        self.local.fast_ice = true;
    }

    #[doc(hidden)]
    pub fn set_stats_interval_for_test(&mut self, interval: Duration) {
        self.local.stats_interval = interval;
    }

    /// Handle for submitting a pasted answer while [`wait_for_answer`](Self::wait_for_answer) runs.
    pub fn answer_sender(&self) -> AnswerSender {
        AnswerSender(self.manual_tx.clone())
    }

    /// When a pasted answer stops being accepted (the QR's worker link expires earlier).
    pub fn manual_deadline(&self) -> std::time::Instant {
        let left = self
            .manual_deadline
            .saturating_duration_since(tokio::time::Instant::now());
        Instant::now() + left
    }

    #[doc(hidden)]
    pub fn set_manual_ttl_for_test(&mut self, ttl: Duration) {
        self.manual_deadline = tokio::time::Instant::now() + ttl;
    }

    /// Points the public-address refresh at `addr`, so the wait reads the socket as it does
    /// with a real STUN server.
    #[doc(hidden)]
    pub fn set_stun_target_for_test(&mut self, addr: SocketAddr) {
        self.stun_target = Some(addr);
    }

    /// Waits for the first answer from the relay worker or the manual path, then connects. The
    /// worker stops being heard at the pairing TTL; a pasted answer is still taken until
    /// `manual_deadline`, which ends the wait with `Err(Expired)`.
    pub async fn wait_for_answer(self) -> Result<RemoteHost, RemoteError> {
        let Self {
            offer,
            socket,
            local,
            manual_tx,
            mut manual_rx,
            manual_deadline,
            qr_deadline,
            stun_target,
            stun_seen,
            worker,
            ..
        } = self;
        drop(manual_tx);
        // `worker_tx` is held for the whole wait: without a worker its arm never fires.
        let (worker_tx, mut worker_rx) = mpsc::channel(1);
        let mut worker_guard = worker.as_ref().map(|url| {
            crate::worker::spawn_pairing(url.clone(), offer.session_token, worker_tx.clone())
        });
        let mut worker_open = true;
        let mut early: VecDeque<(SocketAddr, Vec<u8>)> = VecDeque::new();
        let answer = {
            let qr_expiry = tokio::time::sleep_until(qr_deadline);
            tokio::pin!(qr_expiry);
            let deadline = tokio::time::sleep_until(manual_deadline);
            tokio::pin!(deadline);
            let mut refresh = tokio::time::interval_at(
                tokio::time::Instant::now() + SRFLX_REFRESH,
                SRFLX_REFRESH,
            );
            refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut txn = random_txn();
            let mut buf = [0u8; 2048];
            loop {
                tokio::select! {
                    // The QR expired; a pasted answer still counts until its deadline.
                    _ = &mut qr_expiry, if worker_open => {
                        worker_open = false;
                        worker_guard = None;
                    }
                    Some(a) = manual_rx.recv() => break a,
                    Some(a) = worker_rx.recv(), if worker_open => break a,
                    _ = &mut deadline => return Err(RemoteError::Expired),
                    // Keeps the router's mapping for the advertised public address alive. Sent
                    // without waiting so the other arms keep running; the reply is read below.
                    _ = refresh.tick(), if stun_target.is_some() => {
                        if let Some(target) = stun_target {
                            txn = random_txn();
                            if let Err(e) = socket.try_send_to(&binding_request(&txn), target) {
                                tracing::debug!("remote: public address refresh not sent: {e}");
                            }
                        }
                    }
                    // Reading here also takes the phone's first checks off the socket: they are kept
                    // for the connection, never dropped.
                    r = socket.recv_from(&mut buf), if stun_target.is_some() => {
                        if let Ok((n, from)) = r {
                            if Some(from) == stun_target {
                                let seen = parse_binding_response(&buf[..n], &txn);
                                if seen.is_some() && seen != stun_seen {
                                    tracing::warn!("remote: public address changed while pairing; the QR's is stale");
                                }
                            } else {
                                // Keep the newest: a slow paste must not crowd out the phone's
                                // latest checks (its NAT port may have moved).
                                if early.len() == EARLY_MAX {
                                    early.pop_front();
                                }
                                early.push_back((from, buf[..n].to_vec()));
                            }
                        }
                    }
                }
            }
        };
        drop(worker_guard);
        let stun = AddressWatch::new(stun_target, stun_seen);
        connect(offer, answer, socket, local, early, worker, stun)
    }

    /// Connects with an answer already in hand.
    pub fn submit_answer(self, answer: AnswerPayload) -> Result<RemoteHost, RemoteError> {
        let Self {
            offer,
            socket,
            local,
            worker,
            stun_target,
            stun_seen,
            ..
        } = self;
        let stun = AddressWatch::new(stun_target, stun_seen);
        connect(offer, answer, socket, local, VecDeque::new(), worker, stun)
    }
}

/// The computer's public address as a STUN server sees it, kept current while a phone may
/// reconnect.
struct AddressWatch {
    target: Option<SocketAddr>,
    seen: Option<SocketAddrV4>,
    txn: crate::stun::Txn,
}

impl AddressWatch {
    fn new(target: Option<SocketAddr>, seen: Option<SocketAddrV4>) -> Self {
        Self {
            target,
            seen,
            txn: random_txn(),
        }
    }
}

enum Control {
    Approve,
    EnableReconnect([u8; 16]),
    Reject,
    Shutdown,
    Send(Vec<u8>),
}

/// The fixed parts of a [`SavedPairing`], stored on the host so `enable_reconnect` can fill in
/// the new token synchronously before the driver hears about it.
struct PairingTemplate {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    local_ufrag: String,
    local_pwd: String,
    udp_port: u16,
    peer_answer: String,
}

impl PairingTemplate {
    fn new(local: &LocalRtc, answer: &AnswerPayload) -> Option<Self> {
        let mut answer = answer.clone();
        answer.candidates.clear();
        let peer_answer = answer.pack().ok()?;
        Some(Self {
            cert_der: local.cert.certificate.clone(),
            key_der: local.cert.private_key.clone(),
            local_ufrag: local.creds.ufrag.clone(),
            local_pwd: local.creds.pass.clone(),
            udp_port: local.udp_port,
            peer_answer,
        })
    }

    fn snapshot(&self, tokens: ReconnectTokens) -> SavedPairing {
        SavedPairing {
            version: SAVED_PAIRING_VERSION,
            saved_at: now_unix(),
            cert_der: self.cert_der.clone(),
            key_der: self.key_der.clone(),
            local_ufrag: self.local_ufrag.clone(),
            local_pwd: self.local_pwd.clone(),
            udp_port: self.udp_port,
            peer_answer: self.peer_answer.clone(),
            current_token: token_to_hex(tokens.current),
            previous_token: tokens.previous.map(token_to_hex),
        }
    }
}

/// A paired phone. Frames flow only after [`approve`](Self::approve).
pub struct RemoteHost {
    sas: u16,
    net: NetInfo,
    stage: Arc<AtomicU8>,
    metrics: Arc<Mutex<Option<LinkMetrics>>>,
    pairing: Arc<Mutex<Option<SavedPairing>>>,
    pairing_template: Option<PairingTemplate>,
    approved: Arc<AtomicBool>,
    dial_back_attempts: Arc<AtomicUsize>,
    ice_disconnected: Arc<AtomicBool>,
    ctl: mpsc::UnboundedSender<Control>,
    events: mpsc::UnboundedReceiver<HostEvent>,
    _task: JoinHandle<()>,
}

impl RemoteHost {
    pub fn sas_code(&self) -> u16 {
        self.sas
    }

    /// The UDP port and its public reach.
    pub fn net_info(&self) -> NetInfo {
        self.net
    }

    /// How far the first connection has come (meaningful until `AwaitingApproval`).
    pub fn link_stage(&self) -> LinkStage {
        match self.stage.load(Ordering::Relaxed) {
            0 => LinkStage::Searching,
            1 => LinkStage::PhoneReached,
            _ => LinkStage::Securing,
        }
    }

    /// Latest transport metrics from the active peer, or `None` until the first stats sample.
    pub fn metrics(&self) -> Option<LinkMetrics> {
        *self.metrics.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The current pairing snapshot to persist, once reconnect is enabled.
    pub fn pairing(&self) -> Option<SavedPairing> {
        self.pairing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[doc(hidden)]
    pub fn dial_back_attempts(&self) -> usize {
        self.dial_back_attempts.load(Ordering::SeqCst)
    }

    #[doc(hidden)]
    pub fn is_ice_disconnected(&self) -> bool {
        self.ice_disconnected.load(Ordering::SeqCst)
    }

    pub async fn next_event(&mut self) -> Option<HostEvent> {
        self.events.recv().await
    }

    pub fn approve(&self) {
        self.approved.store(true, Ordering::SeqCst);
        let _ = self.ctl.send(Control::Approve);
    }

    /// Arms reconnects with a fresh token so an already-approved phone can come back through the
    /// relay worker without re-scanning a QR code or re-approving. Returns the 32-char hex token
    /// to send to the phone over the encrypted channel.
    pub fn enable_reconnect(&self) -> String {
        let token = *Uuid::new_v4().as_bytes();
        let hex = token_to_hex(token);
        if let Some(t) = &self.pairing_template {
            let saved = t.snapshot(ReconnectTokens {
                current: token,
                previous: None,
            });
            *self.pairing.lock().unwrap_or_else(|e| e.into_inner()) = Some(saved);
        }
        let _ = self.ctl.send(Control::EnableReconnect(token));
        hex
    }

    /// Refuses the phone and closes the connection.
    pub fn reject(&self) {
        let _ = self.ctl.send(Control::Reject);
    }

    pub fn shutdown(&self) {
        let _ = self.ctl.send(Control::Shutdown);
    }

    /// Restores a paired phone from a saved snapshot, listening for it to reconnect without
    /// scanning a QR code or approving again.
    pub async fn resume(
        bind_ip: Ipv4Addr,
        lan_ips: Vec<Ipv4Addr>,
        net: NetOptions,
        saved: SavedPairing,
    ) -> Result<RemoteHost, RemoteError> {
        if saved.version != SAVED_PAIRING_VERSION {
            return Err(RemoteError::Payload("saved pairing version"));
        }
        if !(1..=3).contains(&lan_ips.len()) {
            return Err(RemoteError::Payload("lan ip count"));
        }
        let answer = AnswerPayload::unpack(&saved.peer_answer)?;
        let current = token_from_hex(&saved.current_token)?;
        let previous = match &saved.previous_token {
            Some(h) => Some(token_from_hex(h)?),
            None => None,
        };
        let fixed_port = net.udp_port != 0;
        let bind_port = if fixed_port {
            net.udp_port
        } else {
            saved.udp_port
        };
        let BoundNet {
            socket,
            udp_port,
            srflx,
            stun_seen,
            stun_target,
            lease,
        } = bind_net(bind_ip, bind_port, &net, fixed_port).await?;

        let provider = Arc::new(str0m::crypto::from_feature_flags());
        let cert = str0m::config::DtlsCert {
            certificate: saved.cert_der.clone(),
            private_key: saved.key_der.clone(),
        };
        let host_fp: [u8; 32] = Sha256::digest(&cert.certificate).into();
        let creds = IceCreds {
            ufrag: saved.local_ufrag.clone(),
            pass: saved.local_pwd.clone(),
        };
        let local_rtc = LocalRtc {
            provider,
            cert,
            creds,
            lan_ips,
            udp_port,
            srflx,
            fast_ice: false,
            stats_interval: STATS_INTERVAL,
            _port_lease: lease,
            fixed_port,
        };
        let net_info = local_rtc.net_info();
        let local = socket.local_addr()?;
        let sas = sas_code(&host_fp, &answer.fingerprint);
        let peer_fingerprint = answer.fingerprint;
        let stage = Arc::new(AtomicU8::new(LinkStage::Searching as u8));
        let metrics = Arc::new(Mutex::new(None));
        let pairing = Arc::new(Mutex::new(Some(saved)));
        let pairing_template = PairingTemplate::new(&local_rtc, &answer);
        let approved = Arc::new(AtomicBool::new(true));
        let dial_back_attempts = Arc::new(AtomicUsize::new(0));
        let ice_disconnected = Arc::new(AtomicBool::new(false));
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let (ev_tx, events) = mpsc::unbounded_channel();
        let stun = AddressWatch::new(stun_target, stun_seen);
        let (addrs, addrs_rx) = watch::channel(local_rtc.public_addrs(stun.seen));
        let reconnect = ReconnectHandle::spawn_with_tokens(
            ReconnectTokens { current, previous },
            peer_fingerprint,
            net.worker.clone(),
            addrs_rx,
        );
        let driver = Driver {
            stun,
            addrs,
            rtc: None,
            pending_rtc: None,
            last_transmit: None,
            active_source: None,
            active_tiebreaker: None,
            peer_fingerprint,
            approved_answer: answer,
            local_rtc,
            reconnect: Some(reconnect),
            worker: net.worker,
            socket,
            local,
            sas,
            approved: true,
            shutting_down: false,
            chunker: Chunker::new(),
            reasm: Reassembler::new(),
            out: VecDeque::new(),
            out_bytes: 0,
            events: ev_tx,
            reason: None,
            announced: true,
            write_failing: false,
            last_input_warn: None,
            ice_disconnected_at: None,
            suspended_at: None,
            ice_disconnected_flag: ice_disconnected.clone(),
            last_dial_back: None,
            dial_back_attempts: dial_back_attempts.clone(),
            stage: stage.clone(),
            metrics: metrics.clone(),
            pairing: pairing.clone(),
            peer_bytes_tx: 0,
            peer_bytes_rx: 0,
            bytes_tx_base: 0,
            bytes_rx_base: 0,
            last_stats_at: None,
            reconnects: 0,
            early: VecDeque::new(),
        };
        let task = tokio::spawn(driver.run(ctl_rx));
        Ok(RemoteHost {
            sas,
            net: net_info,
            stage,
            metrics,
            pairing,
            pairing_template,
            approved,
            dial_back_attempts,
            ice_disconnected,
            ctl,
            events,
            _task: task,
        })
    }

    pub fn send(&self, msg: &HostMsg) -> Result<(), RemoteError> {
        if !self.approved.load(Ordering::SeqCst) {
            return Err(RemoteError::NotApproved);
        }
        let bytes = serde_json::to_vec(msg).map_err(rtc_err)?;
        self.ctl
            .send(Control::Send(bytes))
            .map_err(|_| RemoteError::Closed)
    }
}

fn build_peer(
    local_rtc: &LocalRtc,
    answer: &AnswerPayload,
) -> Result<(Rtc, ChannelId), RemoteError> {
    let (mut rtc, channel) = local_rtc.clone().build()?;
    {
        let mut api = rtc.direct_api();
        api.set_remote_ice_credentials(IceCreds {
            ufrag: answer.ufrag.clone(),
            pass: answer.pwd.clone(),
        });
        api.set_remote_fingerprint(Fingerprint {
            hash_func: "sha-256".into(),
            bytes: answer.fingerprint.to_vec(),
        });
        // The answer is `a=setup:active`: the browser is the DTLS and SCTP client.
        api.start_dtls(false).map_err(rtc_err)?;
        api.start_sctp(false);
    }
    for (ip, port) in &answer.candidates {
        let addr = SocketAddr::new((*ip).into(), *port);
        // A public address is the phone's mapping as a STUN server saw it, not an interface of
        // the phone. Ranked as a host it would outrank the real source address that carrier NAT
        // shows us in its checks, so it is a server-reflexive candidate.
        let cand = if ip.is_private() || ip.is_loopback() {
            Candidate::host(addr, "udp")
        } else {
            Candidate::server_reflexive(addr, addr, "udp")
        }
        .map_err(rtc_err)?;
        rtc.add_remote_candidate(cand);
    }
    Ok((rtc, channel))
}

fn connect(
    offer: OfferPayload,
    answer: AnswerPayload,
    socket: UdpSocket,
    local_rtc: LocalRtc,
    early: VecDeque<(SocketAddr, Vec<u8>)>,
    worker: Option<String>,
    stun: AddressWatch,
) -> Result<RemoteHost, RemoteError> {
    let net = local_rtc.net_info();
    let local = socket.local_addr()?;
    let stage = Arc::new(AtomicU8::new(LinkStage::Searching as u8));
    let metrics = Arc::new(Mutex::new(None));
    let pairing = Arc::new(Mutex::new(None));
    let pairing_template = PairingTemplate::new(&local_rtc, &answer);
    let (rtc, channel) = build_peer(&local_rtc, &answer)?;

    let sas = sas_code(&offer.fingerprint, &answer.fingerprint);
    let peer_fingerprint = answer.fingerprint;
    let approved = Arc::new(AtomicBool::new(false));
    let dial_back_attempts = Arc::new(AtomicUsize::new(0));
    let ice_disconnected = Arc::new(AtomicBool::new(false));
    let (ctl, ctl_rx) = mpsc::unbounded_channel();
    let (ev_tx, events) = mpsc::unbounded_channel();
    let (addrs, _) = watch::channel(local_rtc.public_addrs(stun.seen));
    let driver = Driver {
        stun,
        addrs,
        rtc: Some((rtc, channel)),
        pending_rtc: None,
        last_transmit: None,
        active_source: None,
        active_tiebreaker: None,
        peer_fingerprint,
        approved_answer: answer,
        local_rtc,
        reconnect: None,
        worker,
        socket,
        local,
        sas,
        approved: false,
        shutting_down: false,
        chunker: Chunker::new(),
        reasm: Reassembler::new(),
        out: VecDeque::new(),
        out_bytes: 0,
        events: ev_tx,
        reason: None,
        announced: false,
        write_failing: false,
        last_input_warn: None,
        ice_disconnected_at: None,
        suspended_at: None,
        ice_disconnected_flag: ice_disconnected.clone(),
        last_dial_back: None,
        dial_back_attempts: dial_back_attempts.clone(),
        stage: stage.clone(),
        metrics: metrics.clone(),
        pairing: pairing.clone(),
        peer_bytes_tx: 0,
        peer_bytes_rx: 0,
        bytes_tx_base: 0,
        bytes_rx_base: 0,
        last_stats_at: None,
        reconnects: 0,
        early,
    };
    let task = tokio::spawn(driver.run(ctl_rx));
    Ok(RemoteHost {
        sas,
        net,
        stage,
        metrics,
        pairing,
        pairing_template,
        approved,
        dial_back_attempts,
        ice_disconnected,
        ctl,
        events,
        _task: task,
    })
}

struct ReconnectHandle {
    rx: mpsc::Receiver<AnswerPayload>,
    /// Keeps `rx` open when there is no worker, so it waits instead of ending.
    _tx: mpsc::Sender<AnswerPayload>,
    token_tx: watch::Sender<ReconnectTokens>,
    worker: Option<JoinHandle<()>>,
}

impl ReconnectHandle {
    fn spawn(
        initial_token: [u8; 16],
        fingerprint: [u8; 32],
        worker: Option<String>,
        addrs: watch::Receiver<Vec<SocketAddrV4>>,
    ) -> Self {
        Self::spawn_with_tokens(
            ReconnectTokens {
                current: initial_token,
                previous: None,
            },
            fingerprint,
            worker,
            addrs,
        )
    }

    fn spawn_with_tokens(
        tokens: ReconnectTokens,
        fingerprint: [u8; 32],
        worker: Option<String>,
        addrs: watch::Receiver<Vec<SocketAddrV4>>,
    ) -> Self {
        let (token_tx, _) = watch::channel(tokens);
        let (tx, rx) = mpsc::channel(4);
        // Answers posted from anywhere: the worker follows token rotations itself.
        let worker = worker.map(|url| {
            crate::worker::spawn_reconnect(
                url,
                token_tx.subscribe(),
                fingerprint,
                tx.clone(),
                addrs,
            )
        });
        Self {
            rx,
            _tx: tx,
            token_tx,
            worker,
        }
    }
}

impl Drop for ReconnectHandle {
    fn drop(&mut self) {
        if let Some(m) = &self.worker {
            m.abort();
        }
    }
}

async fn recv_reconnect(handle: &mut Option<ReconnectHandle>) -> Option<AnswerPayload> {
    match handle {
        Some(h) => h.rx.recv().await,
        None => std::future::pending().await,
    }
}

struct PendingPeer {
    rtc: Rtc,
    channel: ChannelId,
    answer: AnswerPayload,
    /// Source address of this candidate once identified by a distinct ICE-CONTROLLED tie-breaker
    /// or DTLS ClientHello; all subsequent datagrams from `source` route exclusively to it.
    source: Option<SocketAddr>,
    /// 64-bit ICE-CONTROLLED tie-breaker of this candidate, promoted to `active_tiebreaker`.
    tiebreaker: Option<u64>,
    started_at: tokio::time::Instant,
}

struct Driver {
    stun: AddressWatch,
    /// Where a phone can reach this computer from outside now; sent to a reconnecting phone.
    addrs: watch::Sender<Vec<SocketAddrV4>>,
    rtc: Option<(Rtc, ChannelId)>,
    /// In-flight reconnect candidate; replaces `rtc` only once it reaches `Event::Connected`.
    pending_rtc: Option<PendingPeer>,
    /// Most recent `Output::Transmit` destination of `rtc` (captured before `Event::Connected`).
    last_transmit: Option<SocketAddr>,
    /// Last UDP destination str0m transmitted to for the active peer (`Output::Transmit` once
    /// connected), kept across drops for NAT keepalives and STUN routing.
    active_source: Option<SocketAddr>,
    /// 64-bit ICE-CONTROLLED tie-breaker of the live peer, used to tell a live peer's backup
    /// interface probes and NAT port changes apart from a reloaded/reopened connection.
    active_tiebreaker: Option<u64>,
    peer_fingerprint: [u8; 32],
    /// Approved phone's answer (ICE credentials + pinned fingerprint), reused for direct dial-back.
    approved_answer: AnswerPayload,
    local_rtc: LocalRtc,
    reconnect: Option<ReconnectHandle>,
    /// Heard for reconnects once the phone is approved.
    worker: Option<String>,
    socket: UdpSocket,
    local: SocketAddr,
    sas: u16,
    approved: bool,
    shutting_down: bool,
    chunker: Chunker,
    reasm: Reassembler,
    out: VecDeque<Vec<u8>>,
    out_bytes: usize,
    events: mpsc::UnboundedSender<HostEvent>,
    /// Set once the connection is ending; reported when the `Rtc` drains.
    reason: Option<String>,
    announced: bool,
    /// A failed channel write is logged once until a write succeeds again.
    write_failing: bool,
    last_input_warn: Option<Instant>,
    ice_disconnected_at: Option<tokio::time::Instant>,
    /// Set while the active peer is paused (`Reconnecting` shown). It is kept, with ICE checking the
    /// phone's last address, until the phone resumes it, dials back, or the user disconnects.
    suspended_at: Option<tokio::time::Instant>,
    ice_disconnected_flag: Arc<AtomicBool>,
    last_dial_back: Option<tokio::time::Instant>,
    dial_back_attempts: Arc<AtomicUsize>,
    /// Progress of the first connection, read by the desktop.
    stage: Arc<AtomicU8>,
    /// Live transport metrics snapshot, updated from active peer `Event::PeerStats`.
    metrics: Arc<Mutex<Option<LinkMetrics>>>,
    /// Pairing snapshot updated on every reconnect token rotation for the desktop to persist.
    pairing: Arc<Mutex<Option<SavedPairing>>>,
    peer_bytes_tx: u64,
    peer_bytes_rx: u64,
    bytes_tx_base: u64,
    bytes_rx_base: u64,
    last_stats_at: Option<Instant>,
    reconnects: u32,
    /// Datagrams that arrived before the answer, replayed once at start.
    early: VecDeque<(SocketAddr, Vec<u8>)>,
}

impl Driver {
    fn advance_stage(&self, to: LinkStage) {
        self.stage.fetch_max(to as u8, Ordering::Relaxed);
    }

    /// Carries the ending peer's byte totals into the session base before resetting per-peer stats.
    fn roll_peer_bytes(&mut self) {
        self.bytes_tx_base = self.bytes_tx_base.saturating_add(self.peer_bytes_tx);
        self.bytes_rx_base = self.bytes_rx_base.saturating_add(self.peer_bytes_rx);
        self.peer_bytes_tx = 0;
        self.peer_bytes_rx = 0;
        self.last_stats_at = None;
    }

    fn ask_public_address(&mut self) {
        let Some(target) = self.stun.target else {
            return;
        };
        self.stun.txn = random_txn();
        if let Err(e) = self
            .socket
            .try_send_to(&binding_request(&self.stun.txn), target)
        {
            tracing::debug!("remote: public address refresh not sent: {e}");
        }
    }

    /// Takes a STUN server's reply; a new public address reaches the phone on its next reconnect.
    fn public_address_reply(&mut self, data: &[u8]) {
        let Some(seen) = parse_binding_response(data, &self.stun.txn) else {
            return;
        };
        if !is_public(*seen.ip()) || self.stun.seen == Some(seen) {
            return;
        }
        tracing::info!("remote: this computer's public address changed");
        self.stun.seen = Some(seen);
        // A router forward names its own external address; otherwise the advertised one follows
        // STUN, at the fixed port when there is one (the user's own forward rule).
        if self.local_rtc._port_lease.is_none() {
            let port = if self.local_rtc.fixed_port {
                self.local_rtc.udp_port
            } else {
                seen.port()
            };
            self.local_rtc.srflx = Some(SocketAddrV4::new(*seen.ip(), port));
        }
        self.addrs
            .send_replace(self.local_rtc.public_addrs(self.stun.seen));
    }

    fn should_keepalive(&self) -> bool {
        self.reconnect.is_some()
            && self.active_source.is_some()
            && (self.rtc.is_none()
                || self.ice_disconnected_at.is_some()
                || self.suspended_at.is_some())
    }

    fn send_keepalive(&self) {
        let Some(addr) = self.active_source else {
            return;
        };
        let pkt = stun_binding_indication();
        if let Err(e) = self.socket.try_send_to(&pkt, addr) {
            tracing::debug!("remote keepalive send failed: {e}");
        }
    }

    /// ICE prunes a pair after its checks go unanswered, so a long pause leaves both sides with
    /// nothing to check. Re-adding the phone's last address re-forms the pair: the desktop keeps
    /// checking it, and a phone that wakes on the same port answers and resumes.
    fn rearm_ice(&mut self) {
        let (Some(addr), Some((rtc, _))) = (self.active_source, &mut self.rtc) else {
            return;
        };
        if let Ok(c) = Candidate::host(addr, "udp") {
            rtc.add_remote_candidate(c);
        }
    }

    async fn run(mut self, mut ctl: mpsc::UnboundedReceiver<Control>) {
        for (from, data) in std::mem::take(&mut self.early) {
            self.receive(&data, from);
        }
        let mut buf = vec![0u8; 2048];
        let mut ctl_open = true;
        let mut keepalive = tokio::time::interval_at(
            tokio::time::Instant::now() + KEEPALIVE_INTERVAL,
            KEEPALIVE_INTERVAL,
        );
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut refresh = tokio::time::interval(SRFLX_REFRESH);
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut rearm = tokio::time::interval(REARM_INTERVAL);
        rearm.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if self.rtc.is_none() && self.pending_rtc.is_none() {
                if self.shutting_down || self.reconnect.is_none() {
                    break;
                }
                tokio::select! {
                    ans = recv_reconnect(&mut self.reconnect) => match ans {
                        Some(a) => self.start_pending_peer(a),
                        None => {
                            self.reconnect = None;
                            break;
                        }
                    },
                    _ = keepalive.tick(), if self.should_keepalive() => {
                        self.send_keepalive();
                    }
                    _ = refresh.tick(), if self.stun.target.is_some() => {
                        self.ask_public_address();
                    }
                    r = self.socket.recv_from(&mut buf) => {
                        if let Ok((n, source)) = r {
                            self.receive(&buf[..n], source);
                        }
                    }
                    c = ctl.recv(), if ctl_open => match c {
                        Some(c) => self.control(c),
                        None => {
                            self.shutting_down = true;
                            self.end("host dropped");
                            break;
                        }
                    },
                }
                continue;
            }

            self.flush();
            let mut next_timeout = self.poll_active();
            if let Some(t) = self.poll_pending() {
                next_timeout = Some(next_timeout.map_or(t, |cur| cur.min(t)));
            }
            if self.reconnect.is_some()
                && self
                    .ice_disconnected_at
                    .is_some_and(|t| t.elapsed() >= PAUSE_AFTER)
            {
                self.ice_disconnected_at = None;
                self.suspend();
            }
            if self.pending_rtc.as_ref().is_some_and(|p| {
                !p.rtc.is_alive() || p.started_at.elapsed() >= RECONNECT_HANDSHAKE_TIMEOUT
            }) {
                tracing::info!("remote: phone reconnect attempt did not complete");
                self.pending_rtc = None;
            }
            if self.rtc.as_ref().is_some_and(|(r, _)| !r.is_alive()) {
                if self.shutting_down || self.reconnect.is_none() {
                    self.rtc = None;
                    self.pending_rtc = None;
                    break;
                }
                tracing::info!(
                    reason = self.reason.as_deref().unwrap_or("-"),
                    "remote: phone link closed; waiting for it to reconnect"
                );
                // Keep `active_source` so keepalives continue warming NAT pinholes while parked.
                self.rtc = None;
                self.roll_peer_bytes();
                self.last_transmit = None;
                self.active_tiebreaker = None;
                self.ice_disconnected_at = None;
                self.suspended_at = None;
                self.ice_disconnected_flag.store(false, Ordering::SeqCst);
                self.reason = None;
                self.out.clear();
                self.out_bytes = 0;
                self.reasm = Reassembler::new();
                self.write_failing = false;
                let _ = self.events.send(HostEvent::Reconnecting);
                if self.pending_rtc.is_none() {
                    continue;
                }
            }
            let timeout = next_timeout.unwrap_or_else(|| Instant::now() + MAX_IDLE);
            let mut wait = timeout
                .saturating_duration_since(Instant::now())
                .min(MAX_IDLE);
            if self.rtc.is_some() && !self.out.is_empty() {
                wait = wait.min(WRITE_RETRY);
            }
            tokio::select! {
                r = self.socket.recv_from(&mut buf) => match r {
                    Ok((n, source)) => self.receive(&buf[..n], source),
                    Err(e) => {
                        tracing::debug!("remote udp recv failed: {e}");
                        self.end("network error");
                    }
                },
                _ = tokio::time::sleep(wait) => self.timeout(),
                _ = keepalive.tick(), if self.should_keepalive() => {
                    self.send_keepalive();
                }
                _ = refresh.tick(), if self.reconnect.is_some() && self.stun.target.is_some() => {
                    self.ask_public_address();
                }
                _ = rearm.tick(), if self.suspended_at.is_some() => {
                    self.rearm_ice();
                }
                c = ctl.recv(), if ctl_open => match c {
                    Some(c) => self.control(c),
                    None => {
                        ctl_open = false;
                        self.shutting_down = true;
                        self.pending_rtc = None;
                        self.reconnect = None;
                        self.end("host dropped");
                    }
                },
                ans = recv_reconnect(&mut self.reconnect), if self.reconnect.is_some() => match ans {
                    Some(a) => self.start_pending_peer(a),
                    None => {
                        self.reconnect = None;
                    }
                },
            }
        }
        let reason = self
            .reason
            .take()
            .unwrap_or_else(|| "connection closed".into());
        let _ = self.events.send(HostEvent::Disconnected(reason));
    }

    fn start_pending_peer(&mut self, answer: AnswerPayload) {
        // The phone moved, and this computer may have too: look now, for the second reply.
        self.ask_public_address();
        self.start_pending_peer_with_source(answer, None, None);
    }

    fn start_pending_peer_with_source(
        &mut self,
        answer: AnswerPayload,
        source: Option<SocketAddr>,
        tiebreaker: Option<u64>,
    ) {
        match source {
            Some(from) => tracing::info!(%from, "remote: phone reconnecting with a new connection"),
            None => tracing::info!(
                "remote: phone reconnecting with a new connection (Wi-Fi link or relay)"
            ),
        }
        match build_peer(&self.local_rtc, &answer) {
            Ok((rtc, channel)) => {
                self.pending_rtc = Some(PendingPeer {
                    rtc,
                    channel,
                    answer,
                    source,
                    tiebreaker,
                    started_at: tokio::time::Instant::now(),
                });
            }
            Err(e) => {
                tracing::warn!("remote reconnect peer build failed: {e}");
            }
        }
    }

    fn promote_pending(&mut self) {
        let Some(pending) = self.pending_rtc.take() else {
            return;
        };
        if let Some((mut old, _)) = self.rtc.take() {
            let _ = old.close();
        }
        self.roll_peer_bytes();
        self.reconnects = self.reconnects.saturating_add(1);
        if let Some(m) = self
            .metrics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            m.rtt = None;
            // The new peer's path is unknown until its first stats sample.
            m.peer = None;
            m.is_lan = None;
            m.tx_bps = 0;
            m.rx_bps = 0;
            m.reconnects = self.reconnects;
        }
        self.rtc = Some((pending.rtc, pending.channel));
        self.approved_answer = pending.answer;
        self.last_transmit = None;
        self.active_source = None;
        self.active_tiebreaker = pending.tiebreaker;
        self.approved = true;
        self.announced = true;
        self.ice_disconnected_at = None;
        self.suspended_at = None;
        self.ice_disconnected_flag.store(false, Ordering::SeqCst);
        self.reason = None;
        self.out.clear();
        self.out_bytes = 0;
        self.reasm = Reassembler::new();
        self.chunker = Chunker::new();
        self.write_failing = false;
        self.rotate_token_and_announce();
    }

    /// Pauses the active peer: the desktop shows `Reconnecting` and pushes no app traffic, but
    /// the peer stays up (ICE checks and keepalives continue) for the phone to resume it.
    fn suspend(&mut self) {
        if self.rtc.is_none() || self.suspended_at.is_some() {
            return;
        }
        tracing::info!("remote: phone paused; keeping its connection for it to resume");
        self.suspended_at = Some(tokio::time::Instant::now());
        // Drop the pre-pause backlog so it does not delay `Hello` on resume; a frame cut short
        // is evicted by the phone's reassembler.
        self.out.clear();
        self.out_bytes = 0;
        let _ = self.events.send(HostEvent::Reconnecting);
    }

    /// A new reconnect token for the phone, announced with `Reconnected` (the session re-sends
    /// `Hello` and the snapshot).
    fn rotate_token_and_announce(&mut self) {
        let mut new_token = *Uuid::new_v4().as_bytes();
        if let Some(rh) = &self.reconnect {
            let tokens = *rh.token_tx.borrow();
            if tokens.previous.is_some() {
                // The phone has not confirmed the current token (a frozen page answers ICE but
                // reads nothing): rotating again would drop the one it may still hold.
                new_token = tokens.current;
            } else {
                // Keep accepting the previous token until the phone sends its first message on
                // the new link, so a tab kill before receiving Hello does not lock it out.
                rh.token_tx.send_replace(ReconnectTokens {
                    current: new_token,
                    previous: Some(tokens.current),
                });
            }
        }
        self.update_pairing();
        let _ = self.events.send(HostEvent::Reconnected {
            reconnect_token: token_to_hex(new_token),
        });
    }

    /// Publishes a fresh pairing snapshot before `HostEvent::Reconnected` reaches the desktop.
    fn update_pairing(&self) {
        let Some(rh) = &self.reconnect else {
            return;
        };
        let tokens = *rh.token_tx.borrow();
        let Some(template) = PairingTemplate::new(&self.local_rtc, &self.approved_answer) else {
            tracing::warn!("remote: pairing snapshot could not be packed");
            return;
        };
        let saved = template.snapshot(tokens);
        *self.pairing.lock().unwrap_or_else(|e| e.into_inner()) = Some(saved);
    }

    /// Starts a graceful close; the first reason wins.
    fn end(&mut self, reason: &str) {
        if self.reason.is_none() {
            self.reason = Some(reason.into());
        }
        if let Some((rtc, _)) = &mut self.rtc {
            if let Err(e) = rtc.close() {
                tracing::debug!("remote close failed: {e}");
                rtc.disconnect();
            }
        }
    }

    fn timeout(&mut self) {
        let now = Instant::now();
        if let Some((rtc, _)) = &mut self.rtc {
            if let Err(e) = rtc.handle_input(Input::Timeout(now)) {
                tracing::debug!("remote timeout failed: {e}");
                self.end("webrtc error");
            }
        }
        if let Some(pending) = &mut self.pending_rtc {
            if let Err(e) = pending.rtc.handle_input(Input::Timeout(now)) {
                tracing::debug!("remote pending timeout failed: {e}");
                self.pending_rtc = None;
            }
        }
    }

    fn receive(&mut self, data: &[u8], source: SocketAddr) {
        if self.stun.target == Some(source) {
            self.public_address_reply(data);
            return;
        }
        let recv = match Receive::new(Protocol::Udp, source, self.local, data) {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("remote datagram not understood: {e}");
                return;
            }
        };
        let now = Instant::now();
        let input = Input::Receive(now, recv);
        let incoming_tb = stun_ice_controlled(data);
        // 1. DTLS ClientHello from a non-active source (or any source once the active peer already
        //    finished DTLS): this is a brand-new peer connection (reload / reopen), never a paused
        //    old peer resuming on a new NAT port. Pin `pending.source` and route exclusively to
        //    `pending_rtc`. A ClientHello from a different source replaces an older pending peer
        //    once the 2 s cooldown has elapsed (newest attempt wins).
        if self.reconnect.is_some() && is_dtls_client_hello(data) {
            let replace_pending = self
                .pending_rtc
                .as_ref()
                .is_some_and(|p| p.source.is_some() && p.source != Some(source));
            if !replace_pending {
                if let Some(pending) = &mut self.pending_rtc {
                    if pending.source.is_none() {
                        pending.source = Some(source);
                    }
                    if pending.source == Some(source) {
                        if let Err(e) = pending.rtc.handle_input(input) {
                            tracing::debug!(
                                "remote pending ignored ClientHello from {source}: {e}"
                            );
                        }
                        return;
                    }
                }
            }
            if (replace_pending
                || self.rtc.is_none()
                || self.active_source != Some(source)
                || self.announced)
                && self
                    .last_dial_back
                    .is_none_or(|t| t.elapsed() >= DIAL_BACK_COOLDOWN)
            {
                self.last_dial_back = Some(tokio::time::Instant::now());
                self.dial_back_attempts.fetch_add(1, Ordering::SeqCst);
                let mut ans = self.approved_answer.clone();
                ans.candidates = match source {
                    SocketAddr::V4(v4) => vec![(*v4.ip(), v4.port())],
                    SocketAddr::V6(_) => Vec::new(),
                };
                self.start_pending_peer_with_source(ans, Some(source), None);
                if let Some(pending) = &mut self.pending_rtc {
                    if let Err(e) = pending.rtc.handle_input(input) {
                        tracing::debug!("remote dial-back ignored ClientHello from {source}: {e}");
                    }
                }
                return;
            }
        }
        // 2. Once a pending peer is pinned to a source (by distinct tie-breaker or ClientHello),
        //    route all datagrams (DTLS and STUN) from that source to `pending_rtc` only.
        if let Some(pending) = &mut self.pending_rtc {
            if pending.source == Some(source) {
                if pending.tiebreaker.is_none() && incoming_tb.is_some() {
                    pending.tiebreaker = incoming_tb;
                }
                if let Err(e) = pending.rtc.handle_input(input) {
                    tracing::debug!("remote pending ignored a datagram from {source}: {e}");
                }
                return;
            }
        }
        // 3. Dial-back on STUN Binding Request with a distinct `ICE-CONTROLLED` tie-breaker: a
        //    new connection has a fresh 64-bit tie-breaker, while the live phone's backup
        //    interface probes and NAT port changes reuse `active_tiebreaker` and go straight to
        //    `self.rtc` with no pending peer. A newer attempt with a different tie-breaker and
        //    source replaces an older pending peer after the 2 s cooldown (newest attempt wins).
        //    This skips the reconnect token on purpose: str0m verifies the approved phone's
        //    STUN ice-pwd and pinned DTLS fingerprint before `Event::Connected` can promote it.
        //    Someone holding the QR (and thus the host's ICE password) can keep the single pending
        //    slot busy, blocking dial-back, but cannot hijack the session (DTLS fingerprint pin)
        //    and the relay worker path still works.
        let distinct_tiebreaker =
            incoming_tb.is_some() && (self.rtc.is_none() || incoming_tb != self.active_tiebreaker);
        let can_replace_pending = self
            .pending_rtc
            .as_ref()
            .is_none_or(|p| p.tiebreaker != incoming_tb && p.source != Some(source));
        let can_dial_back = self.reconnect.is_some()
            && can_replace_pending
            && distinct_tiebreaker
            && self
                .last_dial_back
                .is_none_or(|t| t.elapsed() >= DIAL_BACK_COOLDOWN);
        if can_dial_back {
            self.last_dial_back = Some(tokio::time::Instant::now());
            self.dial_back_attempts.fetch_add(1, Ordering::SeqCst);
            let mut ans = self.approved_answer.clone();
            ans.candidates.clear();
            let previous = self.pending_rtc.take();
            self.start_pending_peer_with_source(ans, Some(source), incoming_tb);
            if let Some(pending) = &mut self.pending_rtc {
                if pending.rtc.accepts(&input) {
                    if let Err(e) = pending.rtc.handle_input(input) {
                        tracing::debug!("remote dial-back ignored a datagram from {source}: {e}");
                    }
                    // A valid STUN Binding Request immediately queues a STUN Binding Response.
                    // If nothing is transmitted (e.g. wrong ICE password / bad MESSAGE-INTEGRITY),
                    // restore any previous pending peer so invalid probes cannot clobber it.
                    if !self.poll_pending_transmitted() {
                        self.pending_rtc = previous;
                    }
                    return;
                }
                // Wrong STUN username (not our approved phone): restore any previous pending peer.
                self.pending_rtc = previous;
            } else {
                self.pending_rtc = previous;
            }
        }
        // 4. Unpinned pending peer (e.g. a worker answer before its first STUN/ClientHello): route
        //    packets it accepts (never stealing from `active_source`).
        if let Some(pending) = &mut self.pending_rtc {
            let from_active = self.rtc.is_some() && self.active_source == Some(source);
            if !from_active && (pending.rtc.accepts(&input) || self.rtc.is_none()) {
                if pending.tiebreaker.is_none() && incoming_tb.is_some() {
                    pending.tiebreaker = incoming_tb;
                }
                if let Err(e) = pending.rtc.handle_input(input) {
                    tracing::debug!("remote pending ignored a datagram from {source}: {e}");
                }
                return;
            }
        }
        // 5. Active peer: also records `active_tiebreaker` from accepted STUN Binding Requests.
        if let Some((rtc, _)) = &mut self.rtc {
            let accepted_check = incoming_tb.is_some() && rtc.accepts(&input);
            let record_tb = accepted_check
                && (self.active_tiebreaker.is_none() || self.active_source == Some(source));
            match rtc.handle_input(input) {
                Ok(()) => {
                    // Only the pairing phone's own checks count as having reached it.
                    if accepted_check && !self.announced {
                        self.stage
                            .fetch_max(LinkStage::PhoneReached as u8, Ordering::Relaxed);
                    }
                    if record_tb {
                        self.active_tiebreaker = incoming_tb;
                    }
                }
                Err(e) => {
                    if self
                        .last_input_warn
                        .is_none_or(|t| now.duration_since(t) >= INPUT_WARN_EVERY)
                    {
                        self.last_input_warn = Some(now);
                        tracing::warn!("remote ignored a datagram from {source}: {e}");
                    }
                }
            }
        }
    }

    fn control(&mut self, c: Control) {
        match c {
            Control::Approve => self.approved = true,
            Control::EnableReconnect(token) => {
                if self.reconnect.is_none() {
                    self.reconnect = Some(ReconnectHandle::spawn(
                        token,
                        self.peer_fingerprint,
                        self.worker.clone(),
                        self.addrs.subscribe(),
                    ));
                }
            }
            Control::Reject => {
                self.shutting_down = true;
                self.reconnect = None;
                self.pending_rtc = None;
                self.end("rejected");
            }
            Control::Shutdown => {
                self.shutting_down = true;
                self.reconnect = None;
                self.pending_rtc = None;
                self.end("disconnected");
            }
            Control::Send(bytes) => {
                // A paused peer takes no app traffic: the session re-sends `Hello` and the
                // snapshot on resume, so nothing stale is queued ahead of them.
                if !self.approved || self.rtc.is_none() || self.suspended_at.is_some() {
                    return;
                }
                match self.chunker.split(&bytes) {
                    Ok(chunks) => {
                        let added: usize = chunks.iter().map(Vec::len).sum();
                        if self.out_bytes.saturating_add(added) > MAX_OUT_BYTES {
                            self.ice_disconnected_at = None;
                            self.ice_disconnected_flag.store(false, Ordering::SeqCst);
                            self.end("backlog");
                            return;
                        }
                        self.out_bytes += added;
                        self.out.extend(chunks);
                    }
                    Err(e) => tracing::warn!("remote frame not sent: {e}"),
                }
            }
        }
    }

    /// Writes queued chunks in order until the SCTP buffer is full.
    fn flush(&mut self) {
        let Some((rtc, channel)) = &mut self.rtc else {
            return;
        };
        while let Some(front) = self.out.front() {
            let Some(mut ch) = rtc.channel(*channel) else {
                break;
            };
            match ch.write(true, front) {
                Ok(true) => {
                    self.write_failing = false;
                    if let Some(sent) = self.out.pop_front() {
                        self.out_bytes = self.out_bytes.saturating_sub(sent.len());
                    }
                }
                Ok(false) => break,
                Err(e) => {
                    if !self.write_failing {
                        self.write_failing = true;
                        tracing::warn!("remote channel not writable yet: {e}");
                    }
                    break;
                }
            }
        }
    }

    /// Drains `poll_output` for the active `Rtc`, sending datagrams and handling events.
    fn poll_active(&mut self) -> Option<Instant> {
        loop {
            let out = {
                let (rtc, _) = self.rtc.as_mut()?;
                rtc.poll_output()
            };
            match out {
                Ok(Output::Timeout(t)) => return Some(t),
                Ok(Output::Transmit(t)) => {
                    self.last_transmit = Some(t.destination);
                    if self.announced
                        && self.ice_disconnected_at.is_none()
                        && self.pending_rtc.is_none()
                    {
                        self.active_source = Some(t.destination);
                    }
                    if let Err(e) = self.socket.try_send_to(&t.contents, t.destination) {
                        tracing::debug!("remote udp send failed: {e}");
                    }
                }
                Ok(Output::Event(e)) => self.event(e),
                Err(e) => {
                    tracing::debug!("remote poll failed: {e}");
                    self.reason.get_or_insert_with(|| "webrtc error".into());
                    if let Some((rtc, _)) = &mut self.rtc {
                        rtc.disconnect();
                    }
                    return Some(Instant::now());
                }
            }
            if !self.rtc.as_ref().is_some_and(|(r, _)| r.is_alive()) {
                return Some(Instant::now());
            }
        }
    }

    /// Drains `poll_output` for an in-flight reconnect candidate without disturbing `self.rtc`.
    fn poll_pending(&mut self) -> Option<Instant> {
        self.poll_pending_inner().0
    }

    /// Drains `poll_pending` and returns whether at least one UDP datagram was transmitted.
    fn poll_pending_transmitted(&mut self) -> bool {
        self.poll_pending_inner().1
    }

    fn poll_pending_inner(&mut self) -> (Option<Instant>, bool) {
        let mut transmitted = false;
        loop {
            let out = {
                let Some(pending) = self.pending_rtc.as_mut() else {
                    return (None, transmitted);
                };
                pending.rtc.poll_output()
            };
            match out {
                Ok(Output::Timeout(t)) => return (Some(t), transmitted),
                Ok(Output::Transmit(t)) => {
                    transmitted = true;
                    if let Err(e) = self.socket.try_send_to(&t.contents, t.destination) {
                        tracing::debug!("remote pending udp send failed: {e}");
                    }
                }
                Ok(Output::Event(Event::Connected)) => {
                    self.promote_pending();
                    return (Some(Instant::now()), transmitted);
                }
                Ok(Output::Event(Event::Closed | Event::ChannelClose(_))) => {
                    self.pending_rtc = None;
                    return (None, transmitted);
                }
                Ok(Output::Event(_)) => {}
                Err(e) => {
                    tracing::debug!("remote pending poll failed: {e}");
                    self.pending_rtc = None;
                    return (None, transmitted);
                }
            }
            if !self.pending_rtc.as_ref().is_some_and(|p| p.rtc.is_alive()) {
                self.pending_rtc = None;
                return (None, transmitted);
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Connected => {
                if self.last_transmit.is_some() {
                    self.active_source = self.last_transmit;
                }
                if !self.announced {
                    self.announced = true;
                    let _ = self
                        .events
                        .send(HostEvent::AwaitingApproval { sas_code: self.sas });
                }
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                if self.announced {
                    tracing::info!("remote: no reply from the phone (ICE disconnected)");
                }
                if self.reconnect.is_some() {
                    self.ice_disconnected_at
                        .get_or_insert_with(tokio::time::Instant::now);
                    self.ice_disconnected_flag.store(true, Ordering::SeqCst);
                } else if self.announced {
                    self.end("connection lost");
                }
                // Before the first connection, running out of pairs is not final: a phone whose
                // browser sat in the background starts checking again when it comes back, which
                // revives the pairs. The desktop's own connect timeout bounds the wait.
            }
            Event::IceConnectionStateChange(
                IceConnectionState::Connected | IceConnectionState::Completed,
            ) => {
                if self.ice_disconnected_at.is_some() && self.suspended_at.is_none() {
                    tracing::info!("remote: phone answering again (ICE connected)");
                }
                self.ice_disconnected_at = None;
                self.ice_disconnected_flag.store(false, Ordering::SeqCst);
                if self.suspended_at.take().is_some() {
                    tracing::info!("remote: phone resumed its paused connection");
                    self.rotate_token_and_announce();
                }
                if !self.announced {
                    self.advance_stage(LinkStage::Securing);
                }
            }
            Event::Closed | Event::ChannelClose(_) => self.end("closed by phone"),
            Event::ChannelData(cd) => {
                if !self.approved {
                    tracing::warn!("dropped client frame before approval");
                    return;
                }
                // Real traffic on the old peer means it recovered; drop any unpinned dial-back
                // candidate early (a ClientHello-pinned reload or worker answer keeps racing).
                if self
                    .pending_rtc
                    .as_ref()
                    .is_some_and(|p| p.source.is_none())
                {
                    self.pending_rtc = None;
                }
                match self.reasm.push(&cd.data) {
                    Ok(Some(frame)) => match serde_json::from_slice::<ClientMsg>(&frame) {
                        Ok(ClientMsg::Pause) => {
                            if self.reconnect.is_some() {
                                tracing::info!("remote: phone page went to the background");
                                self.suspend();
                            }
                        }
                        Ok(ClientMsg::Resume) => {
                            if self.suspended_at.take().is_some() {
                                tracing::info!("remote: phone page is back");
                                self.ice_disconnected_at = None;
                                self.ice_disconnected_flag.store(false, Ordering::SeqCst);
                                self.rotate_token_and_announce();
                            }
                        }
                        Ok(m) => {
                            // A probe can cross the new token's `Hello`; only a real request
                            // shows the phone has it, so the previous token stays until then.
                            if !matches!(m, ClientMsg::Ping) {
                                if let Some(rh) = &self.reconnect {
                                    if rh.token_tx.borrow().previous.is_some() {
                                        rh.token_tx.send_modify(|t| t.previous = None);
                                    }
                                }
                            }
                            let _ = self.events.send(HostEvent::ClientMessage(m));
                        }
                        Err(e) => tracing::warn!("skipped unknown client frame: {e}"),
                    },
                    Ok(None) => {}
                    Err(e) => tracing::warn!("bad client chunk: {e}"),
                }
            }
            Event::PeerStats(stats) => {
                let now = Instant::now();
                let dt_secs = self
                    .last_stats_at
                    .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
                    .filter(|&dt| dt >= 0.05);
                let d_tx = stats.peer_bytes_tx.saturating_sub(self.peer_bytes_tx);
                let d_rx = stats.peer_bytes_rx.saturating_sub(self.peer_bytes_rx);
                let tx_bps = dt_secs.map_or(0, |dt| (d_tx as f64 / dt).round() as u64);
                let rx_bps = dt_secs.map_or(0, |dt| (d_rx as f64 / dt).round() as u64);
                self.peer_bytes_tx = stats.peer_bytes_tx;
                self.peer_bytes_rx = stats.peer_bytes_rx;
                self.last_stats_at = Some(now);
                let rtt = stats
                    .selected_candidate_pair
                    .as_ref()
                    .and_then(|p| p.current_round_trip_time)
                    .or(stats.rtt);
                let snap = LinkMetrics {
                    rtt,
                    bytes_tx: self.bytes_tx_base.saturating_add(self.peer_bytes_tx),
                    bytes_rx: self.bytes_rx_base.saturating_add(self.peer_bytes_rx),
                    tx_bps,
                    rx_bps,
                    is_lan: self.active_source.map(is_lan_addr),
                    peer: self.active_source,
                    reconnects: self.reconnects,
                };
                *self.metrics.lock().unwrap_or_else(|e| e.into_inner()) = Some(snap);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_from_hex_rejects_non_ascii_and_malformed() {
        assert!(token_from_hex(&"é".repeat(16)).is_err());
        assert!(token_from_hex(&"zz".repeat(16)).is_err());
        assert!(token_from_hex("abc").is_err());
        assert_eq!(token_from_hex(&"ab".repeat(16)).unwrap(), [0xab; 16]);
    }
}
