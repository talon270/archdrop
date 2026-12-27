/* ─────────────────────────────────────────────────────────────────────────────
   ANDROP · PHONE
   · wake: the Bluetooth signal that makes Android announce itself on Wi-Fi
   · Code: the QR code on the screen, and the check that a phone has read it
   · find: watch the announcements until one carries the proof
   · transfer: one encrypted send, and the truth about how it ended
   Public: send, bluetooth_on, Code, Payload, Update, Failure
   With receive.rs, the only file that touches rqs_lib.
   ───────────────────────────────────────────────────────────────────────────── */
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, Payload as Sealed};
use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use p256::elliptic_curve::{rand_core::OsRng, sec1::ToEncodedPoint};
use p256::SecretKey;
use rqs_lib::channel::Message;
use rqs_lib::errors::AppError;
use rqs_lib::hdl::OutboundRequest;
use rqs_lib::sharing_nearby::connection_response_frame::Status;
use rqs_lib::utils::RemoteDeviceInfo;
use rqs_lib::{DeviceType, OutboundPayload, TextPayloadType, TransferState};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

pub const SERVICE: &str = "_FC9F5ED42C8A._tcp.local.";
const WAKE_UUID: &str = "0000fe2c-0000-1000-8000-00805f9b34fb";
const WAKE_PREFIX: [u8; 14] = [0xfc, 0x12, 0x8e, 0x01, 0x42, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// Phones seem to ignore a signal they have heard before, so it gets new random bytes this often.
const RENEW_WAKE: Duration = Duration::from_secs(12);

/// How long a code can be scanned. The Bluetooth signal runs as long, and it should not run for ever.
pub const VALID_FOR: Duration = Duration::from_secs(120);

const CONNECT: Duration = Duration::from_secs(5);
const HANDSHAKE: Duration = Duration::from_secs(20);
/// How long the question may stay open on the phone.
const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 120 });
/// The kernel gives up on a dead connection after this, instead of about 15 minutes.
const DEAD: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub enum Payload {
    Files(Vec<PathBuf>),
    Text(String),
    Link(String),
}

/// What the window has to show.
#[derive(Debug, Clone)]
pub enum Update {
    /// The phone has the offer. It asks its owner only when it does not trust the code.
    Offered { phone: String, pin: String },
    Progress { phone: String, sent: u64, total: u64 },
}

pub type Updates = mpsc::UnboundedSender<Update>;

#[derive(Debug, PartialEq)]
pub enum Failure {
    NotScanned,
    BluetoothOff,
    Bluetooth(String),
    Unreachable(String),
    Strange(String),
    NoAnswer(String),
    Declined(String),
    NoSpace(String),
    Refused(String),
    Cancelled(String),
    Changed(String),
    Unconfirmed(String),
    Dropped { phone: String, percent: u64 },
}

/// Written for a window that says "Not sent": the cause, and what to do.
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        use Failure::*;
        match self {
            NotScanned => write!(f, "Nobody scanned the code in 2 minutes."),
            BluetoothOff => write!(f, "Bluetooth is off on this PC, and the phone cannot be found without it."),
            Bluetooth(e) => write!(f, "Bluetooth on this PC failed: {e}"),
            Unreachable(p) => write!(f, "{p} scanned the code, but it does not take the connection. Check that it uses the same Wi-Fi as this PC."),
            Strange(e) => write!(f, "The phone answered in a way androp does not know: {e}"),
            NoAnswer(p) => write!(f, "Nobody tapped Accept on {p}."),
            Declined(p) => write!(f, "Declined on {p}."),
            NoSpace(p) => write!(f, "{p} has not enough free space."),
            Refused(p) => write!(f, "{p} does not take this kind of file."),
            Cancelled(p) => write!(f, "Cancelled on {p}. The transfer is not complete."),
            Changed(name) => write!(f, "{name} changed during the send. The phone's copy is not good. Send it again."),
            Unconfirmed(p) => write!(f, "{p} took everything but did not confirm it. Check if it is on the phone."),
            Dropped { phone, percent } => {
                write!(f, "The connection stopped at {percent}%. The transfer is not complete on {phone}.")
            }
        }
    }
}

/// The one way to send. Returns the name of the phone that has everything.
pub async fn send(payload: Payload, code: &Code, updates: &Updates) -> Result<String, Failure> {
    let adapter = adapter().await?;
    if !adapter.is_powered().await.map_err(broken)? {
        return Err(Failure::BluetoothOff);
    }
    // The signal runs only while we look: constant Bluetooth traffic keeps keyboards from reconnecting.
    let phone = tokio::select! {
        found = find(code) => found?,
        failed = wake(&adapter) => return Err(Failure::Bluetooth(failed)),
    };
    transfer(phone.addr, &phone.name, payload, code, updates).await?;
    Ok(phone.name)
}

/* ── wake ─────────────────────────────────────────────────────────────────── */

fn broken(e: bluer::Error) -> Failure {
    Failure::Bluetooth(e.to_string())
}

