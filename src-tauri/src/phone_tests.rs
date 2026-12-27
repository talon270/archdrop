//! The library's own receiving half plays the phone, on this PC. A small proxy is the Wi-Fi,
//! so that a test can cut it. Not covered here: Bluetooth and mDNS, which need a real phone.
use std::fs;
use std::sync::OnceLock;

use rqs_lib::channel::{ChannelMessage, TransferAction};
use rqs_lib::hdl::InboundRequest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

/// On disk, not in /tmp: that is memory here, and one test receives more than 4 GB.
fn dir(name: &str) -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    let root = ROOT.get_or_init(|| {
        let root = PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/androp-build/test-files");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("phone")).unwrap();
        root
    });
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Clone, Copy)]
enum Owner {
    Accepts,
    Declines,
    IsAway,
}

async fn fake_phone(owner: Owner) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (tx, mut rx) = tokio::sync::broadcast::channel(4096);
        let mut phone = InboundRequest::new(socket, "fake".into(), dir("phone"), tx.clone());
        tokio::spawn(async move {
            while let Ok(m) = rx.recv().await {
                let Message::Client(c) = m.msg else { continue };
                let action = match (c.state, owner) {
                    (Some(TransferState::WaitingForUserConsent), Owner::Accepts) => TransferAction::ConsentAccept,
                    (Some(TransferState::WaitingForUserConsent), Owner::Declines) => TransferAction::ConsentDecline(Status::Reject),
                    _ => continue,
                };
                let _ = tx.send(ChannelMessage { id: "fake".into(), msg: Message::Lib { action } });
            }
        });
        while phone.handle().await.is_ok() {}
    });
    addr
}

#[derive(Clone)]
enum Cut {
    /// Quick Share dies with bytes unread, and the phone's system aborts the connection.
    Closes,
    /// Bytes still leave this PC but never reach Quick Share.
    Freezes,
    /// The connection stays, and the file changes on this PC.
    Never(PathBuf, fn(&fs::File)),
}

/// Carry `limit` bytes to the phone, then cut.
async fn wifi(phone: SocketAddr, mut limit: usize, cut: Cut) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    // Small, so that the sender cannot run far ahead of `limit`.
    socket2::SockRef::from(&listener).set_recv_buffer_size(64 * 1024).unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (pc, _) = listener.accept().await.unwrap();
        if matches!(cut, Cut::Closes) {
            socket2::SockRef::from(&pc).set_linger(Some(Duration::ZERO)).unwrap();
        }
        // Not into_split: its halves say a normal goodbye when they go.
        let (mut from_pc, mut to_pc) = tokio::io::split(pc);
        let (mut from_phone, mut to_phone) = TcpStream::connect(phone).await.unwrap().into_split();
        let back = tokio::spawn(async move { tokio::io::copy(&mut from_phone, &mut to_pc).await });
        let (mut carried, mut buf) = (0, vec![0; 64 * 1024]);
        while let Ok(n @ 1..) = from_pc.read(&mut buf).await {
            let pass = n.min(limit - carried);
            carried += pass;
            if to_phone.write_all(&buf[..pass]).await.is_err() {
                break;
            }
            if carried == limit {
                match &cut {
                    Cut::Closes => break,
                    Cut::Freezes => while let Ok(1..) = from_pc.read(&mut buf).await {},
                    Cut::Never(file, change) => {
                        change(&fs::OpenOptions::new().write(true).open(file).unwrap());
                        limit = usize::MAX;
                        if to_phone.write_all(&buf[pass..n]).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
        back.abort();
    });
    addr
}

fn quiet() -> Updates {
    mpsc::unbounded_channel().0
}

fn some_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 + i / 251) as u8).collect()
}

#[tokio::test]
async fn files_arrive_whole_with_odd_names_and_an_empty_one() {
    let dir = dir("odd");
    let files = [
        ("मेरी \"फ़ोटो\" 'one' & two.jpg", some_bytes(1_300_001)),
        ("empty.txt", vec![]),
        ("exact chunk.bin", some_bytes(512 * 1024)),
    ];
    let paths = files.iter().map(|(name, data)| {
        fs::write(dir.join(name), data).unwrap();
        dir.join(name)
    });
    let addr = fake_phone(Owner::Accepts).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    transfer(addr, "fake", Payload::Files(paths.collect()), &Code::new(), &tx).await.unwrap();
    for (name, data) in &files {
        assert!(fs::read(dir.join("../phone").join(name)).unwrap() == *data, "{name} differs");
    }
    let Some(Update::Offered { pin, .. }) = rx.recv().await else { panic!("the PIN comes first") };
    assert_eq!(pin.len(), 4);
}

