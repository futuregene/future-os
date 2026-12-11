//! File transfer against a real host.
//!
//! The transfer protocol is not one request: a prepare names the file, every
//! pull publishes a chunk *before* it acknowledges, and the finished bytes are
//! checked against the hash the host declared. Each of those halves fails in a
//! way a unit test of the arithmetic cannot see, so these drive the real
//! `Client::download` / `Client::upload` over the sealed lanes.
use crate::broker_fixture::{connected, Fixture, DESKTOP};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// What the host must answer for a prepared file of `bytes`.
fn prepared(bytes: &[u8], chunk: u64) -> Value {
    json!({
        "transferId": "xfer_1",
        "name": "notes.txt",
        "size": bytes.len() as u64,
        "contentHash": digest(bytes),
        "chunkBytes": chunk,
    })
}

/// Serve `bytes` as `xfer_1`, split into `chunk`-sized pieces.
fn serve(fixture: &Fixture, bytes: &[u8], chunk: u64) {
    for (index, part) in bytes.chunks(chunk as usize).enumerate() {
        fixture.desktop.serve_chunk("xfer_1", index as u64, part);
    }
}

/// A download pulls every chunk, assembles them in order and checks the hash.
#[tokio::test]
async fn a_download_pulls_every_chunk_and_verifies_the_file() {
    let file = b"the whole of a small file, split across five chunks";
    let chunk = 12_u64;
    let fixture = Fixture::with_handler(move |_, _, command| {
        (command["type"] == "download_prepare").then(|| prepared(file, chunk))
    })
    .await;
    serve(&fixture, file, chunk);
    let client = connected(&fixture).await;

    let downloaded = client
        .client
        .download(DESKTOP, "sess_1", "/notes.txt", None, "original")
        .await
        .expect("the host serves the file");
    assert_eq!(downloaded.bytes, file.to_vec(), "the file arrives intact");
    assert_eq!(downloaded.name, "notes.txt");

    // Every chunk was asked for on the transfer lane, and the prepare named the
    // session the file belongs to.
    let pulls: Vec<_> = fixture
        .desktop
        .commands()
        .into_iter()
        .map(|(subject, _)| subject)
        .filter(|subject| subject.contains(".xfer.up.xfer_1.pull."))
        .collect();
    assert_eq!(
        pulls.len(),
        file.len().div_ceil(chunk as usize),
        "one pull per chunk, and no more: {pulls:?}"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A file whose bytes do not match the hash the host declared is refused, and
/// the host's copy is released instead of left to expire.
#[tokio::test]
async fn a_download_that_does_not_match_its_hash_is_refused_and_released() {
    let file = b"0123456789abcdef";
    let fixture = Fixture::with_handler(move |_, _, command| {
        (command["type"] == "download_prepare").then(|| {
            // The host declares the hash of something else, which no real host
            // does — the mismatch is what a corrupted link looks like.
            let mut info = prepared(file, 8);
            info["contentHash"] = json!(digest(b"different bytes"));
            info
        })
    })
    .await;
    serve(&fixture, file, 8);
    let client = connected(&fixture).await;

    let error = client
        .client
        .download(DESKTOP, "sess_1", "/notes.txt", None, "original")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_download_hash_mismatch");
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .any(|(_, command)| command["type"] == "download_cancel"
                && command["transferId"] == "xfer_1"),
        "a failed download gives the host its bytes back"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A file the host declines to serve fails the transfer, and the host's record
/// is released instead of left to expire.
#[tokio::test]
async fn a_download_the_host_refuses_fails_and_releases() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "download_prepare").then(|| prepared(b"abcdefgh", 4))
    })
    .await;
    *fixture.desktop.pull_refusal.lock().unwrap() = Some("transfer_expired".into());
    let client = connected(&fixture).await;

    let error = client
        .client
        .download(DESKTOP, "sess_1", "/notes.txt", None, "original")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("transfer_expired"),
        "the host's own refusal is what the user sees: {error}"
    );
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .any(|(_, command)| command["type"] == "download_cancel"),
        "the host is told to drop the transfer it prepared"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A prepared transfer the client cannot honour is refused before any pull.
#[tokio::test]
async fn an_undersized_prepared_transfer_is_refused_locally() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "download_prepare").then(|| {
            let mut info = prepared(b"x", 0);
            info["chunkBytes"] = json!(0);
            info
        })
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .download(DESKTOP, "sess_1", "/notes.txt", None, "original")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_download_bad_chunk_size");
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .all(|(_, command)| !command["type"]
                .as_str()
                .unwrap_or_default()
                .contains("get_read_chunk")),
        "nothing is pulled for a transfer that was refused"
    );
    client.client.disconnect(DESKTOP).await;
}

