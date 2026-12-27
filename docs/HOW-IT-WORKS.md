# How archdrop works

This is for people who want to change the program or build their own. There is no public description of Quick Share for other apps. What follows is what works in this code, tried on a Nothing Phone 4a and a Samsung Galaxy M13 in December 2026. NearDrop's notes and rquickshare's code were the starting points.

## One send, from start to end

```
PC                                                     Phone
1  makes a new key pair, shows it as a QR code
2  sends a Bluetooth signal, new bytes every 12 s  →   wakes up Quick Share
3                                                      scans the code, opens the link
4  watches Wi-Fi (mDNS)                            ←   announces itself, with a proof made from the code
5  checks the proof, connects over TCP             →
6  key exchange (UKEY2), then everything is encrypted ↔
7  signs the session with the key from the code    →   trusts it and skips "Accept"
8  sends the files                                 →
9  waits until the phone closes the transfer       ←   closes it: only now the window says "sent"
```

**The phone is the server.** The PC connects out to it. A firewall on the PC therefore needs only mDNS (UDP port 5353) to be open for sending.

## The Bluetooth signal

Android does not announce itself on Wi-Fi until it hears a Bluetooth LE broadcast with service data for `0000fe2c-0000-1000-8000-00805f9b34fb`:

```
fc 12 8e 01 42 00 00 00 00 00 00 00 00 00   then 10 random bytes
```

**The random bytes must change.** With the same bytes for the whole search, no phone appeared in two tries (45 s and 30 s). With new bytes every 12 s, a phone appeared in each later run. The runs are few, so this is likely and not proven.

The signal runs only while a code is on the screen, because constant Bluetooth traffic stops keyboards and mice from reconnecting.

## The code

The code holds a link: `https://quickshare.google/qrcode#key=` and then, in base64url without padding, two zero bytes and the compressed P-256 public key (33 bytes). Nothing goes to that website: the part after `#` stays on the phone, and Quick Share opens the link itself.

Both sides make two values of 16 bytes from those 35 bytes, with HKDF-SHA256 and no salt:

| Value | HKDF info | Use |
|---|---|---|
| token | `advertisingContext` | shows that the phone read the code |
| seal key | `encryptionKey` | hides the name of a phone that is not visible to everyone |

## The announcement

The phone publishes `_FC9F5ED42C8A._tcp.local.`. The TXT record `n` is base64url:

| Bytes | Meaning |
|---|---|
| 1 | flags. `0x10` means hidden |
| 16 | random |
| 1 + length | the name. Missing on a hidden phone |
| the rest | fields: 1 byte type, 1 byte length, the value |

Field type 1 is the proof:

- **A visible phone** puts the token there.
- **A hidden phone** puts 12 bytes of nonce and its name there, sealed with AES-128-GCM under the seal key. The token is the additional data.

`Code::read_by` in `src-tauri/src/phone.rs` is the only place that decides who gets the files. A phone without a valid proof is ignored, whatever its name is.

## Skipping "Accept"

After the key exchange, both sides have the same UKEY2 authentication string. The PC signs it with the private key of the code (ECDSA, P-256, SHA-256), and the signature goes with the offer. The phone then knows that it talks to the PC whose screen it scanned, and it does not ask. Other people report that the question sometimes appears anyway, so the window can show the PIN.

## When is it "sent"?

A send succeeds only if all three are true:

1. The phone accepted the offer.
2. The phone's system acknowledged every byte. Handing the bytes to this PC's network stack is not enough.
3. Quick Share on the phone then closed the connection in the normal way. If it does not within 10 s, or if the connection is aborted, the result is "not confirmed".

**The phone sends no message that says "saved".** A Nothing Phone 4a only closes the connection, within half a second. A phone's system aborts a connection if the app dies with bytes unread, so a normal close shows that Quick Share read everything. If the app read everything and then failed to save it, no sender can know.

The tests cut the connection in the middle and at the end, and freeze it. None of them may end in "sent". A file that changes during the send fails too.

## Receiving

Here the PC is the server, on TCP port 9300, and nothing goes over Bluetooth:

