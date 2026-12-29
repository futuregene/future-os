use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageFormat, Rgb, RgbImage};
use std::io::Cursor;

fn pixels(format: ImageFormat, edge: u32) -> Vec<u8> {
    // Deterministic noise keeps the larger samples above Agent segmentation.
    let mut state = 42u32;
    let image = RgbImage::from_fn(edge, edge, |_, _| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let [a, b, c, _] = state.to_be_bytes();
        Rgb([a, b, c])
    });
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

fn block(bytes: &[u8]) -> Value {
    json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}", STANDARD.encode(bytes))}})
}

fn agent() -> Connection {
    Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap()
}

#[test]
fn final_reply_exposes_only_the_two_versioned_files_and_caption_on_demand() {
    let _home = TestHome::new("proof-pair");
    let png = pixels(ImageFormat::Png, 128);
    let jpeg = pixels(ImageFormat::Jpeg, 128);
    let mut db = with_blocks(
        json!([
            {"type":"reasoning","text":"private"},
            {"type":"text","text":"Draft and print layout"},
            block(&png),
            {"type":"image","mime_type":"image/jpeg","data":STANDARD.encode(&jpeg)},
        ]),
        false,
    );
    let work = row(&db);
    assert_eq!(work["artifacts"].as_array().unwrap().len(), 4);
    assert_eq!(
        preview(&db, &request(&work, 1)).unwrap()["content"],
        "Draft and print layout"
    );
    let mut images = Vec::new();
    for (index, mime, bytes) in [(2, "image/png", png), (3, "image/jpeg", jpeg)] {
        let item = &work["artifacts"][index];
        assert_eq!(item.as_object().unwrap().len(), 3);
        assert_eq!(item["mime"], mime);
        assert!(item["title"].as_str().unwrap().contains("128×128"));
        let proof = preview(&db, &request(&work, index)).unwrap();
        assert_eq!(
            proof,
            json!({"id":item["id"],"title":item["title"],"runId":work["runId"],
            "revision":work["revision"],"workId":work["id"],"mime":mime,
            "digest":format!("{:x}", Sha256::digest(&bytes)),"content":STANDARD.encode(bytes)})
        );
        images.push(proof);
    }
    let build = format!("sha256:{}", images[0]["digest"].as_str().unwrap());
    activate(&mut db, &work, &build, "council:inline-sha256:v1");
    db.execute(
        "UPDATE council_handoffs SET created_ms=?",
        [crate::council::now()],
    )
    .unwrap();
    resolve(&mut db, "delivered", &build, Some(&images[0])).unwrap();
    assert_eq!(preview(&db, &request(&work, 2)).unwrap_err(), CONFLICT);
    assert_eq!(
        resolve(&mut db, "verified", &build, Some(&images[1])).unwrap_err(),
        CONFLICT
    );
    resolve(&mut db, "verified", &build, Some(&images[0])).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_inline_checks", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    watch::refresh(&mut db).unwrap();
    assert_eq!(duty(&db)["health"], "unknown");
}

#[test]
fn image_only_work_cannot_be_accepted_after_scope_change_replacement_or_removal() {
    let _home = TestHome::new("proof-pixel");
    let mut db = with_blocks(json!([block(&pixels(ImageFormat::Png, 2))]), false);
    let original = row(&db);
    let req = request(&original, 1);
    let proof = preview(&db, &req).unwrap();
    let mut spoof = proof.clone();
    spoof["digest"] = "a".repeat(64).into();
    assert_eq!(
        resolve(&mut db, "delivered", "cover", Some(&spoof)).unwrap_err(),
        CONFLICT
    );
    db.execute_batch("SAVEPOINT detach; DELETE FROM council_memberships")
        .unwrap();
    assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
    db.execute_batch("ROLLBACK TO detach; RELEASE detach")
        .unwrap();
    resolve(&mut db, "delivered", "cover", Some(&proof)).unwrap();
    let delivered = row(&db);
    let req = request(&delivered, 1);
    let agent = agent();
    let other = block(&pixels(ImageFormat::Png, 3));
    agent
        .execute(
            "UPDATE message_blocks SET metadata_json=? WHERE kind='image_url'",
            [json!({"image_url":other["image_url"]}).to_string()],
        )
        .unwrap();
    assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
    let replacement = preview(&db, &request(&row(&db), 1)).unwrap();
    assert_ne!(replacement["id"], proof["id"]);
    for p in [&proof, &replacement] {
        assert_eq!(
            resolve(&mut db, "verified", "cover", Some(p)).unwrap_err(),
            CONFLICT
        );
    }
    agent
        .execute_batch("DELETE FROM message_blocks WHERE kind='image_url'")
        .unwrap();
    assert!(row(&db).get("artifacts").is_none());
    assert_eq!(row(&db)["artifactDigest"], proof["digest"]);
    assert_eq!(
        resolve(&mut db, "verified", "cover", None).unwrap_err(),
        CONFLICT
    );
    resolve(&mut db, "rework", "cover", None).unwrap();
}