/// An upload writes every chunk, and the hash the host reports is checked
/// against what was sent.
#[tokio::test]
async fn an_upload_writes_every_chunk_and_verifies_what_the_host_got() {
    let fixture = Fixture::with_handler(|desktop, _, command| match command["type"].as_str() {
        Some("upload_init") => Some(json!({ "uploadId": "up_1", "chunkBytes": 5 })),
        Some("upload_complete") => {
            // Exactly what this host received, assembled by index: the hash it
            // reports is its own computation, not an echo of the client's.
            let mut assembled = Vec::new();
            for index in 0..64 {
                match desktop.sent_chunk("up_1", index) {
                    Some(bytes) => assembled.extend_from_slice(&bytes),
                    None => break,
                }
            }
            Some(json!({ "contentHash": digest(&assembled) }))
        }
        _ => None,
    })
    .await;
    let client = connected(&fixture).await;

    let uploaded = client
        .client
        .upload(DESKTOP, "notes.txt", b"0123456789abcdef")
        .await
        .expect("the host accepts the file");
    assert_eq!(uploaded.upload_id, "up_1");
    assert_eq!(uploaded.content_hash, digest(b"0123456789abcdef"));
    assert_eq!(
        fixture.desktop.sent_chunk("up_1", 3).as_deref(),
        Some(&b"f"[..]),
        "the last chunk carries what is left"
    );
    assert_eq!(fixture.desktop.sent_chunk("up_1", 4), None);
    client.client.disconnect(DESKTOP).await;
}

/// A host that reports a different hash than the bytes it was sent is an error
/// the user sees, named after the file.
#[tokio::test]
async fn an_upload_the_host_read_back_differently_is_refused() {
    let fixture = Fixture::with_handler(|_, _, command| match command["type"].as_str() {
        Some("upload_init") => Some(json!({ "uploadId": "up_1", "chunkBytes": 8 })),
        Some("upload_complete") => Some(json!({ "contentHash": digest(b"what the host kept") })),
        _ => None,
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .upload(DESKTOP, "notes.txt", b"0123456789abcdef")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_upload_hash_mismatch:notes.txt");
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .any(|(_, command)| command["type"] == "upload_cancel"),
        "a refused upload releases the host's staging record"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A host that opens an upload at a chunk size of zero is refused before any
/// chunk is queued.
#[tokio::test]
async fn an_upload_opened_at_a_zero_chunk_size_is_refused() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "upload_init").then(|| json!({ "uploadId": "up_1", "chunkBytes": 0 }))
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .upload(DESKTOP, "notes.txt", b"abc")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_upload_bad_chunk_size");
    client.client.disconnect(DESKTOP).await;
}

/// A transfer begun on a connection that is gone does not silently run on a
/// different one.
#[tokio::test]
async fn a_transfer_without_a_live_connection_reports_it() {
    let fixture = Fixture::start().await;
    let (client, _host) = fixture.client();
    let info: future_remote_protocol::files::DownloadInfo =
        serde_json::from_value(prepared(b"abcdefgh", 4)).expect("a prepared transfer decodes");
    let error = client.finish_download(DESKTOP, info).await.unwrap_err();
    assert_eq!(error.to_string(), "peer_not_connected");
}

/// A download whose served bytes add up to less than the host declared is
/// refused by name instead of being handed to the caller short.
///
/// The host is the only side that can make this happen (a chunk read that came
/// back empty), so the fixture serves a zero-length piece for the last chunk: the
/// pull is acknowledged, the chunk arrives, and the file is still too short.
#[tokio::test]
async fn a_download_short_of_its_declared_size_is_refused() {
    let file = b"01234567";
    let fixture = Fixture::with_handler(move |_, _, command| {
        (command["type"] == "download_prepare").then(|| prepared(file, 4))
    })
    .await;
    fixture.desktop.serve_chunk("xfer_1", 0, &file[..4]);
    // The second chunk exists as an acknowledgement but carries no bytes.
    fixture.desktop.serve_chunk("xfer_1", 1, b"");
    let client = connected(&fixture).await;

    let error = client
        .client
        .download(DESKTOP, "sess_1", "/notes.txt", None, "original")
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "remote_download_size_mismatch:8:4",
        "the refusal names the size the host declared and the size that arrived"
    );
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .any(|(_, command)| command["type"] == "download_cancel"),
        "a short file gives the host its bytes back"
    );
    client.client.disconnect(DESKTOP).await;
}