async fn adapter() -> Result<bluer::Adapter, Failure> {
    bluer::Session::new().await.map_err(broken)?.default_adapter().await.map_err(broken)
}

/// Only for a click on the button that says so.
pub async fn bluetooth_on() -> Result<(), Failure> {
    adapter().await?.set_powered(true).await.map_err(broken)
}

/// Send the signal for ever. Comes back only with the reason why it cannot.
async fn wake(adapter: &bluer::Adapter) -> String {
    loop {
        let mut data = WAKE_PREFIX.to_vec();
        data.extend_from_slice(&rand::random::<[u8; 10]>());
        let signal = bluer::adv::Advertisement {
            advertisement_type: bluer::adv::Type::Broadcast,
            service_data: [(WAKE_UUID.parse().expect("a constant"), data)].into(),
            min_interval: Some(Duration::from_millis(100)),
            max_interval: Some(Duration::from_millis(150)),
            ..Default::default()
        };
        match adapter.advertise(signal).await {
            Ok(_on_air) => tokio::time::sleep(RENEW_WAKE).await,
            Err(e) => return e.to_string(),
        }
    }
}

/* ── the code ─────────────────────────────────────────────────────────────── */

/// The name of a phone, fit for the window. Its owner chose it, and anybody can be the owner.
pub fn shown(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    if name.trim().is_empty() { "the phone".into() } else { name.trim().into() }
}

/// Guard 1. The code on the screen, made new for each window: nothing else asks who gets the files,
/// so a phone that read an older code must get nothing.
/// The limit is the protocol's: another device on this Wi-Fi could copy a phone's proof and race it.
pub struct Code {
    key: SecretKey,
    token: [u8; 16],
    seal: [u8; 16],
    pub link: String,
}

impl Code {
    pub fn new() -> Code {
        Code::from_key(SecretKey::random(&mut OsRng))
    }

    fn from_key(key: SecretKey) -> Code {
        let mut public = vec![0, 0];
        public.extend_from_slice(key.public_key().to_encoded_point(true).as_bytes());
        let derive = |purpose: &str| {
            let mut out = [0; 16];
            let kdf = hkdf::Hkdf::<sha2::Sha256>::new(None, &public);
            kdf.expand(purpose.as_bytes(), &mut out).expect("16 bytes is a valid length");
            out
        };
        Code {
            token: derive("advertisingContext"),
            seal: derive("encryptionKey"),
            link: format!("https://quickshare.google/qrcode#key={}", URL_SAFE_NO_PAD.encode(&public)),
            key,
        }
    }

    /// The name of the phone, if its announcement proves that it read this code.
    /// Layout: 1 byte of flags, 16 random bytes, a length and the name unless the phone hides it, then
    /// fields of type, length, value. In field 1 a visible phone puts the token, and a hidden phone
    /// puts its name, sealed with a key from the code.
    fn read_by(&self, record: &str) -> Option<String> {
        let b = URL_SAFE_NO_PAD.decode(record.trim_end_matches('=')).ok()?;
        let hidden = b.first()? & 0x10 != 0;
        let mut rest = b.get(17..)?;
        let mut take = |header: usize| {
            let len = *rest.get(header - 1)? as usize;
            let field = (rest[0], rest.get(header..header + len)?);
            rest = &rest[header + len..];
            Some(field)
        };
        let name = if hidden { &[] } else { take(1)?.1 };
        while let Some((kind, value)) = take(2) {
            let name = match value {
                _ if kind != 1 => continue,
                token if token == self.token => name.to_vec(),
                sealed if sealed.len() > 28 => {
                    let sealed_name = Sealed { msg: &sealed[12..], aad: &self.token };
                    let cipher = Aes128Gcm::new(&self.seal.into());
                    match cipher.decrypt(Nonce::from_slice(&sealed[..12]), sealed_name) {
                        Ok(name) => name,
                        Err(_) => continue,
                    }
                }
                _ => continue,
            };
            return Some(shown(&String::from_utf8_lossy(&name)));
        }
        None
    }
}

/* ── find ─────────────────────────────────────────────────────────────────── */

struct Phone {
    name: String,
    addr: SocketAddr,
}

/// Its thread would outlive a cancelled send.
struct Watch(ServiceDaemon);

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

/// The first phone that read the code.
async fn find(code: &Code) -> Result<Phone, Failure> {
    let strange = |e: mdns_sd::Error| Failure::Strange(e.to_string());
    let watch = Watch(ServiceDaemon::new().map_err(strange)?);
    let events = watch.0.browse(SERVICE).map_err(strange)?;
    let scanned = async {
        loop {
            match events.recv_async().await {
                Ok(ServiceEvent::ServiceResolved(s)) => {
                    let ip = s.addresses.iter().map(|a| a.to_ip_addr()).find(|ip| ip.is_ipv4());
                    let name = s.get_property_val_str("n").and_then(|record| code.read_by(record));
                    if let (Some(ip), Some(name)) = (ip, name) {
                        return Ok(Phone { name, addr: (ip, s.port).into() });
                    }
                }
                Ok(_) => {}
                Err(e) => return Err(Failure::Strange(e.to_string())),
            }
        }
    };
    timeout(VALID_FOR, scanned).await.unwrap_or(Err(Failure::NotScanned))
}

