/* ─────────────────────────────────────────────────────────────────────────────
   ANDROP · RECEIVE
   · announce: this PC in the phone's Quick Share list, only while somebody waits for a transfer
   · first_offer: take connections until one makes an offer, and see that offer to its end
   · Guard 1: nothing is kept before the click. rqs_lib refuses what comes early
   · Guard 2: "received" means that every byte is there, under the file's real name
   Public: receive, Update, Arrival, Content, Failure, Stopped
   With phone.rs, the only file that touches rqs_lib.
   ───────────────────────────────────────────────────────────────────────────── */
use std::fmt;
use std::path::Path;
use std::time::{Duration, Instant};

use gtk::gio::{self, prelude::FileExt};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use rqs_lib::channel::{ChannelMessage, Message, TransferAction};
use rqs_lib::errors::AppError;
use rqs_lib::hdl::info::{TransferPayload, TransferPayloadKind};
use rqs_lib::hdl::InboundRequest;
use rqs_lib::sharing_nearby::connection_response_frame::Status;
use rqs_lib::utils::{gen_mdns_endpoint_info, gen_mdns_name};
use rqs_lib::{DeviceType, TransferState};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::items::Item;
use crate::phone::{shown, SERVICE};

/// Fixed, so that one firewall rule is enough. Packet uses the same port.
const PORT: u16 = 9300;
/// A phone makes its offer in less than a second. A port scan never does.
const OFFER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// A Nothing Phone 4a gives up after 62 s and says so. This is for a phone that does not say it.
const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 90 });
/// A phone sends a sign of life about every 8 s. Wi-Fi that goes away sends nothing.
const SILENCE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });
/// How long a "no" may take to reach the phone.
const GOODBYE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
/// Each file is a row in the window and an open file, and a stranger can offer 100,000 of them.
const MOST_FILES: usize = 500;

/// What the window has to show.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Asking { phone: String, pin: String, items: Vec<Item> },
    Progress { phone: String, sent: u64, total: u64 },
}

#[derive(Debug, PartialEq)]
pub enum Content {
    Files,
    /// A link comes this way too. `items::link_in` finds it.
    Text(String),
}

#[derive(Debug, PartialEq)]
pub struct Arrival {
    pub phone: String,
    pub content: Content,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    PortTaken,
    Network(String),
    Disk(String),
    Unanswered(String),
    NoSpace(String),
    TooMany(String),
    Unsupported(String),
    Cancelled(String),
    Incomplete(String),
    Dropped(String),
}

/// `saved` holds the places in the offer of the files that are complete all the same.
#[derive(Debug, PartialEq)]
pub struct Stopped {
    pub why: Failure,
    pub saved: Vec<usize>,
}

impl From<Failure> for Stopped {
    fn from(why: Failure) -> Stopped {
        Stopped { why, saved: vec![] }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        use Failure::*;
        match self {
            PortTaken => write!(f, "Phones cannot see this PC: Packet or another androp window is receiving already. Sending still works."),
            Network(e) => write!(f, "Phones cannot see this PC: {e}. Sending still works."),
            Disk(e) => write!(f, "The files could not be written: {e}."),
            Unanswered(p) => write!(f, "{p} stopped waiting for an answer. Send it again."),
            NoSpace(p) => write!(f, "{p} wanted to send more than this disk can hold."),
            TooMany(p) => write!(f, "{p} wanted to send more than {MOST_FILES} files. Send fewer at a time."),
            Unsupported(p) => write!(f, "{p} wanted to send something that androp does not take. It takes files, links and text."),
            Cancelled(p) => write!(f, "Cancelled on {p}."),
            Incomplete(name) => write!(f, "{name} did not arrive whole. Send it again."),
            Dropped(p) => write!(f, "The connection to {p} stopped. Send the missing files again."),
        }
    }
}

/// Show this PC to phones until one offer has ended. `answer` carries the click. `None` means declined.
pub async fn receive(
    folder: &Path,
    updates: &mpsc::UnboundedSender<Update>,
    answer: &mut mpsc::Receiver<bool>,
) -> Result<Option<Arrival>, Stopped> {
    let listener = bind(PORT).await?;
    let _sign = announce(PORT)?;
    first_offer(listener, folder, updates, answer).await
}