#[tokio::test]
async fn text_and_link_are_taken() {
    for payload in [Payload::Text("नमस्ते\nline 2".into()), Payload::Link("https://a.in/b".into())] {
        let addr = fake_phone(Owner::Accepts).await;
        assert_eq!(transfer(addr, "fake", payload, &Code::new(), &quiet()).await, Ok(()));
    }
}

#[tokio::test]
async fn a_no_and_no_answer_are_told_apart() {
    let file = dir("asked").join("a.txt");
    fs::write(&file, "a").unwrap();
    let send = |addr| {
        let payload = Payload::Files(vec![file.clone()]);
        async move { transfer(addr, "fake", payload, &Code::new(), &quiet()).await }
    };
    assert_eq!(send(fake_phone(Owner::Declines).await).await, Err(Failure::Declined("fake".into())));
    assert_eq!(send(fake_phone(Owner::IsAway).await).await, Err(Failure::NoAnswer("fake".into())));
    let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    assert_eq!(send(nobody).await, Err(Failure::Unreachable("fake".into())));
}

/// Guard 2, with its worst input: the Wi-Fi goes when almost everything has left this PC.
#[tokio::test]
async fn a_cut_is_never_called_sent() {
    let file = dir("cut").join("cut.bin");
    let len = 3_000_000;
    fs::write(&file, some_bytes(len)).unwrap();
    // The whole conversation is a little longer than the file. Cut in the middle and near the end.
    for (limit, cut) in [(len / 2, Cut::Closes), (len, Cut::Closes), (len, Cut::Freezes)] {
        let addr = wifi(fake_phone(Owner::Accepts).await, limit, cut.clone()).await;
        let end = transfer(addr, "fake", Payload::Files(vec![file.clone()]), &Code::new(), &quiet()).await;
        match (&end, cut) {
            (Err(Failure::Dropped { percent, .. }), Cut::Closes) => assert!(*percent < 100),
            (Err(Failure::Unconfirmed(_)), _) => {}
            _ => panic!("cut after {limit} bytes gave {end:?}"),
        }
    }
}

/// The Wi-Fi makes the change at a fixed byte. A change after some progress message came too late on a fast PC.
#[tokio::test]
async fn a_file_that_changes_is_not_called_sent() {
    let shrink: fn(&fs::File) = |f| f.set_len(1000).unwrap();
    let edit: fn(&fs::File) = |f| std::os::unix::fs::FileExt::write_all_at(f, b"new", 0).unwrap();
    for (name, change) in [("shrinks.bin", shrink), ("same size.bin", edit)] {
        let file = dir("changes").join(name);
        fs::write(&file, some_bytes(24_000_000)).unwrap();
        let addr = wifi(fake_phone(Owner::Accepts).await, 1_000_000, Cut::Never(file.clone(), change)).await;
        let end = timeout(Duration::from_secs(50), transfer(addr, "fake", Payload::Files(vec![file]), &Code::new(), &quiet())).await;
        assert_eq!(end.expect("it must end"), Err(Failure::Changed(name.into())));
    }
}

