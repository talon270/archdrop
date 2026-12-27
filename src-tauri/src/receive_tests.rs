//! The sending half of this program plays the phone, so each test sees both ends of one transfer.
//! Not covered here: mDNS, which needs a real phone. The attacks are in rqs_lib/src/hdl/hostile_tests.rs.
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Instant;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use super::*;
use crate::phone::{self, Code, Payload};

type End = Result<Option<Arrival>, Stopped>;

struct Pc {
    addr: SocketAddr,
    inbox: PathBuf,
    updates: mpsc::UnboundedReceiver<Update>,
    click: mpsc::Sender<bool>,
    end: JoinHandle<End>,
}

/// On disk, not in /tmp: that is memory here.
fn dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/androp-build/receive-files").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("in")).unwrap();
    dir
}

async fn pc(name: &str) -> Pc {
    pc_with(dir(name).join("in")).await
}

async fn pc_with(inbox: PathBuf) -> Pc {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, updates) = mpsc::unbounded_channel();
    let (click, mut answer) = mpsc::channel(1);
    let folder = inbox.clone();
    let end = tokio::spawn(async move { first_offer(listener, &folder, &tx, &mut answer).await });
    Pc { addr, inbox, updates, click, end }
}

impl Pc {
    async fn asked(&mut self) -> Vec<Item> {
        loop {
            match timeout(Duration::from_secs(5), self.updates.recv()).await.expect("a question").expect("a question") {
                Update::Asking { items, pin, phone } => {
                    assert!(pin.len() == 4 && !phone.is_empty());
                    return items;
                }
                Update::Progress { .. } => {}
            }
        }
    }

    async fn end(self) -> End {
        timeout(Duration::from_secs(15), self.end).await.expect("it must end").unwrap()
    }

    fn holds(&self) -> Vec<String> {
        holds(&self.inbox)
    }
}

fn holds(folder: &Path) -> Vec<String> {
    let mut all: Vec<_> = fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    all.sort();
    all
}

/// What the phone believes about the same transfer.
fn sends(addr: SocketAddr, payload: Payload) -> JoinHandle<Result<(), phone::Failure>> {
    tokio::spawn(async move {
        phone::transfer(addr, "pc", payload, &Code::new(), &mpsc::unbounded_channel().0).await
    })
}

fn file(folder: &str, name: &str, body: &[u8]) -> PathBuf {
    let dir = PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/androp-build/receive-files").join(folder);
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    path
}

#[tokio::test]
async fn files_arrive_after_accept() {
    let mut pc = pc("files").await;
    let given = vec![file("files", "a.bin", &[7; 3_000_000]), file("files", "नमस्ते 'x'.txt", b""), file("files", "c.txt", b"c")];
    let phone = sends(pc.addr, Payload::Files(given.clone()));
    let items = pc.asked().await;
    assert_eq!(items[0], Item { name: "a.bin".into(), size: 3_000_000 });
    assert_eq!(items.len(), 3);
    assert_eq!(pc.holds(), [""; 0], "nothing may be written before the click");
    pc.click.send(true).await.unwrap();
    let inbox = pc.inbox.clone();
    assert!(matches!(pc.end().await, Ok(Some(Arrival { content: Content::Files, .. }))));
    assert_eq!(phone.await.unwrap(), Ok(()));
    for path in given {
        assert_eq!(fs::read(inbox.join(path.file_name().unwrap())).unwrap(), fs::read(&path).unwrap());
    }
}

#[tokio::test]
async fn a_link_and_a_text_arrive() {
    for (payload, text) in [
        (Payload::Link("https://a.in/r/1".into()), "https://a.in/r/1"),
        (Payload::Text("नमस्ते\nhunter2".into()), "नमस्ते\nhunter2"),
    ] {
        let mut pc = pc("text").await;
        let phone = sends(pc.addr, payload);
        let items = pc.asked().await;
        assert!(!format!("{items:?}").contains("hunter2"), "the window never shows the text");
        pc.click.send(true).await.unwrap();
        assert_eq!(pc.end().await.unwrap().unwrap().content, Content::Text(text.into()));
        assert_eq!(phone.await.unwrap(), Ok(()));
    }
}