fn network(e: impl fmt::Display) -> Failure {
    Failure::Network(e.to_string())
}

async fn bind(port: u16) -> Result<TcpListener, Stopped> {
    TcpListener::bind(("0.0.0.0", port)).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => Failure::PortTaken.into(),
        _ => network(e).into(),
    })
}

/* ── announce ─────────────────────────────────────────────────────────────── */

struct Sign(ServiceDaemon);

/// Says goodbye, or the phone lists this PC for minutes after the window has closed.
impl Drop for Sign {
    fn drop(&mut self) {
        if let Ok(done) = self.0.shutdown() {
            let _ = done.recv_timeout(Duration::from_millis(500));
        }
    }
}

/// The name that phones show for this PC.
pub fn pc_name() -> String {
    shown(&std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_else(|_| "Linux PC".into()))
}

fn announce(port: u16) -> Result<Sign, Failure> {
    let id: [u8; 4] = std::array::from_fn(|_| b'A' + rand::random::<u8>() % 26);
    let name = gen_mdns_name(id);
    let record = gen_mdns_endpoint_info(DeviceType::Laptop as u8, &pc_name());
    let host = format!("androp-{}.local.", String::from_utf8_lossy(&id).to_lowercase());
    let properties = [("n", record.as_str())];
    // It follows the PC to another network by itself.
    let info = ServiceInfo::new(SERVICE, &name, &host, "", port, &properties[..]).map_err(network)?.enable_addr_auto();
    let sign = Sign(ServiceDaemon::new().map_err(network)?);
    // `bind` listens on IPv4 only.
    sign.0.disable_interface(IfKind::IPv6).map_err(network)?;
    sign.0.register(info).map_err(network)?;
    Ok(sign)
}

/* ── one offer ────────────────────────────────────────────────────────────── */