```
PC                                                     Phone
1  opens the port, announces itself with mDNS     →   lists the PC in Quick Share
2                                                 ←   connects
3  key exchange (UKEY2), then everything is encrypted ↔
4  shows the question and the PIN                 ←   offers names and sizes, or "a link"
5  you click Accept                               →
6  writes to NAME.part                            ←   sends the files
7  checks the size, gives the file its real name
```

The announcement has the same form as the phone's: `Sign` in `src-tauri/src/receive.rs` takes it away when the window has something else to do. It says goodbye, or phones would list the PC for minutes. It names only IPv4 addresses, because the port listens on those.

What a Nothing Phone 4a does, measured in December 2026:

- It connects 2 to 9 s after it starts to look.
- It sends a `Response: Accept` for its own owner, **sometimes before its offer**. A receiver that takes this for a bad offer fails at random: 2 of the first 3 tries did.
- It sends frames of type 7, which the protocol files do not know. They can be skipped.
- It sends a sign of life about every 8 s. After 62 s without an answer it cancels.
- A shared link has the type `Url`, and the text is the bare address.

**The sender cannot be trusted with anything.** It chooses the names, the sizes and the order of its messages, and it does not have to wait for the answer. So `safe_name` makes a name out of any path, `must_be_accepted` stands before each payload, `reserve` never opens an existing file, and `keep` compares the bytes with the offer. `rqs_lib/src/hdl/hostile_tests.rs` attacks each of them.

## Security limits

- **Whoever scans first gets the files.** A photo of the screen is enough while the code is valid: 2 minutes, one window.
- **A device on the same Wi-Fi can copy a proof.** The phone announces it in the open, so a hostile device can repeat it and race the phone. The protocol has this gap, not only this program. The window's title shows the name that the receiver gave, and that name can be false too.
- **Any device on the same Wi-Fi can ask to send,** under any name, while the PC is visible. The PIN is the only check. It comes from the key exchange, so a device in between would make the two PINs differ.
- **The transfer itself is encrypted** (AES-256-CBC with HMAC-SHA256, keys from the UKEY2 exchange).

## The code base

| Path | Job |
|---|---|
| `src-tauri/src/phone.rs` | Signal, code, finding the phone, one transfer to it |
| `src-tauri/src/receive.rs` | Announcing this PC, one transfer from a phone. With `phone.rs`, the only file that touches `rqs_lib` |
| `src-tauri/src/items.rs` | Files or the clipboard into a list to send |
| `src-tauri/src/main.rs` | Commands and the state of the window. `begin` is the one place that starts a send, `wait` the one place that makes this PC visible |
| `ui/` | Draws the state that `main.rs` sends, and nothing else. Plain HTML, CSS and JavaScript |
| `rqs_lib/` | The encrypted transfer, from rquickshare. `ANDROP.md` lists each change and why |
| `packaging/`, `.github/workflows/release.yml` | The Arch package, and the build that publishes it |

## Tests

```sh
cd src-tauri
cargo test --release                          # 26 tests, about 10 seconds after the build
cargo test --release -- --include-ignored     # adds a 4.4 GB transfer (5 GB of disk) and a PC that phones can see for 3 s
cd ../rqs_lib && cargo test --release         # 17 tests: the encryption, the announcement, and attacks on the receiver
```

Use `--release`: the encryption is about 20 times slower without it. Each half of the program plays the phone for the other half, so no phone and no Bluetooth is needed. This also means that the tests cannot show if Google changed something: only a real phone can.

## Publish a version

1. Write the new number in `packaging/PKGBUILD` (`pkgver`) and in `src-tauri/Cargo.toml`, then run `cargo check` in `src-tauri` so that `Cargo.lock` follows.
2. Commit, then `git tag v0.2.0` and `git push origin main v0.2.0`.

GitHub then builds the package on a clean Arch system, runs the tests, installs it once and publishes it. It stops if the tag and the two numbers differ. **Do not publish a package from your own PC** if your `makepkg.conf` has `-march=native` (CachyOS sets it): it crashes on other processors.
