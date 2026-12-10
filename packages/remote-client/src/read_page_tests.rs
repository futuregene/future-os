//! A page that arrives in pieces, and what the client does with it.
//!
//! `chunkedRead` is set by the client on every page-producing command, so a
//! reply over the host's threshold is an immutable snapshot split into
//! ≤192 KiB chunks: the reply names the first one and the rest are pulled by
//! offset. Reassembly is all-or-nothing — a half page that still parses is
//! worse than an error the reader can retry — and every way it can go wrong is
//! only reachable from a host that answers, so these drive the real `request`.
use crate::broker_fixture::{connected, Fixture, DESKTOP};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};

/// The host's chunk size, from which every offset is derived.
const PAGE_CHUNK_BYTES: usize = 192 * 1024;

/// One chunk of `page`, addressed the way the host addresses it.
fn chunk_of(page: &[u8], id: &str, offset: usize, size: usize) -> Value {
    let end = (offset + size).min(page.len());
    let part = &page[offset..end];
    json!({
        "readChunk": {
            "id": id,
            "totalBytes": page.len(),
            "offset": offset,
            "nextOffset": end,
            "data": URL_SAFE_NO_PAD.encode(part),
        }
    })
}

/// A JSON page of `chunks` whole chunks plus a little, so its last chunk is
/// short and every earlier one is exactly the host's size.
fn page_of_chunks(chunks: usize) -> Vec<u8> {
    let filler = "x".repeat(chunks * PAGE_CHUNK_BYTES + 64);
    let page = serde_json::to_vec(&json!({ "events": [{ "text": "one" }], "padding": filler }))
        .expect("encodes");
    assert!(page.len() > chunks * PAGE_CHUNK_BYTES);
    page
}

/// A page just past one whole chunk: a complete read is two pulls.
fn two_chunk_page() -> Vec<u8> {
    page_of_chunks(1)
}

/// A page over the host's threshold arrives whole, in as many pulls as it takes.
#[tokio::test]
async fn a_chunked_page_is_reassembled_into_the_document_the_host_meant() {
    let page = two_chunk_page();
    let expected: Value = serde_json::from_slice(&page).expect("the page is JSON");
    let host_page = page.clone();
    let fixture = Fixture::with_handler(move |_, _, command| match command["type"].as_str() {
        Some("get_events") => Some(chunk_of(&host_page, "page_1", 0, PAGE_CHUNK_BYTES)),
        Some("get_read_chunk") => {
            let offset = command["offset"].as_u64().expect("an offset") as usize;
            assert_eq!(
                command["replyId"],
                json!("page_1"),
                "a fetch names the snapshot it belongs to"
            );
            Some(chunk_of(&host_page, "page_1", offset, PAGE_CHUNK_BYTES))
        }
        _ => None,
    })
    .await;
    let client = connected(&fixture).await;

    let reply = client
        .client
        .request(
            DESKTOP,
            json!({ "type": "get_events", "sessionId": "sess_1" }),
            "sess_1",
        )
        .await
        .expect("the whole page is fetched");
    assert_eq!(reply, expected, "the caller gets one document, not a piece");
    assert!(
        reply.get("readChunk").is_none(),
        "the address the host put on the reply must not survive into the document"
    );

    // The fetches are issued as chunks of a single page: the first came with the
    // reply, the rest by offset.
    let fetches: Vec<_> = fixture
        .desktop
        .commands()
        .into_iter()
        .filter(|(_, command)| command["type"] == "get_read_chunk")
        .map(|(_, command)| command)
        .collect();
    assert_eq!(fetches.len(), 1, "one further chunk: {fetches:?}");
    assert_eq!(fetches[0]["offset"], json!(PAGE_CHUNK_BYTES));
    client.client.disconnect(DESKTOP).await;
}

