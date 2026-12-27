# rqs_lib in androp

**This is the Quick Share protocol from rquickshare, cut down to the transfer itself.** It comes from the
`core_lib` folder of [nozwock/rquickshare](https://github.com/nozwock/rquickshare), a fork of
Martichou/rquickshare, at commit `c9ac93f5584a4265e8da679ad689df5be1e80c6b`. The licence is GPL-3.0 (`LICENSE`),
so androp is GPL-3.0 too. The changes below were made on 2026-12-27.

## Taken out

The manager, the Bluetooth code, the mDNS code, the JavaScript bindings and the test programs. androp finds
phones itself, in `src-tauri/src/phone.rs`, because the library's fixed Bluetooth signal found no phone in two
tries (45 s and 30 s), and a signal with new random bytes found one in each later run.

## Changed

| File | Change | Why |
|---|---|---|
| `utils.rs` | `peer_public_key` fills a short key up to 32 bytes | A key that starts with a zero byte arrives shorter. The library then stopped with "elliptic curve point encoding error" |
| `utils.rs` | `aes_encrypt` and `aes_decrypt` use the RustCrypto `aes` and `cbc` crates, not `libaes` | `libaes` does not use the processor's AES instructions |
| `hdl/outbound.rs` | One `handle()` call is one step, with no channel to listen to | A message on the channel could interrupt a read halfway and lose bytes. To cancel a send, drop the request |
| `hdl/outbound.rs` | Files go in the given order, and an empty file gets its end mark | They came from a map without an order, and an empty file never ended |
| `hdl/outbound.rs` | A file that shrinks, grows or gets a new date during the send ends with `FileChanged` | The phone would keep a broken copy that looks complete |
| `hdl/outbound.rs` | The sender answers the phone during a long file and sends a sign of life every 8 s | The phone expects one every 10 s |
| `hdl/outbound.rs` | `Finished` needs two things: the phone's kernel took every byte, and Quick Share on the phone then closed the transfer | "Sent" must be true. Without the close, or after an aborted connection, the end is `Unconfirmed` |
| `hdl/outbound.rs` | `refusal` holds the phone's reason, and the QR signature can go with the offer | androp shows the reason, and the signature is what lets the phone skip its question |
| `hdl/outbound.rs`, `hdl/inbound.rs` | A sign of life gets an answer, but an answer gets none | Two such sides answered each other without end: a 4.4 GB test fell from 53 MB/s to 3 MB/s after 16 s |
| `hdl/inbound.rs` | Waits with `peek` before it reads | The same lost bytes as above. The receiver is only the fake phone in the tests |
| `errors.rs` | `FileChanged`, `Unconfirmed` | See above |
| `lib.rs` | `CUSTOM_DOWNLOAD` can be set from outside | The tests need their own folder |
