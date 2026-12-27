//! Attacks on the receiving half. The library's own sender plays a phone up to the offer. From there the
//! tests send what they like, because a stranger on the same Wi-Fi can do that too.
use std::fs;
use std::path::PathBuf;

use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::*;
use crate::channel::{Message, TransferAction};
use crate::hdl::InboundRequest;
use crate::sharing_nearby::connection_response_frame::Status;
use crate::utils::safe_name;

/// An empty folder that goes away by itself when the test passes.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("androp-{}-{name}", std::process::id()));
        fs::create_dir_all(path.join("in")).unwrap();
        Folder(path)
    }

    fn inbox(&self) -> PathBuf {
        self.0.join("in")
    }

    /// Every name and content in the inbox.
    fn holds(&self) -> Vec<(String, Vec<u8>)> {
        let mut all: Vec<_> = fs::read_dir(self.inbox())
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().into_string().unwrap(), fs::read(e.path()).unwrap()))
            .collect();
        all.sort();
        all
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct End {
    error: anyhow::Error,
    state: TransferState,
    saved: Vec<(usize, PathBuf)>,
    /// What the PC would have shown as arrived.
    payload: Option<TransferPayload>,
}

impl End {
    fn app_error(&self) -> Option<&AppError> {
        self.error.downcast_ref()
    }
}

/// A phone that has shaken hands and can now send any offer. The PC accepts only if `accepts`.
async fn phone(folder: &Folder, accepts: bool) -> (OutboundRequest, JoinHandle<End>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let inbox = folder.inbox();
    let pc = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (tx, mut rx) = tokio::sync::broadcast::channel::<ChannelMessage>(4096);
        let mut pc = InboundRequest::new(socket, "pc".into(), inbox, tx.clone());
        tokio::spawn(async move {
            while let Ok(m) = rx.recv().await {
                let Message::Client(c) = m.msg else { continue };
                if accepts && c.state == Some(TransferState::WaitingForUserConsent) {
                    let msg = Message::Lib { action: TransferAction::ConsentAccept };
                    let _ = tx.send(ChannelMessage { id: "pc".into(), msg });
                }
            }
        });
        let error = loop {
            if let Err(e) = pc.handle().await {
                break e;
            }
        };
        End {
            error,
            state: pc.state.state.clone(),
            saved: pc.saved.clone(),
            payload: pc.state.transfer_metadata.as_ref().and_then(|m| m.payload.clone()),
        }
    });
    (stranger(addr).await, pc)
}

async fn stranger(addr: std::net::SocketAddr) -> OutboundRequest {
    let (tx, _) = tokio::sync::broadcast::channel(4096);
    let info = RemoteDeviceInfo { name: "pc".into(), device_type: DeviceType::Laptop };
    let socket = TcpStream::connect(addr).await.unwrap();
    let nothing = OutboundPayload::Files(vec![]);
    let mut phone = OutboundRequest::new(*b"ABCD", socket, "phone".into(), tx, nothing, info, None);
    phone.send_connection_request().await.unwrap();
    phone.send_ukey2_client_init().await.unwrap();
    while phone.state.state != TransferState::SentPairedKeyResult {
        phone.handle().await.unwrap();
    }
    phone
}

async fn end(pc: JoinHandle<End>) -> End {
    tokio::time::timeout(Duration::from_secs(5), pc).await.expect("it must end").expect("it must not panic")
}

impl OutboundRequest {
    async fn say(&mut self, v1: sharing_nearby::V1Frame) {
        let version = Some(sharing_nearby::frame::Version::V1.into());
        self.send_encrypted_frame(&sharing_nearby::Frame { version, v1: Some(v1) }).await.unwrap();
    }