#[test]
fn unchanged_pixels_do_not_carry_a_verdict_to_a_changed_pair_or_caption() {
    let _home = TestHome::new("proof-pair-removal");
    let a = pixels(ImageFormat::Png, 3);
    let b = pixels(ImageFormat::Jpeg, 4);
    let mut db = with_blocks(
        json!([
            {"type":"text","text":ANSWER}, block(&a),
            {"type":"image","mime_type":"image/jpeg","data":STANDARD.encode(&b)}
        ]),
        false,
    );
    let original = row(&db);
    let first = request(&original, 2);
    let proof = preview(&db, &first).unwrap();
    assert_eq!(
        preview(&db, &request(&original, 3)).unwrap()["content"],
        STANDARD.encode(b)
    );
    let agent = agent();
    agent
        .execute_batch("DELETE FROM message_blocks WHERE kind='image'")
        .unwrap();
    let single = row(&db);
    assert_ne!(single["artifacts"][1]["id"], original["artifacts"][1]["id"]);
    assert_eq!(preview(&db, &first).unwrap_err(), CONFLICT);
    let current = preview(&db, &request(&single, 2)).unwrap();
    assert_eq!(current["digest"], proof["digest"]);
    assert_eq!(
        resolve(&mut db, "delivered", "layout", Some(&proof)).unwrap_err(),
        CONFLICT
    );
    resolve(&mut db, "delivered", "layout", Some(&current)).unwrap();
    agent.execute("DELETE FROM content_references WHERE content_id IN (SELECT content_id FROM content_segments WHERE body=?)", [ANSWER]).unwrap();
    agent
        .execute_batch("UPDATE message_blocks SET text='revised' WHERE ordinal=0 AND kind='text'")
        .unwrap();
    let changed = preview(&db, &request(&row(&db), 2)).unwrap();
    assert_eq!(changed["digest"], current["digest"]);
    assert_ne!(changed["id"], current["id"]);
    assert_eq!(
        resolve(&mut db, "verified", "layout", Some(&current)).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn broken_segment_or_reference_never_falls_back_to_a_caption_or_another_run() {
    let _home = TestHome::new("proof-sealed-image");
    let mut db = with_blocks(
        json!([{"type":"text","text":ANSWER}, block(&pixels(ImageFormat::Png, 128))]),
        false,
    );
    let work = row(&db);
    let req = request(&work, 2);
    let proof = preview(&db, &req).unwrap();
    let agent = agent();
    let id: i64 = agent.query_one("SELECT content_id FROM content_references WHERE field='/content/1/image_url' AND encoding='json'", [], |r| r.get(0)).unwrap();
    let count: i64 = agent
        .query_row(
            "SELECT count(*) FROM content_segments WHERE content_id=?",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(count > 1);
    for (damage, restore) in [
        (
            "UPDATE content_references SET encoding='text' WHERE content_id=?",
            "UPDATE content_references SET encoding='json' WHERE content_id=?",
        ),
        (
            "UPDATE content_references SET byte_length=byte_length-1 WHERE content_id=?",
            "UPDATE content_references SET byte_length=byte_length+1 WHERE content_id=?",
        ),
        (
            "UPDATE content_references SET field='/content/1/other' WHERE content_id=?",
            "UPDATE content_references SET field='/content/1/image_url' WHERE content_id=?",
        ),
    ] {
        assert_eq!(agent.execute(damage, [id]).unwrap(), 1);
        assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
        assert!(row(&db).get("artifacts").is_none());
        agent.execute(restore, [id]).unwrap();
        assert_eq!(row(&db), work);
    }
    agent.execute("UPDATE content_segments SET body='!' || substr(body,2) WHERE content_id=? AND byte_offset=0", [id]).unwrap();
    assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
    assert_eq!(
        resolve(&mut db, "delivered", "v1", Some(&proof)).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn a_question_with_an_image_stays_a_question_even_if_the_image_is_bad() {
    let _home = TestHome::new("proof-image-question");
    let mut db = with_blocks(
        json!([block(b"invalid"), {"type":"text","text":CHOICE}]),
        false,
    );
    assert!(row(&db).get("artifacts").is_none());
    for action in ["delivered", "failed", "rework"] {
        assert_eq!(resolve(&mut db, action, "a", None).unwrap_err(), CONFLICT);
    }
}

#[test]
fn no_external_or_ambiguous_sources_even_beside_plain_text() {
    let _home = TestHome::new("proof-links");
    let image = block(&pixels(ImageFormat::Png, 3));
    let db = with_blocks(
        json!([{"type":"text","text":ANSWER}, image, image, image]),
        false,
    );
    assert!(row(&db).get("artifacts").is_none());
    let agent = agent();
    agent
        .execute_batch("DELETE FROM message_blocks WHERE kind='image_url' AND ordinal>1")
        .unwrap();
    let work = row(&db);
    let req = request(&work, 2);
    preview(&db, &req).unwrap();
    for url in [
        "file:///private/image.png",
        "../image.png",
        "https://example.invalid/x",
        "data:image/svg+xml;base64,PHN2Zy8+",
        "data:image/png;base64,PHN2Zy8+",
        "data:image/png;base64,!",
    ] {
        agent
            .execute(
                "UPDATE message_blocks SET metadata_json=? WHERE kind='image_url'",
                [json!({"image_url":{"url":url}}).to_string()],
            )
            .unwrap();
        assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
        assert!(row(&db).get("artifacts").is_none());
    }
}

fn png_crc(bytes: &mut [u8], at: usize, len: usize) {
    let mut crc = flate2::Crc::new();
    crc.update(&bytes[at + 4..at + 8 + len]);
    bytes[at + 8 + len..at + 12 + len].copy_from_slice(&crc.sum().to_be_bytes());
}

#[test]
fn only_bounded_decodable_single_rasters_are_eligible() {
    let check = |mime: &str, bytes: &[u8]| {
        let header = json!({"mime_type":mime,"data":""}).to_string();
        raster::parse(
            "image",
            &header,
            Some(("text".into(), STANDARD.encode(bytes))),
            true,
        )
        .is_some()
    };
    let png = pixels(ImageFormat::Png, 4);
    let jpeg = pixels(ImageFormat::Jpeg, 4);
    for (mime, bytes) in [("image/png", &png), ("image/jpeg", &jpeg)] {
        assert!(check(mime, bytes));
        assert!(!check(mime, &bytes[..bytes.len() - 1]));
        assert!(!check(mime, &[bytes.as_slice(), b"<script>"].concat()));
    }
    assert!(!check("image/jpeg", &png));
    assert!(!check("image/png", &jpeg));
    assert!(!check("image/webp", &png));
    for (w, h) in [(0u32, 1u32), (1, 4097), (2049, 2048), (u32::MAX, u32::MAX)] {
        let mut bad = png.clone();
        bad[16..20].copy_from_slice(&w.to_be_bytes());
        bad[20..24].copy_from_slice(&h.to_be_bytes());
        png_crc(&mut bad, 8, 13);
        assert!(!check("image/png", &bad));
    }
    let mut bad = png.clone();
    bad[32] ^= 1;
    assert!(!check("image/png", &bad));
    for kind in [b"acTL", b"eXIf", b"tEXt", b"IHDR"] {
        let mut bad = [&png[..33], &[0; 12], &png[33..]].concat();
        bad[37..41].copy_from_slice(kind);
        png_crc(&mut bad, 33, 0);
        assert!(!check("image/png", &bad));
    }
    let idat = png.windows(4).position(|w| w == b"IDAT").unwrap();
    let len = u32::from_be_bytes(png[idat - 4..idat].try_into().unwrap()) as usize;
    let mut corrupt = png.clone();
    corrupt[idat + 4] = 0; // valid chunk CRC, invalid deflate stream
    png_crc(&mut corrupt, idat - 4, len);
    assert!(!check("image/png", &corrupt));
    for segment in [
        b"\xff\xe1\x00\x06Exif".as_slice(),
        b"\xff\xdb\x00\x01",
        b"\xff\xd9",
        b"\xff\xda\x00\x08",
    ] {
        assert!(!check(
            "image/jpeg",
            &[&jpeg[..2], segment, &jpeg[2..]].concat()
        ));
    }
    for extra in [1, 3] {
        assert!(!check("image/png", &vec![0; 1024 * 1024 + extra]));
    }
}