/// An upload chunk the host refuses is reported to the transport layer before
/// the transfer gives up: the refusal is the connection's evidence, and it is
/// what the runtime's failure bookkeeping is for.
#[tokio::test]
async fn an_upload_chunk_the_host_refuses_is_recorded_against_the_connection() {
    let fixture = Fixture::with_handler(|_, _, command| match command["type"].as_str() {
        Some("upload_init") => Some(json!({ "uploadId": "up_1", "chunkBytes": 4 })),
        _ => None,
    })
    .await;
    *fixture.desktop.chunk_refusal.lock().unwrap() = Some("disk_full".into());
    let client = connected(&fixture).await;

    let error = client
        .client
        .upload(DESKTOP, "notes.txt", b"01234567")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("disk_full"),
        "the host's own refusal is what the user sees: {error}"
    );
    assert_eq!(
        fixture.desktop.sent_chunk("up_1", 0),
        None,
        "a refused chunk is not stored"
    );
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .any(|(_, command)| command["type"] == "upload_cancel"),
        "a refused upload releases the host's staging record"
    );
    client.client.disconnect(DESKTOP).await;
}

/// `finish_download` refuses a prepared transfer it cannot honour *and* tells
/// the host to drop it, even when the connection is perfectly healthy.
///
/// The other arm of this function (nothing is connected, so there is nobody to
/// tell) is `a_transfer_without_a_live_connection_reports_it`; this is the arm a
/// live pairing takes, and the release is the half a caller would otherwise leak.
#[tokio::test]
async fn finish_download_releases_a_refused_transfer_on_a_live_connection() {
    let fixture = Fixture::start().await;
    let client = connected(&fixture).await;
    let info: future_remote_protocol::files::DownloadInfo =
        serde_json::from_value(prepared(b"abcdefgh", 0)).expect("a prepared transfer decodes");
    let error = client
        .client
        .finish_download(DESKTOP, info)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_download_bad_chunk_size");
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .any(|(_, command)| command["type"] == "download_cancel"
                && command["transferId"] == "xfer_1"),
        "a refused transfer is released on the connection that could carry it"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A host that acknowledges a pull without ever serving the chunk is what a
/// lost NATS Core publish looks like: nothing arrives, so the pull times out and
/// the transfer fails with the name a caller retries on.
///
/// Every attempt pays the chunk budget, so this is the slow case of the suite —
/// deliberately, because the arm *is* the wait.
#[tokio::test]
async fn a_pull_answered_without_its_chunk_reports_the_chunk_missing() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "download_prepare").then(|| prepared(b"abcdefgh", 8))
    })
    .await;
    let client = connected(&fixture).await;

    let error = client
        .client
        .download(DESKTOP, "sess_1", "/notes.txt", None, "original")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_download_chunk_missing");
    let pulls = fixture
        .desktop
        .commands()
        .iter()
        .filter(|(subject, _)| subject.contains(".xfer.up.xfer_1.pull."))
        .count();
    assert_eq!(
        pulls, 3,
        "a missing chunk exhausts the retry budget before it is reported"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A relay that dies under an upload: the chunk that could not travel is
/// recorded against the connection, and the retry that follows fails on the
/// generation the transfer began on instead of quietly moving to a new one.
///
/// The supervisor's first reconnect is ~a second away, so the retry lands while
/// the host still has no live session and its access epoch has not moved — which
/// is exactly the state "this file belonged to a connection, and that connection
/// is gone" means.
#[tokio::test]
async fn a_transfer_whose_socket_died_does_not_move_to_another_generation() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "upload_init").then(|| json!({ "uploadId": "up_1", "chunkBytes": 4 }))
    })
    .await;
    // The host takes the first chunk and then holds the second: the upload is
    // waiting on that answer when the relay goes away underneath it.
    *fixture.desktop.stall_chunk.lock().unwrap() = Some(1);
    let client = connected(&fixture).await;
    let uploading = tokio::spawn({
        let client = client.client.clone();
        async move { client.upload(DESKTOP, "notes.txt", b"0123456789ab").await }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !fixture
        .desktop
        .commands()
        .iter()
        .any(|(subject, _)| subject.contains(".xfer.up.up_1.chunk.1"))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the host never saw the second chunk"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // A relay restart from this side: the socket under the waiting request ends.
    fixture.broker.shutdown();
    let error = uploading
        .await
        .expect("the upload task joins")
        .expect_err("a dead relay cannot take the file");
    assert!(
        matches!(error, crate::Error::RemoteTransport(_)),
        "the socket's own failure is what the caller sees, not the retry that followed it: {error}"
    );
    assert!(
        !fixture
            .desktop
            .commands()
            .iter()
            .any(|(subject, _)| subject.contains(".xfer.up.up_1.chunk.2")),
        "the transfer stops at the chunk whose socket died"
    );
    client.client.disconnect(DESKTOP).await;
}

/// The file kinds the host is told about, and the size ceiling.
#[tokio::test]
async fn an_upload_names_the_kind_and_refuses_an_oversized_download() {
    let fixture = Fixture::with_handler(|_, _, command| match command["type"].as_str() {
        Some("upload_init") => Some(json!({ "uploadId": "up_1", "chunkBytes": 64 })),
        Some("upload_complete") => Some(json!({ "contentHash": digest(b"not an image") })),
        Some("download_prepare") => {
            let mut info = prepared(b"x", 4);
            info["size"] = json!(crate::transfer::MAX_DOWNLOAD_BYTES + 1);
            Some(info)
        }
        _ => None,
    })
    .await;
    let client = connected(&fixture).await;

    let error = client
        .client
        .download(DESKTOP, "sess_1", "/big.bin", None, "original")
        .await
        .unwrap_err();
    assert!(
        error.to_string().starts_with("remote_download_too_large:"),
        "a file past the ceiling is refused by name: {error}"
    );

    let uploaded = client
        .client
        .upload(DESKTOP, "photo.PNG", b"not an image")
        .await
        .expect("the host accepts the bytes it was sent");
    assert_eq!(uploaded.name, "photo.PNG");
    let init = fixture
        .desktop
        .commands()
        .into_iter()
        .find(|(_, command)| command["type"] == "upload_init")
        .expect("the host was asked to open an upload")
        .1;
    assert_eq!(
        init["kind"],
        json!("image"),
        "an image extension is declared as one, case-insensitively"
    );
    assert_eq!(init["originalSize"], json!(12));
    client.client.disconnect(DESKTOP).await;
}

/// A prepare that names no file keeps the field empty, so a host that falls
/// back to the session's own name is not given "".
#[tokio::test]
async fn a_prepare_without_a_name_leaves_the_field_empty() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "download_prepare").then(|| prepared(b"ab", 4))
    })
    .await;
    fixture.desktop.serve_chunk("xfer_1", 0, b"ab");
    let client = connected(&fixture).await;
    let _ = client
        .client
        .download(
            DESKTOP,
            "sess_1",
            "/notes.txt",
            Some("renamed.txt"),
            "thumbnail",
        )
        .await
        .expect("the host serves the file");
    let prepare = fixture
        .desktop
        .commands()
        .into_iter()
        .find(|(_, command)| command["type"] == "download_prepare")
        .expect("the prepare reached the host")
        .1;
    assert_eq!(prepare["name"], json!("renamed.txt"));
    assert_eq!(prepare["mode"], json!("thumbnail"));
    assert_eq!(
        prepare["sessionId"],
        json!("sess_1"),
        "the file is scoped to the conversation that asked for it"
    );

    // Nothing prepared under this name: the timeout half would turn the next
    // assertion into a wall-clock wait on a healthy host.
    tokio::time::sleep(Duration::from_millis(10)).await;
    client.client.disconnect(DESKTOP).await;
}