/// The carrier this client negotiates: a page whose bytes travel behind its JSON.
///
/// Every connection declares `read_binary_v1`, so a host with a page to send
/// puts the chunk's bytes after the reply's header instead of base64 inside it.
/// The rest of this file is served the legacy JSON carrier, so nothing here has
/// ever read the one the client actually asks for.
#[tokio::test]
async fn a_frame_carried_page_is_reassembled_from_bytes_that_stay_out_of_the_json() {
    let page = two_chunk_page();
    let expected: Value = serde_json::from_slice(&page).expect("the page is JSON");
    let fixture = Fixture::start().await;
    let host_page = page.clone();
    fixture.desktop.serve_frames(move |command| {
        let (id, offset) = match command["type"].as_str()? {
            "get_events" => ("page_1", 0),
            "get_read_chunk" => ("page_1", command["offset"].as_u64()? as usize),
            _ => return None,
        };
        let end = (offset + PAGE_CHUNK_BYTES).min(host_page.len());
        let header = json!({
            "readChunk": {
                "id": id,
                "totalBytes": host_page.len(),
                "offset": offset,
                "nextOffset": end,
            }
        });
        Some((header, host_page[offset..end].to_vec()))
    });
    let client = connected(&fixture).await;

    let reply = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .expect("both chunks arrive as frames and are joined");
    assert_eq!(
        reply, expected,
        "the bytes behind the header are the page, not a base64 copy of it"
    );
    let fetches = fixture
        .desktop
        .commands()
        .into_iter()
        .filter(|(_, command)| command["type"] == "get_read_chunk")
        .count();
    assert_eq!(fetches, 1, "the second chunk was pulled by offset");
    client.client.disconnect(DESKTOP).await;
}

/// A frame whose header carries no page address is refused as a page shape: the
/// bytes would have nowhere to go, and returning the header alone would hand a
/// caller a fragment it cannot see is a fragment.
#[tokio::test]
async fn a_frame_without_a_page_address_is_refused() {
    let fixture = Fixture::start().await;
    fixture.desktop.serve_frames(|command| {
        (command["type"] == "get_events").then(|| (json!({ "events": [] }), b"body".to_vec()))
    });
    let client = connected(&fixture).await;
    let error = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_read_invalid_chunk");
    client.client.disconnect(DESKTOP).await;
}

/// A page past the host's own ceiling is refused instead of buffered.
#[tokio::test]
async fn a_page_past_the_ceiling_is_refused() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "get_events").then(|| {
            json!({
                "readChunk": {
                    "id": "page_big",
                    "totalBytes": 17 * 1024 * 1024_u64,
                    "offset": 0,
                    "nextOffset": PAGE_CHUNK_BYTES,
                    "data": URL_SAFE_NO_PAD.encode(b"x"),
                }
            })
        })
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_read_too_large");
    client.client.disconnect(DESKTOP).await;
}