/* ── transfer ─────────────────────────────────────────────────────────────── */

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Handshake,
    Asking,
    Sending,
}

/// Guard 2. Success means that the phone accepted and acknowledged every byte.
pub async fn transfer(
    addr: SocketAddr,
    phone: &str,
    payload: Payload,
    code: &Code,
    updates: &Updates,
) -> Result<(), Failure> {
    let unreachable = || Failure::Unreachable(phone.into());
    let socket = timeout(CONNECT, TcpStream::connect(addr))
        .await
        .map_err(|_| unreachable())?
        .map_err(|_| unreachable())?;
    let _ = socket2::SockRef::from(&socket).set_tcp_user_timeout(Some(DEAD));
    let _ = socket.set_nodelay(true);

    let offer = match payload {
        Payload::Files(paths) => {
            OutboundPayload::Files(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect())
        }
        Payload::Text(text) => OutboundPayload::Text { text, text_type: TextPayloadType::Text },
        Payload::Link(text) => OutboundPayload::Text { text, text_type: TextPayloadType::Url },
    };
    let (tx, mut events) = tokio::sync::broadcast::channel(1024);
    let id: [u8; 4] = std::array::from_fn(|_| b'A' + rand::random::<u8>() % 26);
    let info = RemoteDeviceInfo { name: phone.into(), device_type: DeviceType::Phone };
    let mut out = OutboundRequest::new(id, socket, "androp".into(), tx, offer, info, Some(code.key.clone()));

    let mut stage = Stage::Handshake;
    let mut deadline = tokio::time::Instant::now() + HANDSHAKE;
    let (mut sent, mut total, mut shown) = (0u64, 0u64, None::<Instant>);

    // Boxed so that `out` is free again when the work is over.
    let ended: Result<(), Option<anyhow::Error>> = {
        let mut work = Box::pin(async {
            out.send_connection_request().await?;
            out.send_ukey2_client_init().await?;
            while out.state.state != TransferState::Finished {
                out.handle().await?;
            }
            anyhow::Ok(())
        });
        loop {
            tokio::select! {
                biased;
                event = events.recv() => {
                    let Ok(event) = event else { continue };
                    let Message::Client(c) = event.msg else { continue };
                    let Some(meta) = c.metadata else { continue };
                    let next = match c.state {
                        Some(TransferState::SendingFiles) => Stage::Sending,
                        Some(TransferState::SentIntroduction) => Stage::Asking,
                        _ => stage,
                    };
                    if next == Stage::Asking && stage != next {
                        deadline = tokio::time::Instant::now() + ANSWER;
                        let pin = meta.pin_code.clone().unwrap_or_default();
                        let _ = updates.send(Update::Offered { phone: phone.into(), pin });
                    }
                    stage = next;
                    if stage == Stage::Sending {
                        (sent, total) = (meta.ack_bytes, meta.total_bytes);
                        if shown.is_none_or(|t| t.elapsed() > Duration::from_millis(200)) {
                            shown = Some(Instant::now());
                            let _ = updates.send(Update::Progress { phone: phone.into(), sent, total });
                        }
                    }
                }
                done = &mut work => break done.map_err(Some),
                // The library and the kernel watch the clock while data moves.
                _ = tokio::time::sleep_until(deadline), if stage != Stage::Sending => break Err(None),
            }
        }
    };

    let Err(error) = ended else { return Ok(()) };
    let phone = phone.to_string();
    match error.as_ref().and_then(|e| e.downcast_ref()) {
        Some(AppError::FileChanged(name)) => return Err(Failure::Changed(name.clone())),
        Some(AppError::Unconfirmed) => return Err(Failure::Unconfirmed(phone)),
        _ => {}
    }
    Err(match (out.refusal, stage) {
        (Some(Status::NotEnoughSpace), _) => Failure::NoSpace(phone),
        (Some(Status::UnsupportedAttachmentType), _) => Failure::Refused(phone),
        (Some(Status::TimedOut), _) => Failure::NoAnswer(phone),
        (Some(_), _) => Failure::Declined(phone),
        _ if out.state.state == TransferState::Cancelled => Failure::Cancelled(phone),
        (None, Stage::Handshake) => {
            Failure::Strange(error.map_or("it went silent".into(), |e| e.to_string()))
        }
        (None, Stage::Asking) => Failure::NoAnswer(phone),
        // Never 100: the last bytes left this PC, but the phone did not confirm them.
        (None, Stage::Sending) => {
            Failure::Dropped { phone, percent: (sent * 100).checked_div(total).unwrap_or(0).min(99) }
        }
    })
}

#[cfg(test)]
#[path = "phone_tests.rs"]
mod tests;