/// shortcut: one connection at a time, take them side by side if silent ones ever hold up a phone.
async fn first_offer(
    listener: TcpListener,
    folder: &Path,
    updates: &mpsc::UnboundedSender<Update>,
    answer: &mut mpsc::Receiver<bool>,
) -> Result<Option<Arrival>, Stopped> {
    loop {
        let (socket, _) = listener.accept().await.map_err(network)?;
        if let Some(end) = talk(socket, folder, updates, answer).await {
            return end;
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Handshake,
    Asking,
    Refusing,
    Receiving,
}

/// `None` if the other side never made an offer. Then nobody has to know about it.
async fn talk(
    socket: TcpStream,
    folder: &Path,
    updates: &mpsc::UnboundedSender<Update>,
    answer: &mut mpsc::Receiver<bool>,
) -> Option<Result<Option<Arrival>, Stopped>> {
    let _ = socket.set_nodelay(true);
    let (tx, _keep) = tokio::sync::broadcast::channel(1024);
    let say = |action| {
        let _ = tx.send(ChannelMessage { id: "pc".into(), msg: Message::Lib { action } });
    };
    let mut link = InboundRequest::new(socket, "pc".into(), folder.into(), tx.clone());

    let mut stage = Stage::Handshake;
    let mut deadline = tokio::time::Instant::now() + OFFER;
    let mut refused: Option<Failure> = None;
    let mut clicked: Option<bool> = None;
    let mut phone = String::new();
    let mut last_shown = None::<Instant>;

    let ended: Option<anyhow::Error> = loop {
        let step = {
            let mut next = std::pin::pin!(link.handle());
            loop {
                tokio::select! {
                    step = &mut next => break Some(step),
                    // Never drop `next` for a click: it can be in the middle of a message.
                    Some(yes) = answer.recv(), if stage == Stage::Asking && clicked != Some(false) => {
                        clicked = Some(yes);
                        if !yes {
                            deadline = tokio::time::Instant::now() + GOODBYE;
                        }
                        say(if yes { TransferAction::ConsentAccept } else { TransferAction::ConsentDecline(Status::Reject) });
                    }
                    _ = tokio::time::sleep_until(deadline) => break None,
                }
            }
        };
        match step {
            Some(Err(e)) => break Some(e),
            // After a click the phone is only told by a dropped connection: the click may still wait its turn.
            None if stage == Stage::Asking && clicked.is_none() => {
                say(TransferAction::ConsentDecline(Status::TimedOut));
                refused = Some(Failure::Unanswered(phone.clone()));
                (stage, deadline) = (Stage::Refusing, tokio::time::Instant::now() + GOODBYE);
            }
            None => break None,
            Some(Ok(())) => {}
        }

        if stage == Stage::Handshake && link.state.state == TransferState::WaitingForUserConsent {
            let named = link.state.remote_device_info.as_ref().map(|d| d.name.as_str());
            phone = shown(named.unwrap_or_default());
            // The library has refused an offer that it cannot describe.
            let Some(meta) = &link.state.transfer_metadata else {
                return Some(Err(Failure::Unsupported(phone).into()));
            };
            let no = match meta.payload_kind {
                TransferPayloadKind::WiFi => {
                    Some((Status::UnsupportedAttachmentType, Failure::Unsupported(phone.clone())))
                }
                _ if link.offered.len() > MOST_FILES => {
                    Some((Status::UnsupportedAttachmentType, Failure::TooMany(phone.clone())))
                }
                _ if free_space(folder).is_some_and(|free| meta.total_bytes > free) => {
                    Some((Status::NotEnoughSpace, Failure::NoSpace(phone.clone())))
                }
                _ => None,
            };
            if let Some((status, why)) = no {
                say(TransferAction::ConsentDecline(status));
                refused = Some(why);
                (stage, deadline) = (Stage::Refusing, tokio::time::Instant::now() + GOODBYE);
                continue;
            }
            let one = |name: &str| vec![Item { name: name.into(), size: 0 }];
            let items = match meta.payload_kind {
                TransferPayloadKind::Url => one("A link"),
                TransferPayloadKind::Text => one("A text"),
                _ => link.offered.iter().map(|f| Item { name: f.name.clone(), size: f.size }).collect(),
            };
            // A click that was meant for an earlier question.
            while answer.try_recv().is_ok() {}
            let pin = meta.pin_code.clone().unwrap_or_default();
            let _ = updates.send(Update::Asking { phone: phone.clone(), pin, items });
            (stage, deadline) = (Stage::Asking, tokio::time::Instant::now() + ANSWER);
        }
        if link.state.state == TransferState::ReceivingFiles {
            (stage, deadline) = (Stage::Receiving, tokio::time::Instant::now() + SILENCE);
            if last_shown.is_none_or(|t| t.elapsed() > Duration::from_millis(200)) {
                last_shown = Some(Instant::now());
                let (sent, total) = link.state.transfer_metadata.as_ref().map_or((0, 0), |m| (m.ack_bytes, m.total_bytes));
                let _ = updates.send(Update::Progress { phone: phone.clone(), sent, total });
            }
        }
    };

    if stage == Stage::Handshake {
        return None;
    }
    if let Some(why) = refused {
        return Some(Err(why.into()));
    }
    let why = match (&link.state.state, ended.as_ref().and_then(|e| e.downcast_ref())) {
        (TransferState::Finished, _) => {
            let content = match link.state.transfer_metadata.as_mut().and_then(|m| m.payload.take()) {
                Some(TransferPayload::Text(text) | TransferPayload::Url(text)) => Content::Text(text),
                _ => Content::Files,
            };
            return Some(Ok(Some(Arrival { phone, content })));
        }
        (TransferState::Rejected, _) => return Some(Ok(None)),
        _ if stage == Stage::Asking && clicked == Some(false) => return Some(Ok(None)),
        (_, Some(AppError::Disk(e))) => Failure::Disk(e.clone()),
        (_, Some(AppError::Incomplete(name))) => Failure::Incomplete(name.clone()),
        _ if stage == Stage::Asking => Failure::Unanswered(phone),
        (TransferState::Cancelled, _) => Failure::Cancelled(phone),
        _ => Failure::Dropped(phone),
    };
    Some(Err(Stopped { why, saved: link.saved.iter().map(|s| s.0).collect() }))
}

/// `None` if the system does not say. Then the write itself has to fail.
fn free_space(folder: &Path) -> Option<u64> {
    let info = gio::File::for_path(folder).query_filesystem_info("filesystem::free", gio::Cancellable::NONE).ok()?;
    Some(info.attribute_uint64("filesystem::free"))
}

#[cfg(test)]
#[path = "receive_tests.rs"]
mod tests;