/// A second chunk from another snapshot — a re-read that raced this one — is
/// refused rather than written into the page.
#[tokio::test]
async fn a_chunk_from_another_snapshot_is_refused() {
    let page = two_chunk_page();
    let host_page = page.clone();
    let fixture = Fixture::with_handler(move |_, _, command| match command["type"].as_str() {
        Some("get_events") => Some(chunk_of(&host_page, "page_1", 0, PAGE_CHUNK_BYTES)),
        Some("get_read_chunk") => {
            let offset = command["offset"].as_u64().expect("an offset") as usize;
            // The same offsets, under the id of a snapshot taken later: without
            // the id check the assembled bytes would still parse.
            Some(chunk_of(&host_page, "page_2", offset, PAGE_CHUNK_BYTES))
        }
        _ => None,
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_read_invalid_chunk");
    client.client.disconnect(DESKTOP).await;
}

/// A short chunk with more page to come would leave a hole, so it is refused.
#[tokio::test]
async fn a_short_chunk_that_is_not_the_end_is_refused() {
    let page = page_of_chunks(2);
    let host_page = page.clone();
    let fixture = Fixture::with_handler(move |_, _, command| match command["type"].as_str() {
        Some("get_events") => Some(chunk_of(&host_page, "page_1", 0, PAGE_CHUNK_BYTES)),
        Some("get_read_chunk") => {
            let offset = command["offset"].as_u64().expect("an offset") as usize;
            // Half a chunk, and not the end of the page.
            Some(chunk_of(&host_page, "page_1", offset, PAGE_CHUNK_BYTES / 2))
        }
        _ => None,
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_read_invalid_chunk");
    client.client.disconnect(DESKTOP).await;
}

/// A reply whose page address is unreadable is an error, not a document.
#[tokio::test]
async fn a_page_without_an_offset_is_refused() {
    let fixture = Fixture::with_handler(|_, _, command| {
        (command["type"] == "get_events")
            .then(|| json!({ "readChunk": { "id": "page_1", "totalBytes": 4, "nextOffset": 4 } }))
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_read_invalid_chunk");
    client.client.disconnect(DESKTOP).await;
}

/// A single-chunk page is a page like any other: the reply that names it is the
/// whole document, and nothing is fetched.
#[tokio::test]
async fn a_page_that_fits_one_chunk_costs_one_round_trip() {
    let page = serde_json::to_vec(&json!({ "events": [{ "text": "small" }] })).expect("encodes");
    let expected: Value = serde_json::from_slice(&page).expect("the page is JSON");
    let host_page = page.clone();
    let fixture = Fixture::with_handler(move |_, _, command| {
        (command["type"] == "get_events")
            .then(|| chunk_of(&host_page, "page_1", 0, PAGE_CHUNK_BYTES))
    })
    .await;
    let client = connected(&fixture).await;
    let reply = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .expect("the page is one chunk");
    assert_eq!(reply, expected);
    assert!(
        fixture
            .desktop
            .commands()
            .iter()
            .all(|(_, command)| command["type"] != "get_read_chunk"),
        "a page that fits is not fetched again"
    );
    client.client.disconnect(DESKTOP).await;
}

/// A continuation that declares a different page size than the reply that
/// opened it cannot be written into the buffer, so it is refused.
///
/// The allocation is the size the first chunk declared; a later chunk claiming
/// more would have to grow it, and a chunk claiming less would leave the tail
/// zeroed — either way the caller would be handed bytes the host never sent.
#[tokio::test]
async fn a_continuation_that_disagrees_about_the_page_size_is_refused() {
    // Two whole chunks and a tail, so the continuation under test is a *full*
    // chunk: a short one is refused by the hole check before the size is
    // compared, which is a different guard.
    let page = page_of_chunks(2);
    let host_page = page.clone();
    let fixture = Fixture::with_handler(move |_, _, command| {
        let offset = match command["type"].as_str()? {
            "get_events" => 0,
            "get_read_chunk" => command["offset"].as_u64()? as usize,
            _ => return None,
        };
        let mut chunk = chunk_of(&host_page, "page_1", offset, PAGE_CHUNK_BYTES);
        if offset > 0 {
            // The same bytes and a full chunk, under a page the host now says is
            // a chunk bigger than the one the reply that opened it named.
            chunk["readChunk"]["totalBytes"] = json!(host_page.len() + PAGE_CHUNK_BYTES);
        }
        Some(chunk)
    })
    .await;
    let client = connected(&fixture).await;
    let error = client
        .client
        .request(DESKTOP, json!({ "type": "get_events" }), "sess_1")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "remote_read_invalid_chunk");
    client.client.disconnect(DESKTOP).await;
}

/// A page read for a run names that run on every chunk it pulls.
///
/// The continuation is a command of its own: the host resolves a run-scoped
/// page by the run it was taken for, so a chunk fetched without the id is a
/// chunk of whichever run the session happens to be on now.
#[tokio::test]
async fn a_run_scoped_page_names_its_run_on_every_continuation() {
    let page = two_chunk_page();
    let expected: Value = serde_json::from_slice(&page).expect("the page is JSON");
    let fixture = Fixture::with_handler(move |_, _, command| {
        let offset = match command["type"].as_str()? {
            "get_events" => 0,
            "get_read_chunk" => command["offset"].as_u64()? as usize,
            _ => return None,
        };
        Some(chunk_of(&page, "page_1", offset, PAGE_CHUNK_BYTES))
    })
    .await;
    let client = connected(&fixture).await;
    let reply = client
        .client
        .request(
            DESKTOP,
            json!({ "type": "get_events", "sessionId": "sess_1", "runId": "run_7" }),
            "sess_1",
        )
        .await
        .expect("the page is fetched");
    assert_eq!(reply, expected);

    let fetches: Vec<_> = fixture
        .desktop
        .commands()
        .into_iter()
        .filter(|(_, command)| command["type"] == "get_read_chunk")
        .map(|(_, command)| command)
        .collect();
    assert_eq!(fetches.len(), 1, "one further chunk: {fetches:?}");
    assert_eq!(fetches[0]["runId"], json!("run_7"));
    assert_eq!(fetches[0]["sessionId"], json!("sess_1"));
    client.client.disconnect(DESKTOP).await;
}