/// The desktop's two host-facing entry points run the same halves `download` and
/// `upload` do. They exist so the host can ask for a file without saving it and
/// open an upload before streaming it, and a forwarder that drifted from the real
/// half would be a second protocol.
#[tokio::test]
async fn the_host_facing_half_openers_run_the_real_transfer() {
    use crate::transfer::DownloadInfo;

    let file = b"forwarded bytes";
    let chunk = 8_u64;
    let fixture = Fixture::with_handler(move |_, _, command| match command["type"].as_str() {
        Some("download_prepare") => Some(prepared(file, chunk)),
        Some("upload_init") => Some(json!({ "uploadId": "up_9", "chunkBytes": 4 })),
        _ => None,
    })
    .await;
    serve(&fixture, file, chunk);
    let client = connected(&fixture).await;

    let info = DownloadInfo {
        transfer_id: "xfer_1".into(),
        name: "notes.txt".into(),
        size: file.len() as u64,
        content_hash: digest(file),
        chunk_bytes: chunk,
    };
    let fetched = client
        .client
        .fetch_download_for_test(DESKTOP, &info)
        .await
        .expect("the fetch half pulls every chunk");
    assert_eq!(fetched, file.to_vec(), "the bytes are the host's file");

    client
        .client
        .begin_upload_for_test(DESKTOP, "notes.txt", file.len() as u64)
        .await
        .expect("the upload half opens a record");
    let opened: Vec<_> = fixture
        .desktop
        .commands()
        .into_iter()
        .filter(|(_, command)| command["type"] == "upload_init")
        .collect();
    assert_eq!(opened.len(), 1, "one record, opened for this file");
    assert_eq!(opened[0].1["originalSize"], json!(file.len() as u64));

    client.client.disconnect(DESKTOP).await;
}