    async fn offer(&mut self, introduction: IntroductionFrame) {
        let kind = Some(sharing_nearby::v1_frame::FrameType::Introduction.into());
        self.say(sharing_nearby::V1Frame { r#type: kind, introduction: Some(introduction), ..Default::default() }).await;
    }

    /// Payload 1 is the first file, 2 the second. The PC gets time to accept.
    async fn offer_files(&mut self, files: &[(&str, i64)]) {
        let file = |(i, (name, size)): (usize, &(&str, i64))| FileMetadata {
            payload_id: Some(i as i64 + 1),
            name: Some(name.to_string()),
            size: Some(*size),
            ..Default::default()
        };
        let file_metadata = files.iter().enumerate().map(file).collect();
        self.offer(IntroductionFrame { file_metadata, ..Default::default() }).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    /// Errors are for the PC to report: it may have closed already.
    async fn push(&mut self, kind: payload_header::PayloadType, id: i64, body: &[u8], ends: bool) {
        let header = PayloadHeader {
            id: Some(id),
            r#type: Some(kind.into()),
            total_size: Some(body.len() as i64),
            ..Default::default()
        };
        let _ = self.send_chunk(&header, 0, body.to_vec()).await;
        if ends {
            let _ = self.send_chunk(&header, body.len() as i64, vec![]).await;
        }
    }

    async fn send_with_flag(&mut self, id: i64, body: &[u8]) {
        let header = PayloadHeader {
            id: Some(id),
            r#type: Some(payload_header::PayloadType::File.into()),
            total_size: Some(body.len() as i64),
            ..Default::default()
        };
        let payload_chunk = Some(PayloadChunk { offset: Some(0), flags: Some(1), body: Some(body.to_vec()) });
        let transfer = PayloadTransferFrame {
            packet_type: Some(PacketType::Data.into()),
            payload_chunk,
            payload_header: Some(header),
            ..Default::default()
        };
        let kind = Some(location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into());
        let v1 = location_nearby_connections::V1Frame {
            r#type: kind,
            payload_transfer: Some(transfer),
            ..Default::default()
        };
        let version = Some(location_nearby_connections::offline_frame::Version::V1.into());
        self.encrypt_and_send(&OfflineFrame { version, v1: Some(v1) }).await.unwrap();
    }

    async fn push_file(&mut self, id: i64, body: &[u8]) {
        self.push(payload_header::PayloadType::File, id, body, true).await;
    }
}

#[test]
fn names_stay_in_the_folder() {
    for (offered, safe) in [
        ("a.txt", "a.txt"),
        ("../a.txt", "a.txt"),
        ("/etc/x", "x"),
        ("a/..", "file"),
        ("..", "file"),
        (".", "file"),
        ("", "file"),
        ("a\n\u{1b}[31mb.txt", "a[31mb.txt"),
        ("न.txt", "न.txt"),
    ] {
        assert_eq!(safe_name(offered), safe, "{offered:?}");
    }
    for long in ["a".repeat(300), "न".repeat(100)] {
        let name = safe_name(&format!("{long}.pdf"));
        assert!(name.len() <= 240 && name.ends_with(".pdf"), "{name}");
    }
}

#[tokio::test]
async fn an_offered_path_is_only_a_name() {
    let folder = Folder::new("path");
    let (mut phone, pc) = phone(&folder, true).await;
    phone.offer_files(&[("../escaped.txt", 3)]).await;
    phone.push_file(1, b"abc").await;
    assert_eq!(end(pc).await.saved, [(0, folder.inbox().join("escaped.txt"))]);
    assert!(!folder.0.join("escaped.txt").exists());
}

#[tokio::test]
async fn a_link_before_accept_is_refused() {
    let folder = Folder::new("early-link");
    let (mut phone, pc) = phone(&folder, false).await;
    let link = TextMetadata {
        r#type: Some(sharing_nearby::text_metadata::Type::Url.into()),
        payload_id: Some(1),
        ..Default::default()
    };
    phone.offer(IntroductionFrame { text_metadata: vec![link], ..Default::default() }).await;
    phone.push(payload_header::PayloadType::Bytes, 1, b"https://a.in", true).await;
    let end = end(pc).await;
    assert_ne!(end.state, TransferState::Finished);
    assert!(end.payload.is_none(), "{:?}", end.payload);
}

#[tokio::test]
async fn a_file_before_accept_is_refused() {
    let folder = Folder::new("early-file");
    let (mut phone, pc) = phone(&folder, false).await;
    phone.offer_files(&[("x.txt", 3)]).await;
    phone.push_file(1, b"abc").await;
    assert_ne!(end(pc).await.state, TransferState::Finished);
    assert_eq!(folder.holds(), []);
}

#[tokio::test]
async fn two_files_with_one_name_both_arrive() {
    let folder = Folder::new("same-name");
    let (mut phone, pc) = phone(&folder, true).await;
    phone.offer_files(&[("x.txt", 5), ("x.txt", 3)]).await;
    phone.push_file(1, b"aaaaa").await;
    phone.push_file(2, b"bbb").await;
    let end = end(pc).await;
    assert_eq!(end.state, TransferState::Finished);
    assert_eq!(folder.holds(), [("x (1).txt".into(), b"bbb".to_vec()), ("x.txt".into(), b"aaaaa".to_vec())]);
    assert_eq!(end.saved, [(0, folder.inbox().join("x.txt")), (1, folder.inbox().join("x (1).txt"))]);
}

#[tokio::test]
async fn an_existing_file_is_not_replaced() {
    let folder = Folder::new("existing");
    let (mut phone, pc) = phone(&folder, true).await;
    phone.offer_files(&[("x.txt", 3)]).await;
    // It appears after the PC accepted, when the name was still free.
    fs::write(folder.inbox().join("x.txt"), b"mine").unwrap();
    phone.push_file(1, b"new").await;
    end(pc).await;
    assert_eq!(folder.holds(), [("x (1).txt".into(), b"new".to_vec()), ("x.txt".into(), b"mine".to_vec())]);
}

#[tokio::test]
async fn a_short_file_is_not_received() {
    let folder = Folder::new("short");
    let (mut phone, pc) = phone(&folder, true).await;
    phone.offer_files(&[("x.txt", 1500)]).await;
    phone.push_file(1, &[b'a'; 1000]).await;
    let end = end(pc).await;
    assert!(matches!(end.app_error(), Some(AppError::Incomplete(name)) if name == "x.txt"), "{:?}", end.error);
    assert_eq!(end.saved, []);
    assert_eq!(folder.holds(), []);
}

#[tokio::test]
async fn a_cut_leaves_no_half_file() {
    let folder = Folder::new("cut");
    let (mut phone, pc) = phone(&folder, true).await;
    phone.offer_files(&[("a", 1), ("b", 1), ("c", 9)]).await;
    phone.push_file(1, b"a").await;
    phone.push_file(2, b"b").await;
    phone.push(payload_header::PayloadType::File, 3, b"half", false).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(phone);
    let end = end(pc).await;
    assert_eq!(end.saved.iter().map(|s| s.0).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(folder.holds(), [("a".into(), b"a".to_vec()), ("b".into(), b"b".to_vec())]);
}

#[tokio::test]
async fn a_half_file_does_not_have_its_real_name() {
    let folder = Folder::new("part");
    let (mut phone, _pc) = phone(&folder, true).await;
    phone.offer_files(&[("x.txt", 9)]).await;
    phone.push(payload_header::PayloadType::File, 1, b"half", false).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(folder.holds(), [("x.txt.part".into(), b"half".to_vec())]);
}

/// Some senders put the end mark on the last bytes instead of behind them.
#[tokio::test]
async fn an_end_mark_on_the_last_bytes_ends_the_file() {
    let folder = Folder::new("end-mark");
    let (mut phone, pc) = phone(&folder, true).await;
    phone.offer_files(&[("x.txt", 3)]).await;
    phone.send_with_flag(1, b"abc").await;
    assert_eq!(end(pc).await.state, TransferState::Finished);
    assert_eq!(folder.holds(), [("x.txt".into(), b"abc".to_vec())]);
}

#[tokio::test]
async fn sizes_that_cannot_be_are_refused() {
    for (i, sizes) in [[-1, 1], [i64::MAX, i64::MAX]].into_iter().enumerate() {
        let folder = Folder::new(&format!("size-{i}"));
        let (mut phone, pc) = phone(&folder, true).await;
        phone.offer_files(&[("a", sizes[0]), ("b", sizes[1])]).await;
        drop(phone);
        let end = end(pc).await;
        assert!(end.payload.is_none(), "{:?}", end.payload);
        assert_eq!(folder.holds(), []);
    }
}

#[tokio::test]
async fn a_message_with_a_false_size_is_refused() {
    for (size, body) in [(-1, 10), (10, SANE_FRAME_LENGTH as usize + 1)] {
        let folder = Folder::new(&format!("message-{body}"));
        let (mut phone, pc) = phone(&folder, true).await;
        let header = PayloadHeader {
            id: Some(7),
            r#type: Some(payload_header::PayloadType::Bytes.into()),
            total_size: Some(size),
            ..Default::default()
        };
        let mut sent = 0;
        for piece in vec![0; body].chunks(1024 * 1024) {
            let _ = phone.send_chunk(&header, sent, piece.to_vec()).await;
            sent += piece.len() as i64;
        }
        if size < 0 {
            // It is only a wrong number. The PC must survive it, and may end the connection later.
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(phone);
        }
        end(pc).await;
    }
}

/// Seen on a Nothing Phone 4a: it says "accepted" for its own owner, sometimes before the offer.
#[tokio::test]
async fn an_early_response_does_not_end_it() {
    let folder = Folder::new("early-response");
    let (mut phone, pc) = phone(&folder, true).await;
    let accept = sharing_nearby::ConnectionResponseFrame { status: Some(Status::Accept.into()) };
    let kind = Some(sharing_nearby::v1_frame::FrameType::Response.into());
    phone.say(sharing_nearby::V1Frame { r#type: kind, connection_response: Some(accept), ..Default::default() }).await;
    phone.offer_files(&[("x.txt", 3)]).await;
    phone.push_file(1, b"abc").await;
    assert_eq!(end(pc).await.state, TransferState::Finished);
    assert_eq!(folder.holds(), [("x.txt".into(), b"abc".to_vec())]);
}

/// A sender that stops in the middle of a message makes the first click look dead, so people click again.
#[tokio::test]
async fn a_second_accept_changes_nothing() {
    let folder = Folder::new("twice");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, _keep) = tokio::sync::broadcast::channel::<ChannelMessage>(4096);
    let (inbox, to_pc) = (folder.inbox(), tx.clone());
    let pc = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut pc = InboundRequest::new(socket, "pc".into(), inbox, to_pc);
        while pc.handle().await.is_ok() {}
    });
    let accept = || async {
        let msg = Message::Lib { action: TransferAction::ConsentAccept };
        let _ = tx.send(ChannelMessage { id: "pc".into(), msg });
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let mut phone = stranger(addr).await;
    let header = PayloadHeader {
        id: Some(1),
        r#type: Some(payload_header::PayloadType::File.into()),
        total_size: Some(10),
        ..Default::default()
    };
    phone.offer_files(&[("x.txt", 10)]).await;
    accept().await;
    phone.send_chunk(&header, 0, b"AAAAA".to_vec()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    accept().await;
    phone.send_chunk(&header, 5, b"BBBBB".to_vec()).await.unwrap();
    phone.send_chunk(&header, 10, vec![]).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), pc).await.unwrap().unwrap();
    assert_eq!(folder.holds(), [("x.txt".to_string(), b"AAAAABBBBB".to_vec())]);
}