#[tokio::test]
async fn declined_leaves_nothing() {
    let mut pc = pc("declined").await;
    let phone = sends(pc.addr, Payload::Files(vec![file("declined", "a.txt", b"a")]));
    pc.asked().await;
    pc.click.send(false).await.unwrap();
    let inbox = pc.inbox.clone();
    assert_eq!(pc.end().await, Ok(None));
    assert_eq!(phone.await.unwrap(), Err(phone::Failure::Declined("pc".into())));
    assert_eq!(holds(&inbox), [""; 0]);
}

#[tokio::test]
async fn no_answer_ends_the_question() {
    let mut pc = pc("no-answer").await;
    let _phone = sends(pc.addr, Payload::Link("https://a.in".into()));
    pc.asked().await;
    assert!(matches!(pc.end().await, Err(Stopped { why: Failure::Unanswered(_), .. })));
}

#[tokio::test]
async fn a_phone_that_leaves_ends_the_question() {
    let mut pc = pc("leaves").await;
    let phone = sends(pc.addr, Payload::Link("https://a.in".into()));
    pc.asked().await;
    phone.abort();
    let start = Instant::now();
    assert!(matches!(pc.end().await, Err(Stopped { why: Failure::Unanswered(_), .. })));
    assert!(start.elapsed() < Duration::from_secs(1));
}

/// Anything can connect: a port scan, or a phone that lost its Wi-Fi at once.
#[tokio::test]
async fn a_silent_connection_does_not_block_the_phone() {
    let mut pc = pc("silent").await;
    let _silent = TcpStream::connect(pc.addr).await.unwrap();
    let mut noise = TcpStream::connect(pc.addr).await.unwrap();
    noise.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    sends(pc.addr, Payload::Link("https://a.in".into()));
    pc.asked().await;
    pc.click.send(true).await.unwrap();
    assert!(pc.end().await.unwrap().is_some());
}

/// The window may send a click just as a question ends. It must not answer the next question.
#[tokio::test]
async fn an_old_click_answers_nothing() {
    let mut pc = pc("old-click").await;
    pc.click.send(true).await.unwrap();
    let _phone = sends(pc.addr, Payload::Files(vec![file("old-click", "a.txt", b"a")]));
    pc.asked().await;
    sleep(Duration::from_millis(300)).await;
    assert_eq!(pc.holds(), [""; 0]);
    assert!(!pc.end.is_finished());
}

#[tokio::test]
async fn a_cut_names_the_files_that_are_complete() {
    let mut pc = pc("cut").await;
    let big = file("cut", "big", b"");
    fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(400_000_000).unwrap();
    let phone = sends(pc.addr, Payload::Files(vec![file("cut", "a", b"a"), file("cut", "b", b"b"), big]));
    pc.asked().await;
    pc.click.send(true).await.unwrap();
    while !matches!(pc.updates.recv().await.unwrap(), Update::Progress { sent: 3.., .. }) {}
    phone.abort();
    let inbox = pc.inbox.clone();
    let end = pc.end().await;
    assert!(matches!(&end, Err(Stopped { why: Failure::Dropped(_), saved }) if saved == &[0, 1]), "{end:?}");
    assert_eq!(holds(&inbox), ["a", "b"]);
}

/// Wi-Fi that goes away sends no goodbye.
#[tokio::test]
async fn a_phone_that_goes_silent_counts_as_gone() {
    let mut pc = pc("frozen").await;
    let big = file("frozen", "big", b"");
    fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(400_000_000).unwrap();
    let (code, updates) = (Code::new(), mpsc::unbounded_channel().0);
    let mut phone = Box::pin(phone::transfer(pc.addr, "pc", Payload::Files(vec![big]), &code, &updates));
    let click = pc.click.clone();
    tokio::select! {
        _ = &mut phone => panic!("too fast"),
        _ = async {
            pc.asked().await;
            click.send(true).await.unwrap();
            while !matches!(pc.updates.recv().await.unwrap(), Update::Progress { sent: 1.., .. }) {}
        } => {}
    }
    let inbox = pc.inbox.clone();
    assert!(matches!(pc.end().await, Err(Stopped { why: Failure::Dropped(_), .. })));
    assert_eq!(holds(&inbox), [""; 0]);
}