/// Run by hand, about 2 minutes: cargo test --release -- --ignored
/// It is also the only test that lasts long enough for the sign of life, which goes out every 8 s.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "moves 4.4 GB"]
async fn more_than_4_gb_streams() {
    let file = dir("big").join("big.bin");
    let len = 4_400_000_000u64;
    let f = fs::File::create(&file).unwrap();
    f.set_len(len).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&f, b"the end", len - 7).unwrap();
    let start = Instant::now();
    let addr = fake_phone(Owner::Accepts).await;
    transfer(addr, "fake", Payload::Files(vec![file.clone()]), &Code::new(), &quiet()).await.unwrap();
    let speed = len as f64 / 1e6 / start.elapsed().as_secs_f64();
    let got = dir("phone").join("big.bin");
    let mut tail = [0; 7];
    std::os::unix::fs::FileExt::read_exact_at(&fs::File::open(&got).unwrap(), &mut tail, len - 7).unwrap();
    assert_eq!((fs::metadata(&got).unwrap().len(), &tail), (len, b"the end"));
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let peak: u64 = status.lines().find_map(|l| l.strip_prefix("VmHWM:")?.split_whitespace().next()?.parse().ok()).unwrap();
    println!("{speed:.0} MB/s, peak memory {} MB", peak / 1000);
    assert!(peak < 200_000, "it must stream, not load");
    fs::remove_file(got).unwrap();
    fs::remove_file(file).unwrap();
}

fn record(flags: u8, rest: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode([&[flags][..], &[7; 16], rest].concat())
}

/// What a hidden Nothing 4a announced on 2026-12-28 after it scanned a code made from this test key. Only the
/// phone's name is replaced, sealed again by another implementation (Python's cryptography).
const TEST_KEY: [u8; 32] = [
    0x05, 0x40, 0xf4, 0x15, 0xcd, 0x6d, 0xbc, 0xfd, 0xd5, 0x82, 0xe3, 0xc0, 0xaa, 0xdb, 0xd6, 0x79, 0xf6, 0x9c, 0x89,
    0xad, 0xb5, 0xfa, 0xb6, 0xc4, 0xc7, 0x01, 0xdb, 0x70, 0xc8, 0x29, 0x40, 0xbd,
];
const HIDDEN_FIELD: [u8; 46] = [
    1, 44, 23, 182, 28, 199, 83, 50, 213, 235, 219, 45, 117, 110, 181, 252, 47, 143, 80, 201, 175, 102, 230,
    129, 255, 195, 168, 74, 61, 76, 0, 64, 187, 211, 197, 0, 166, 170, 48, 205, 141, 16, 252, 205, 253, 133,
];

/// Guard 1, with its worst inputs: a phone that read an older code, and one that only has the right name.
#[test]
fn only_a_phone_that_read_this_code_is_used() {
    let real = Code::from_key(SecretKey::from_slice(&TEST_KEY).unwrap());
    assert_eq!(real.read_by(&record(50, &HIDDEN_FIELD)).as_deref(), Some("Somebody's phone"));
    let mut bent = HIDDEN_FIELD;
    bent[20] ^= 1;
    assert_eq!(real.read_by(&record(50, &bent)), None);

    let code = Code::new();
    assert_ne!(code.link, Code::new().link);
    assert_eq!(code.read_by(&record(50, &HIDDEN_FIELD)), None);

    // A visible phone writes its name in the open, then the token.
    let visible = |name: &[u8], field: &[u8]| record(34, &[&[name.len() as u8], name, field].concat());
    let proof = [&[1, 16][..], &code.token].concat();
    assert_eq!(code.read_by(&visible(b"Galaxy M13", &proof)).as_deref(), Some("Galaxy M13"));
    assert_eq!(code.read_by(&visible(b"Galaxy M13", &[&[2, 1, 1][..], &proof].concat())).as_deref(), Some("Galaxy M13"));
    assert_eq!(code.read_by(&visible(b"", &proof)).as_deref(), Some("the phone"));
    assert_eq!(code.read_by(&visible(b"Galaxy M13", b"")), None);
    assert_eq!(code.read_by(&visible(b"Galaxy M13", &[&[2, 16][..], &code.token].concat())), None);
    assert_eq!(real.read_by(&visible(b"Galaxy M13", &proof)), None);

    for junk in ["", "not base64!", &record(50, b""), &record(34, b"\xffshort"), &record(50, &[1, 200, 3])] {
        assert_eq!(code.read_by(junk), None, "{junk}");
    }
}

/// The name goes into the title of the window, and a stranger can choose it.
#[test]
fn a_phone_name_fits_the_window() {
    assert_eq!(shown(" Maverick's\n\u{1b}phone "), "Maverick'sphone");
    assert_eq!(shown(" \n"), "the phone");
    assert_eq!(shown(&"न".repeat(200)).chars().count(), 40);
}