#[tokio::test]
async fn more_than_the_disk_holds_is_declined() {
    let pc = pc("no-space").await;
    let huge = file("no-space", "huge", b"");
    fs::OpenOptions::new().write(true).open(&huge).unwrap().set_len(8 << 40).unwrap();
    let phone = sends(pc.addr, Payload::Files(vec![huge]));
    assert!(matches!(pc.end().await, Err(Stopped { why: Failure::NoSpace(_), .. })));
    assert_eq!(phone.await.unwrap(), Err(phone::Failure::NoSpace("pc".into())));
}

#[tokio::test]
async fn a_folder_that_cannot_be_written_is_named() {
    let mut pc = pc_with(dir("no-folder").join("gone")).await;
    let _phone = sends(pc.addr, Payload::Files(vec![file("no-folder", "a", b"a")]));
    pc.asked().await;
    pc.click.send(true).await.unwrap();
    assert!(matches!(pc.end().await, Err(Stopped { why: Failure::Disk(_), .. })));
}

#[tokio::test]
async fn a_port_in_use_is_named() {
    let other = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let end = bind(other.local_addr().unwrap().port()).await;
    assert_eq!(end.unwrap_err().why, Failure::PortTaken);
}

/// A phone whose next message stops after its length, once the question is there. The number is what the
/// PC still says after that.
async fn stalls(name: &str) -> (Pc, JoinHandle<usize>) {
    let mut pc = pc(name).await;
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let phone = sends(relay.local_addr().unwrap(), Payload::Files(vec![file(name, "a.txt", b"a")]));
    let (mut from_phone, _) = relay.accept().await.unwrap();
    let mut to_pc = TcpStream::connect(pc.addr).await.unwrap();
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut from_phone, &mut to_pc) => panic!("too early"),
        _ = async { pc.asked().await; sleep(Duration::from_millis(200)).await } => {}
    }
    to_pc.write_all(&[0, 0, 0, 10]).await.unwrap();
    sleep(Duration::from_millis(100)).await;
    phone.abort();
    let heard = tokio::spawn(async move {
        let mut all = vec![];
        let _ = to_pc.read_to_end(&mut all).await;
        all.len()
    });
    (pc, heard)
}

/// Or a file comes after all, while the window says that nothing was accepted.
#[tokio::test]
async fn an_accept_that_came_too_late_is_not_sent() {
    let (pc, heard) = stalls("too-late").await;
    pc.click.send(true).await.unwrap();
    assert!(matches!(pc.end().await, Err(Stopped { why: Failure::Unanswered(_), .. })));
    assert_eq!(heard.await.unwrap(), 0);
}

#[tokio::test]
async fn a_decline_does_not_wait_for_the_phone() {
    let (pc, _heard) = stalls("stalled-no").await;
    pc.click.send(false).await.unwrap();
    let start = Instant::now();
    assert_eq!(pc.end().await, Ok(None));
    assert!(start.elapsed() < Duration::from_millis(1500));
}

#[tokio::test]
async fn too_many_files_are_declined_without_a_question() {
    let mut pc = pc("many").await;
    let files = (0..=MOST_FILES).map(|i| file("many", &i.to_string(), b"")).collect();
    let _phone = sends(pc.addr, Payload::Files(files));
    assert_eq!(pc.updates.recv().await, None);
    assert!(matches!(pc.end().await, Err(Stopped { why: Failure::TooMany(_), .. })));
}

/// A phone that tries an address where nothing listens fails, and the PC never hears of it.
#[test]
#[ignore = "announces a PC on the real network for 3 s"]
fn only_addresses_that_answer_are_announced() {
    let _sign = announce(9).unwrap();
    let ear = ServiceDaemon::new().unwrap();
    let events = ear.browse(SERVICE).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let mut all = vec![];
    while let Ok(event) = events.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if let mdns_sd::ServiceEvent::ServiceResolved(pc) = event {
            if pc.port == 9 {
                all.extend(pc.addresses.iter().map(|a| a.to_ip_addr()));
            }
        }
    }
    let _ = ear.shutdown();
    assert!(!all.is_empty() && all.iter().all(|a| a.is_ipv4()), "{all:?}");
}
