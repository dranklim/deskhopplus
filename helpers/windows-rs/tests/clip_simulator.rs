// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::Rc;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use deskhop_helper::bundle::{BundlePart, PART_PNG, PART_TEXT, pack as pack_bundle};
use deskhop_helper::clip::{
    AeadProvider, ClipKind, ClipOutput, ClipService, FileDelivery, FileEntry, FileOffer,
};
use deskhop_helper::core::{self, DhClipOffer, DhDeviceDrops, DhSealAead, DhSealEntropy, DhSealTx};

const DH_MSG_CLIP_OFFER: u8 = 0x30;
const DH_MSG_CLIP_REQUEST: u8 = 0x31;
const DH_MSG_SEAL_OFFER: u8 = 0x37;
const DH_MSG_CLIP_CHUNK: u8 = 0x32;
const DH_MSG_CLIP_RETRANSMIT: u8 = 0x35;
const DH_MSG_CLIP_CREDIT: u8 = 0x36;
const DH_MSG_SEAL_ACCEPT: u8 = 0x38;
const DH_MSG_SEAL_STALE: u8 = 0x39;
const DH_MSG_CLIP_RECEIVED: u8 = 0x3A;
const DH_CLIP_MAY_SEND: u8 = 0x01;
const DH_CLIP_MAY_RECEIVE: u8 = 0x02;

#[derive(Clone, Copy)]
enum Side {
    A,
    B,
}

#[derive(Default)]
struct Deliveries {
    bytes: Vec<Vec<u8>>,
    kinds: Vec<ClipKind>,
    files: Vec<FileDelivery>,
    file_offers: Vec<FileOffer>,
    withdrawn_offers: Vec<u32>,
    lazy_images: Vec<(u32, u64)>,
    frames: Vec<(u8, Vec<u8>)>,
    told_user: Vec<String>,
    protocol_errors: Vec<String>,
    notes: Vec<String>,
    auto_file_decision: Option<bool>,
    auto_user_arrival: bool,
    manual_lazy_requests: bool,
}

struct TestAead;

impl AeadProvider for TestAead {
    fn seal(
        &mut self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        aad: &[u8],
        plaintext: &[u8],
        ciphertext: &mut [u8],
        tag: &mut [u8; 16],
    ) -> bool {
        let cipher = Aes256Gcm::new_from_slice(key).expect("fixed AES-256 key");
        let Ok(encrypted) = cipher.encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        ) else {
            return false;
        };
        let split = encrypted.len() - tag.len();
        ciphertext[..split].copy_from_slice(&encrypted[..split]);
        tag.copy_from_slice(&encrypted[split..]);
        true
    }

    fn open(
        &mut self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        aad: &[u8],
        ciphertext: &[u8],
        tag: &[u8; 16],
        plaintext: &mut [u8],
    ) -> bool {
        let cipher = Aes256Gcm::new_from_slice(key).expect("fixed AES-256 key");
        let mut encrypted = Vec::with_capacity(ciphertext.len() + tag.len());
        encrypted.extend_from_slice(ciphertext);
        encrypted.extend_from_slice(tag);
        let Ok(opened) = cipher.decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: &encrypted,
                aad,
            },
        ) else {
            return false;
        };
        plaintext.copy_from_slice(&opened);
        true
    }
}

struct TestAeadContext {
    provider: TestAead,
}

unsafe extern "C" fn test_aead_seal(
    context: *mut c_void,
    key: *const u8,
    nonce: *const u8,
    aad: *const u8,
    aad_len: usize,
    plaintext: *const u8,
    plaintext_len: usize,
    ciphertext: *mut u8,
    tag: *mut u8,
) -> bool {
    let context = unsafe { &mut *(context as *mut TestAeadContext) };
    let key = unsafe { &*(key as *const [u8; 32]) };
    let nonce = unsafe { &*(nonce as *const [u8; 12]) };
    let aad = unsafe {
        if aad_len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(aad, aad_len)
        }
    };
    let plaintext = unsafe { std::slice::from_raw_parts(plaintext, plaintext_len) };
    let ciphertext = unsafe { std::slice::from_raw_parts_mut(ciphertext, plaintext_len) };
    let tag = unsafe { &mut *(tag as *mut [u8; 16]) };
    context
        .provider
        .seal(key, nonce, aad, plaintext, ciphertext, tag)
}

unsafe extern "C" fn test_aead_open(
    _context: *mut c_void,
    _key: *const u8,
    _nonce: *const u8,
    _aad: *const u8,
    _aad_len: usize,
    _ciphertext: *const u8,
    _ciphertext_len: usize,
    _tag: *const u8,
    _plaintext: *mut u8,
) -> bool {
    false
}

struct TestEntropy {
    counter: u8,
}

unsafe extern "C" fn test_entropy(context: *mut c_void, output: *mut u8, len: usize) -> bool {
    let context = unsafe { &mut *(context as *mut TestEntropy) };
    context.counter = context.counter.wrapping_add(1);
    let bytes = unsafe { std::slice::from_raw_parts_mut(output, len) };
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = (index as u8)
            .wrapping_mul(31)
            .wrapping_add(77u8.wrapping_mul(7))
            .wrapping_add(context.counter);
    }
    true
}

#[test]
fn a_copy_never_leaves_unsealed_and_first_offers_a_seal() {
    let mut entropy_byte = 1u8;
    let mut service = ClipService::new(
        Box::new(TestAead),
        move |out| {
            for byte in out {
                *byte = entropy_byte;
                entropy_byte = entropy_byte.wrapping_add(7);
            }
        },
        64 * 1024,
    );

    let outputs = service.local_copy(ClipKind::Text, b"secret text");

    let sends: Vec<_> = outputs
        .iter()
        .filter_map(|output| match output {
            ClipOutput::Send { kind, body } => Some((*kind, body)),
            _ => None,
        })
        .collect();
    assert_eq!(sends.len(), 1, "unexpected outputs: {outputs:?}");
    assert_eq!(sends[0].0, DH_MSG_SEAL_OFFER);
    assert_eq!(sends[0].1.len(), 84);
    assert!(outputs.iter().any(
        |output| matches!(output, ClipOutput::Note(note) if note.contains("waiting for a seal"))
    ));
    assert!(
        sends.iter().all(|(_, body)| !body
            .windows(b"secret text".len())
            .any(|part| part == b"secret text")),
        "the clipboard bytes must not be put on the wire before a seal is live"
    );
}

#[test]
fn text_crosses_between_two_rust_helpers_byte_for_byte() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let awkward = b"tab\there\nnewline, \xE2\x80\x94 and a NUL: \0 after it";

    let outputs = a.local_copy(ClipKind::Text, awkward);
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes, vec![awkward.to_vec()]);
    assert!(delivered_to_a.bytes.is_empty());
}

#[test]
fn a_bundle_crosses_eagerly_and_stays_byte_identical() {
    let mut a = service(1);
    let mut b = service(2);
    let png = [0x89, b'P', b'N', b'G'];
    let packed = pack_bundle(&[
        BundlePart {
            kind: PART_TEXT,
            bytes: b"hello",
        },
        BundlePart {
            kind: PART_PNG,
            bytes: &png,
        },
    ])
    .expect("bundle");
    let outputs = a.local_copy(ClipKind::Bundle, &packed);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.kinds, vec![ClipKind::Bundle]);
    assert_eq!(delivered_to_b.bytes, vec![packed]);
    assert!(delivered_to_b.lazy_images.is_empty());
}

#[test]
fn a_second_copy_supersedes_the_one_it_replaces() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut outputs = a.local_copy(ClipKind::Text, b"first");
    outputs.extend(a.local_copy(ClipKind::Text, b"second"));

    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes, vec![b"second".to_vec()]);
}

#[test]
fn a_multi_chunk_payload_uses_credit_and_reassembles_exactly() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let payload: Vec<u8> = (0..48_000).map(|index| (index % 251) as u8).collect();

    let outputs = a.local_copy(ClipKind::Text, &payload);
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes, vec![payload]);
    assert!(delivered_to_a.bytes.is_empty());
}

#[test]
fn a_starved_receive_sweeps_and_asks_for_its_chunks_again() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let warm = a.local_copy(ClipKind::Text, b"warm the seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let payload = vec![b'z'; 40_000];
    let mut drops = [(DH_MSG_CLIP_CREDIT, 6usize)];
    let outputs = a.local_copy(ClipKind::Text, &payload);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert_eq!(
        delivered_to_b.bytes.len(),
        1,
        "the starved transfer unexpectedly completed; A sent {:?}, B sent {:?}",
        delivered_to_a
            .frames
            .iter()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>(),
        delivered_to_b
            .frames
            .iter()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>()
    );

    let mut now = ClipService::SWEEP_DELAY_MS;
    while delivered_to_b.bytes.len() < 2 && now < ClipService::STALL_TIMEOUT_MS {
        let tick = b.tick(now, None);
        settle(
            &mut a,
            &mut b,
            Side::B,
            tick,
            &mut delivered_to_a,
            &mut delivered_to_b,
        );
        now += ClipService::SWEEP_DELAY_MS;
    }

    assert_eq!(delivered_to_b.bytes.last(), Some(&payload));
    assert!(
        delivered_to_b
            .notes
            .iter()
            .any(|note| note.contains("asked for again"))
    );
}

#[test]
fn a_receive_that_only_sweeps_is_still_abandoned_at_the_deadline() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let warm = a.local_copy(ClipKind::Text, b"warm the seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let mut drops = [(0x31, usize::MAX)];
    let outputs = a.local_copy(ClipKind::Text, b"into the void");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert_eq!(delivered_to_b.bytes.len(), 1);

    let mut abandoned = false;
    for step in 0..=16u32 {
        let now = step * ClipService::SWEEP_DELAY_MS;
        let outputs = b.tick(now, None);
        abandoned |= outputs.iter().any(
            |output| matches!(output, ClipOutput::Note(note) if note.contains("was abandoned")),
        );
    }

    assert!(abandoned);
    assert_eq!(delivered_to_b.bytes.len(), 1);
}

#[test]
fn a_large_image_is_prefetched_only_after_the_paste_side_requests_it() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let payload: Vec<u8> = (0..300_000).map(|index| (index % 251) as u8).collect();

    let outputs = a.local_copy(ClipKind::Png, &payload);
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.lazy_images, vec![(1, payload.len() as u64)]);
    assert_eq!(delivered_to_b.bytes, vec![payload]);
    assert!(delivered_to_a.bytes.is_empty());
}

#[test]
fn a_dropped_chunk_is_retransmitted_and_the_payload_still_arrives() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let payload: Vec<u8> = (0..20_000).map(|index| (index % 239) as u8).collect();
    let mut drops = [(DH_MSG_CLIP_CHUNK, 1usize)];

    let outputs = a.local_copy(ClipKind::Text, &payload);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    assert_eq!(delivered_to_b.bytes, vec![payload]);
    assert_eq!(drops[0].1, 0);
}

#[test]
fn a_dropped_offer_is_retried_after_the_sweep_interval() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_CLIP_OFFER, 1usize)];
    let outputs = a.local_copy(ClipKind::Text, b"recover after a lost offer");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert!(delivered_to_b.bytes.is_empty());

    let first_tick = a.tick(0, None);
    settle(
        &mut a,
        &mut b,
        Side::A,
        first_tick,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let retry = a.tick(ClipService::SWEEP_DELAY_MS, None);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        retry,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    assert_eq!(
        delivered_to_b.bytes,
        vec![b"recover after a lost offer".to_vec()]
    );
    assert_eq!(drops[0].1, 0);
}

#[test]
fn a_copy_survives_a_lost_initial_seal_offer() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_SEAL_OFFER, 1usize)];
    let outputs = a.local_copy(ClipKind::Text, b"survives a lost seal offer");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert!(delivered_to_b.bytes.is_empty());

    let _ = a.tick(0, None);
    let retry = a.tick(ClipService::SWEEP_DELAY_MS, None);
    settle(
        &mut a,
        &mut b,
        Side::A,
        retry,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(
        delivered_to_b.bytes,
        vec![b"survives a lost seal offer".to_vec()]
    );
    assert_eq!(drops[0].1, 0);
}

#[test]
fn a_copy_survives_a_lost_initial_seal_accept() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_SEAL_ACCEPT, 1usize)];
    let outputs = a.local_copy(ClipKind::Text, b"survives a lost seal accept");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert!(delivered_to_b.bytes.is_empty());

    let _ = a.tick(0, None);
    let retry = a.tick(ClipService::SWEEP_DELAY_MS, None);
    settle(
        &mut a,
        &mut b,
        Side::A,
        retry,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(
        delivered_to_b.bytes,
        vec![b"survives a lost seal accept".to_vec()]
    );
    assert_eq!(drops[0].1, 0);
}

#[test]
fn a_slow_seal_accept_survives_an_offer_retry() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_SEAL_ACCEPT, 2usize)];
    let outputs = a.local_copy(ClipKind::Text, b"survives a slow seal accept");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    let held_accept = delivered_to_b
        .frames
        .iter()
        .find(|(kind, _)| *kind == DH_MSG_SEAL_ACCEPT)
        .expect("no seal accept was built")
        .1
        .clone();

    let _ = a.tick(0, None);
    let retry = a.tick(ClipService::SWEEP_DELAY_MS, None);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        retry,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    let late = a.received(DH_MSG_SEAL_ACCEPT, &held_accept);
    settle(
        &mut a,
        &mut b,
        Side::A,
        late,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(
        drops[0].1,
        0,
        "the offer retry did not build another accept; A sent {:?}, B sent {:?}",
        delivered_to_a
            .frames
            .iter()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>(),
        delivered_to_b
            .frames
            .iter()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        delivered_to_b.bytes.last().map(Vec::as_slice),
        Some(b"survives a slow seal accept".as_slice())
    );
    assert!(
        delivered_to_a
            .notes
            .iter()
            .all(|note| !note.contains("seal accept could not be used"))
    );
}

#[test]
fn a_repeated_seal_preserves_an_incoming_transfer() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_CLIP_CHUNK, usize::MAX)];
    let payload = vec![b'x'; 50_000];
    let outputs = a.local_copy(ClipKind::Text, &payload);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    let offer = delivered_to_a
        .frames
        .iter()
        .find(|(kind, _)| *kind == DH_MSG_SEAL_OFFER)
        .expect("no seal offer was carried")
        .1
        .clone();
    let accept = delivered_to_b
        .frames
        .iter()
        .find(|(kind, _)| *kind == DH_MSG_SEAL_ACCEPT)
        .expect("no seal accept was carried")
        .1
        .clone();
    let repeated = b.received(DH_MSG_SEAL_OFFER, &offer);
    assert_eq!(repeated.len(), 1);
    assert!(matches!(
        &repeated[0],
        ClipOutput::Send { kind, body }
            if *kind == DH_MSG_SEAL_ACCEPT && *body == accept
    ));

    let _ = b.tick(0, None);
    let sweep = b.tick(ClipService::SWEEP_DELAY_MS, None);
    settle(
        &mut a,
        &mut b,
        Side::B,
        sweep,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes, vec![payload]);
}

#[test]
fn seal_retries_do_not_extend_the_copy_deadline() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_SEAL_OFFER, usize::MAX)];
    let outputs = a.local_copy(ClipKind::Text, b"never sealed");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    let _ = a.tick(0, None);
    let mut now = ClipService::SWEEP_DELAY_MS;
    while now < ClipService::STALL_TIMEOUT_MS {
        let outputs = a.tick(now, None);
        settle_with_drops(
            &mut a,
            &mut b,
            Side::A,
            outputs,
            &mut delivered_to_a,
            &mut delivered_to_b,
            &mut drops,
        );
        now += ClipService::SWEEP_DELAY_MS;
    }
    let expired = a.tick(ClipService::STALL_TIMEOUT_MS, None);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        expired,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("waiting for a seal"))
    );
    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("was abandoned"))
    );
    assert!(
        a.tick(
            ClipService::STALL_TIMEOUT_MS + ClipService::SWEEP_DELAY_MS,
            None
        )
        .is_empty()
    );
}

#[test]
fn an_unanswered_send_is_retained_rather_than_falsely_failed() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let warm = a.local_copy(ClipKind::Text, b"warm the seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let mut drops = [(DH_MSG_CLIP_REQUEST, usize::MAX)];
    let outputs = a.local_copy(ClipKind::Text, b"into the void");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert!(a.awaiting_send());

    assert!(a.tick(1, None).is_empty());
    let late = a.tick(ClipService::STALL_TIMEOUT_MS * 3, None);
    assert!(late.iter().all(|output| match output {
        ClipOutput::Note(note) => !note.contains("not answering"),
        ClipOutput::Send {
            kind: DH_MSG_CLIP_REQUEST | DH_MSG_CLIP_OFFER,
            ..
        } => true,
        ClipOutput::Send { .. } => false,
        _ => true,
    }));
    assert!(a.awaiting_send());
}

#[test]
fn stall_diagnostics_distinguish_unknown_clean_and_named_board_drops() {
    assert!(ClipService::drops_line(None).contains("stated no drop totals"));
    assert!(ClipService::drops_line(Some(&DhDeviceDrops::default())).contains("no drops"));

    let truncated = DhDeviceDrops {
        truncated: 3,
        ..DhDeviceDrops::default()
    };
    let line = ClipService::drops_line(Some(&truncated));
    assert!(line.contains("peer frames truncated 3"));
    assert!(!line.contains("orphan"));

    let split = DhDeviceDrops {
        outq: 7,
        outq_priority: 7,
        ..DhDeviceDrops::default()
    };
    assert!(
        ClipService::drops_line(Some(&split))
            .contains("outbound refused 7 (priority 7, bulk 0, bad header 0)")
    );
}

#[test]
fn a_copy_deadline_does_not_defeat_a_later_receive_sweep() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let warm = a.local_copy(ClipKind::Text, b"warm the seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let payload = vec![b'r'; 45_000];
    let mut drops = [
        (DH_MSG_CLIP_CHUNK, 1usize),
        (DH_MSG_CLIP_RETRANSMIT, usize::MAX),
    ];
    let outputs = a.local_copy(ClipKind::Text, &payload);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert_eq!(delivered_to_b.bytes.len(), 1);

    let _ = a.tick(0, None);
    let _ = a.tick(ClipService::STALL_TIMEOUT_MS + 1, None);

    drops[1].1 = 0;
    let _ = b.tick(0, None);
    let sweep = b.tick(ClipService::SWEEP_DELAY_MS + 1, None);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::B,
        sweep,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    assert_eq!(delivered_to_b.bytes.len(), 2);
    assert_eq!(delivered_to_b.bytes[1], payload);
}

#[test]
fn a_superseded_receive_gets_a_fresh_stall_deadline() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let warm = a.local_copy(ClipKind::Text, b"warm the seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let mut drops = [(DH_MSG_CLIP_REQUEST, usize::MAX)];
    let first = a.local_copy(ClipKind::Text, b"the first copy");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        first,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    let armed = b.tick(1, None);
    assert!(
        !armed.iter().any(
            |output| matches!(output, ClipOutput::Note(note) if note.contains("was abandoned"))
        )
    );

    let second = a.local_copy(ClipKind::Text, b"the second copy");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        second,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    let deadline = b.tick(ClipService::STALL_TIMEOUT_MS + 1, None);
    assert!(
        deadline.iter().all(
            |output| !matches!(output, ClipOutput::Note(note) if note.contains("was abandoned"))
        )
    );
}

#[test]
fn a_recovered_offer_reports_its_retrieval_once() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let warm = a.local_copy(ClipKind::Text, b"warm the seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let mut drops = [(DH_MSG_CLIP_OFFER, 1usize)];
    let outputs = a.local_copy(ClipKind::Text, b"recovered offer");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert_eq!(delivered_to_b.bytes.len(), 1);

    let armed = a.tick(0, None);
    settle(
        &mut a,
        &mut b,
        Side::A,
        armed,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let retry = a.tick(ClipService::SWEEP_DELAY_MS, None);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        retry,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    assert_eq!(
        delivered_to_b.bytes.last().map(Vec::as_slice),
        Some(b"recovered offer".as_slice())
    );
    assert_eq!(
        delivered_to_a
            .notes
            .iter()
            .filter(|note| note.contains("retry action(s) were produced"))
            .count(),
        1
    );
}

#[test]
fn a_delayed_offer_from_the_replaced_seal_cannot_revive() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let first = a.local_copy(ClipKind::Text, b"first, to establish a seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        first,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let old_offer = delivered_to_a
        .frames
        .iter()
        .rev()
        .find(|(kind, _)| *kind == DH_MSG_CLIP_OFFER)
        .expect("no offer was carried")
        .1
        .clone();

    a = service(3);
    let next = a.local_copy(ClipKind::Text, b"after the restart");
    settle(
        &mut a,
        &mut b,
        Side::A,
        next,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.bytes.len(), 2);

    let outputs = b.received(DH_MSG_CLIP_OFFER, &old_offer);
    assert!(outputs.iter().any(
        |output| matches!(output, ClipOutput::Send { kind, .. } if *kind == DH_MSG_SEAL_STALE)
    ));
    assert_eq!(delivered_to_b.bytes.len(), 2);
}

#[test]
fn a_restarted_helper_reusing_an_offer_id_is_not_a_conflict() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let first = a.local_copy(ClipKind::Text, b"first");
    settle(
        &mut a,
        &mut b,
        Side::A,
        first,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    a = service(3);
    let next = a.local_copy(ClipKind::Text, b"a different payload under the same id");
    settle(
        &mut a,
        &mut b,
        Side::A,
        next,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes.len(), 2);
    assert_eq!(
        delivered_to_b.bytes[1],
        b"a different payload under the same id"
    );
    assert!(delivered_to_b.protocol_errors.is_empty());
}

#[test]
fn a_finished_send_is_not_offered_for_cancellation_and_releases_its_provider() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let bytes = Rc::new(vec![0x5A; 64 * 1024]);
    let retained = Rc::downgrade(&bytes);
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "sent.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.files.len(), 1);
    assert!(!a.awaiting_send());
    assert!(a.abort_send().is_empty());
    assert!(retained.upgrade().is_none());
}

#[test]
fn an_offer_just_after_arrival_is_announced() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let payload = vec![0x5A; ClipService::FILE_PROMPT_THRESHOLD as usize + 1024];

    let _ = b.user_is_here();
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "big.bin".to_owned(),
            size: payload.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&payload);
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert!(delivered_to_b.file_offers.is_empty());

    let announced = b.tick(1, None);
    assert!(
        announced
            .iter()
            .any(|output| matches!(output, ClipOutput::FileOffer(_)))
    );

    let mut stale_a = service(3);
    let mut stale_b = service(4);
    let mut stale_to_a = Deliveries::default();
    let mut stale_to_b = Deliveries::default();
    let _ = stale_b.user_is_here();
    let _ = stale_b.tick(1, None);
    let stale_payload = vec![0x6B; ClipService::FILE_PROMPT_THRESHOLD as usize + 1024];
    let stale = stale_a.local_copy_files(
        vec![FileEntry {
            name: "late.bin".to_owned(),
            size: stale_payload.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&stale_payload);
            true
        },
    );
    settle(
        &mut stale_a,
        &mut stale_b,
        Side::A,
        stale,
        &mut stale_to_a,
        &mut stale_to_b,
    );
    let too_late = stale_b.tick(1 + ClipService::RECENT_ARRIVAL_MS + 1000, None);
    assert!(
        too_late
            .iter()
            .all(|output| !matches!(output, ClipOutput::FileOffer(_)))
    );
}

#[test]
fn an_accepted_file_transfer_reports_progress_and_then_finishes_cleanly() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let payload = vec![0x4D; ClipService::FILE_PROMPT_THRESHOLD as usize + 1024];

    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "progress.bin".to_owned(),
            size: payload.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&payload);
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert!(b.arriving().is_none());
    let offered = b.awaiting_decision().expect("offer was not held");
    assert_eq!(offered.total, ClipService::FILE_PROMPT_THRESHOLD + 1024);
    assert!(
        u64::from(offered.estimated_seconds())
            >= offered.total / ClipService::MEASURED_BYTES_PER_SECOND
    );

    let id = offered.id;
    let accepted = b.accept_files(id);
    settle(
        &mut a,
        &mut b,
        Side::B,
        accepted,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.files.len(), 1);
    assert!(b.arriving().is_none());
}

#[test]
fn a_failed_send_does_not_discard_the_other_direction_file_question() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let payload = vec![0x5A; ClipService::FILE_PROMPT_THRESHOLD as usize + 1024];

    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "offered.bin".to_owned(),
            size: payload.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&payload);
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let held_id = b
        .awaiting_decision()
        .expect("the incoming file offer was not held")
        .id;
    let withdrawn_before = delivered_to_b.withdrawn_offers.len();

    let failed = b.local_copy_files(
        vec![FileEntry {
            name: "missing.bin".to_owned(),
            size: 8,
        }],
        |_| false,
    );
    settle(
        &mut a,
        &mut b,
        Side::B,
        failed,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(
        delivered_to_b
            .notes
            .iter()
            .any(|note| note.contains("could not be read"))
    );
    assert_eq!(b.awaiting_decision().map(|offer| offer.id), Some(held_id));
    assert_eq!(delivered_to_b.withdrawn_offers.len(), withdrawn_before);
}

#[test]
fn accepting_an_obsolete_offer_does_not_touch_the_newer_transfer() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let payload = vec![0x71; ClipService::FILE_PROMPT_THRESHOLD as usize + 1024];

    let first = a.local_copy_files(
        vec![FileEntry {
            name: "first.bin".to_owned(),
            size: payload.len() as u64,
        }],
        {
            let payload = payload.clone();
            move |out| {
                out.extend_from_slice(&payload);
                true
            }
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        first,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let old_id = b.awaiting_decision().expect("first offer was not held").id;

    let second = a.local_copy_files(
        vec![FileEntry {
            name: "later.bin".to_owned(),
            size: payload.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&payload);
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        second,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let newer_id = b.awaiting_decision().expect("newer offer was not held").id;
    assert_ne!(newer_id, old_id);
    assert!(b.accept_files(old_id).is_empty());
    assert_eq!(b.awaiting_decision().map(|offer| offer.id), Some(newer_id));

    let accepted = b.accept_files(newer_id);
    settle(
        &mut a,
        &mut b,
        Side::B,
        accepted,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.files.len(), 1);
    assert_eq!(delivered_to_b.files[0].files[0].name, "later.bin");
}

#[test]
fn a_copy_waiting_for_a_seal_survives_a_session_end() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_SEAL_OFFER, 1usize)];
    let outputs = a.local_copy(ClipKind::Text, b"wait for the next session");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    let ended = a.session_ended();
    assert!(
        ended
            .iter()
            .all(|output| !matches!(output, ClipOutput::Send { .. }))
    );
    let _ = a.tick(0, None);
    let retry = a.tick(ClipService::SWEEP_DELAY_MS, None);
    settle(
        &mut a,
        &mut b,
        Side::A,
        retry,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(
        delivered_to_b.bytes,
        vec![b"wait for the next session".to_vec()]
    );
}

#[test]
fn a_stale_seal_is_replaced_without_losing_the_new_copy() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let warm = a.local_copy(ClipKind::Text, b"first");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let _ = b.session_ended();

    let next = a.local_copy(ClipKind::Text, b"second across a forgotten seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        next,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(
        delivered_to_b.bytes.last().map(Vec::as_slice),
        Some(b"second across a forgotten seal".as_slice())
    );
    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("offering a fresh one"))
    );
}

#[test]
fn a_restarted_copy_side_gets_a_new_offer_namespace() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    for payload in [b"first".as_slice(), b"second".as_slice()] {
        let outputs = a.local_copy(ClipKind::Text, payload);
        settle(
            &mut a,
            &mut b,
            Side::A,
            outputs,
            &mut delivered_to_a,
            &mut delivered_to_b,
        );
    }
    assert_eq!(delivered_to_b.bytes.len(), 2);

    a = service(3);
    let outputs = a.local_copy(ClipKind::Text, b"after the restart");
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes.len(), 3);
    assert_eq!(
        delivered_to_b.bytes.last().map(Vec::as_slice),
        Some(b"after the restart".as_slice())
    );
}

#[test]
fn a_fresh_seal_abandons_an_incomplete_receive_without_publishing_part() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();

    let warm = a.local_copy(ClipKind::Text, b"warm");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let mut drops = [(DH_MSG_CLIP_CHUNK, usize::MAX)];
    let partial = a.local_copy(ClipKind::Text, &vec![b'x'; 5_000]);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        partial,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert_eq!(delivered_to_b.bytes.len(), 1);

    a = service(3);
    let after = a.local_copy(ClipKind::Text, b"after the restart");
    settle(
        &mut a,
        &mut b,
        Side::A,
        after,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes.len(), 2);
    assert_eq!(
        delivered_to_b.bytes.last().map(Vec::as_slice),
        Some(b"after the restart".as_slice())
    );
    assert!(
        delivered_to_b
            .notes
            .iter()
            .any(|note| note.contains("abandoned: the far helper started a fresh seal"))
    );
}

#[test]
fn a_conflicting_authenticated_offer_reports_a_protocol_error() {
    let mut service = service(101);
    let mut sender = Box::new(DhSealTx::default());
    let mut entropy = TestEntropy { counter: 0 };
    let entropy_interface = DhSealEntropy {
        ctx: (&mut entropy) as *mut TestEntropy as *mut c_void,
        draw: Some(test_entropy),
    };
    unsafe {
        core::dh_seal_tx_init((&mut *sender) as *mut DhSealTx as *mut c_void);
    }

    let mut exchange = [0u8; core::DH_SEAL_EXCHANGE_LEN];
    let mut exchange_len = 0;
    let rc = unsafe {
        core::dh_seal_offer(
            (&mut *sender) as *mut DhSealTx as *mut c_void,
            &entropy_interface,
            exchange.as_mut_ptr(),
            exchange.len(),
            &mut exchange_len,
        )
    };
    assert_eq!(rc, 0);
    let accepted = service.received(DH_MSG_SEAL_OFFER, &exchange[..exchange_len]);
    let acceptance = accepted
        .iter()
        .find_map(|output| match output {
            ClipOutput::Send { kind, body } if *kind == DH_MSG_SEAL_ACCEPT => Some(body),
            _ => None,
        })
        .expect("the service did not accept the test seal");
    assert_eq!(
        unsafe {
            core::dh_seal_tx_accepted(
                (&mut *sender) as *mut DhSealTx as *mut c_void,
                acceptance.as_ptr(),
                acceptance.len(),
            )
        },
        0
    );

    let mut aead_context = TestAeadContext { provider: TestAead };
    let aead = DhSealAead {
        ctx: (&mut aead_context) as *mut TestAeadContext as *mut c_void,
        seal: Some(test_aead_seal),
        open: Some(test_aead_open),
    };
    let mut body = [0u8; core::DH_FRAME_MAX_PAYLOAD];
    let mut body_len = 0;
    let mut offer = DhClipOffer {
        id: 9,
        kind: ClipKind::Text as u8,
        total: 1,
        meta: std::ptr::null(),
        meta_len: 0,
    };
    assert_eq!(
        unsafe {
            core::dh_seal_encode_offer(
                (&mut *sender) as *mut DhSealTx as *mut c_void,
                &aead,
                &offer,
                body.as_mut_ptr(),
                body.len(),
                &mut body_len,
            )
        },
        0
    );
    let _ = service.received(DH_MSG_CLIP_OFFER, &body[..body_len]);

    offer.total = 2;
    assert_eq!(
        unsafe {
            core::dh_seal_encode_offer(
                (&mut *sender) as *mut DhSealTx as *mut c_void,
                &aead,
                &offer,
                body.as_mut_ptr(),
                body.len(),
                &mut body_len,
            )
        },
        0
    );
    let outputs = service.received(DH_MSG_CLIP_OFFER, &body[..body_len]);
    assert!(
        outputs
            .iter()
            .any(|output| matches!(output, ClipOutput::ProtocolError(_)))
    );
}

#[test]
fn malformed_controls_and_unknown_clipboard_messages_are_refused() {
    let mut service = service(1);
    let malformed = [0x01, 0x02];

    for kind in [0x31, 0x33, 0x34, 0x35, 0x36, 0x3A] {
        let outputs = service.received(kind, &malformed);
        assert_eq!(outputs.len(), 1, "message 0x{kind:02x}: {outputs:?}");
        assert!(
            matches!(outputs[0], ClipOutput::Note(_)),
            "message 0x{kind:02x}: {outputs:?}"
        );
    }

    let unknown = service.received(0x3F, &[]);
    assert_eq!(unknown.len(), 1);
    assert!(matches!(unknown[0], ClipOutput::Note(_)));
}

#[test]
fn chunks_are_refused_before_the_seal_is_opened() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let outputs = a.local_copy(ClipKind::Text, &vec![b'z'; 4_000]);
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let chunk = delivered_to_a
        .frames
        .iter()
        .find(|(kind, _)| *kind == DH_MSG_CLIP_CHUNK)
        .expect("the transfer produced no sealed chunk")
        .1
        .clone();

    let mut refusing = service(3);
    let _ = refusing.policy_changed(DH_CLIP_MAY_SEND);
    assert!(refusing.received(DH_MSG_CLIP_CHUNK, &chunk).is_empty());

    let mut accepting = service(4);
    let outputs = accepting.received(DH_MSG_CLIP_CHUNK, &chunk);
    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            ClipOutput::Send { kind, .. } if *kind == 0x39
        )
    }));
}

#[test]
fn clipboard_direction_policy_is_independent_in_each_direction() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let _ = a.policy_changed(DH_CLIP_MAY_RECEIVE);
    let _ = b.policy_changed(DH_CLIP_MAY_SEND);

    let blocked = a.local_copy(ClipKind::Text, b"must not leave A");
    assert!(
        blocked
            .iter()
            .all(|output| !matches!(output, ClipOutput::Send { .. }))
    );
    assert!(blocked.iter().any(
        |output| matches!(output, ClipOutput::Note(note) if note.contains("clipboard sending turned off"))
    ));

    let reverse = b.local_copy(ClipKind::Text, b"B can still send");
    settle(
        &mut a,
        &mut b,
        Side::B,
        reverse,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_a.bytes, vec![b"B can still send".to_vec()]);
    assert!(delivered_to_b.bytes.is_empty());
}

#[test]
fn receiving_disabled_refuses_the_offer_before_opening_the_seal() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let _ = b.policy_changed(DH_CLIP_MAY_SEND);

    let outputs = a.local_copy(ClipKind::Text, b"must not be decrypted here");
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(delivered_to_b.bytes.is_empty());
    assert!(
        delivered_to_b
            .notes
            .iter()
            .any(|note| note.contains("clipboard receiving turned off"))
    );
    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("was abandoned"))
    );
}

#[test]
fn disabling_sending_mid_transfer_abandons_the_payload() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let warm = a.local_copy(ClipKind::Text, b"warm the seal");
    settle(
        &mut a,
        &mut b,
        Side::A,
        warm,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let long = vec![b'x'; 40_000];
    let mut outputs = a.local_copy(ClipKind::Text, &long);
    outputs.extend(a.policy_changed(DH_CLIP_MAY_RECEIVE));
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.bytes.len(), 1);
    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("sending was turned off"))
    );
}

#[test]
fn a_small_file_set_is_read_lazily_and_arrives_whole() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = b"file contents from the paste side".to_vec();
    let reads = Rc::new(Cell::new(0));
    let reads_in_provider = Rc::clone(&reads);
    let provider_bytes = bytes.clone();
    let files = vec![FileEntry {
        name: "report.txt".to_owned(),
        size: bytes.len() as u64,
    }];

    let outputs = a.local_copy_files(files.clone(), move |out| {
        reads_in_provider.set(reads_in_provider.get() + 1);
        out.extend_from_slice(&provider_bytes);
        true
    });
    assert_eq!(
        reads.get(),
        0,
        "copying a file set must not read file bytes before the paste side accepts"
    );

    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(reads.get(), 1);
    assert_eq!(delivered_to_b.files, vec![FileDelivery { files, bytes }]);
}

#[test]
fn several_files_keep_their_order_sizes_and_boundaries() {
    let mut a = service(1);
    let mut b = service(2);
    let files = vec![
        FileEntry {
            name: "a".to_owned(),
            size: 1_000,
        },
        FileEntry {
            name: "empty".to_owned(),
            size: 0,
        },
        FileEntry {
            name: "c".to_owned(),
            size: 2_000,
        },
    ];
    let mut bytes = vec![0x11; 1_000];
    bytes.extend_from_slice(&vec![0x33; 2_000]);
    let provider_bytes = bytes.clone();
    let outputs = a.local_copy_files(files.clone(), move |out| {
        out.extend_from_slice(&provider_bytes);
        true
    });
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(delivered_to_b.files, vec![FileDelivery { files, bytes }]);
}

#[test]
fn a_large_file_set_waits_for_arrival_and_explicit_acceptance_before_it_is_read() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x5a; 1024 * 1024 + 1024];
    let reads = Rc::new(Cell::new(0));
    let reads_in_provider = Rc::clone(&reads);
    let provider_bytes = bytes.clone();
    let files = vec![FileEntry {
        name: "large.bin".to_owned(),
        size: bytes.len() as u64,
    }];

    let outputs = a.local_copy_files(files.clone(), move |out| {
        reads_in_provider.set(reads_in_provider.get() + 1);
        out.extend_from_slice(&provider_bytes);
        true
    });
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(reads.get(), 0);
    assert!(delivered_to_b.file_offers.is_empty());

    let arrivals = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrivals,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(reads.get(), 0);
    assert_eq!(
        delivered_to_b.file_offers,
        vec![FileOffer {
            id: 1,
            total: bytes.len() as u64,
            files: files.clone(),
        }],
        "notes: {:?}",
        delivered_to_b.notes
    );

    let accepted = b.accept_files(1);
    settle(
        &mut a,
        &mut b,
        Side::B,
        accepted,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(reads.get(), 1);
    assert_eq!(delivered_to_b.files, vec![FileDelivery { files, bytes }]);
}

#[test]
fn declining_a_file_offer_reads_nothing_and_withdraws_the_question() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x41; 1024 * 1024 + 1];
    let reads = Rc::new(Cell::new(0));
    let reads_in_provider = Rc::clone(&reads);
    let provider_bytes = bytes.clone();
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "decline.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            reads_in_provider.set(reads_in_provider.get() + 1);
            out.extend_from_slice(&provider_bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    let arrivals = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrivals,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.file_offers.len(), 1);
    let id = delivered_to_b.file_offers[0].id;

    let declined = b.decline_files(id);
    settle(
        &mut a,
        &mut b,
        Side::B,
        declined,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(reads.get(), 0);
    assert_eq!(delivered_to_b.withdrawn_offers, vec![id]);
    assert!(delivered_to_b.files.is_empty());
    assert!(!a.awaiting_send());
}

#[test]
fn offer_retries_do_not_ask_again_after_the_user_answered() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x42; 1024 * 1024 + 1024];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "once.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let held_offer = delivered_to_a
        .frames
        .iter()
        .find(|(kind, _)| *kind == DH_MSG_CLIP_OFFER)
        .expect("no file offer crossed")
        .1
        .clone();

    let arrivals = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrivals,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.file_offers.len(), 1);
    let id = delivered_to_b.file_offers[0].id;
    let accepted = b.accept_files(id);
    settle(
        &mut a,
        &mut b,
        Side::B,
        accepted,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    for _ in 0..3 {
        let replay = b.received(DH_MSG_CLIP_OFFER, &held_offer);
        settle(
            &mut a,
            &mut b,
            Side::B,
            replay,
            &mut delivered_to_a,
            &mut delivered_to_b,
        );
    }

    assert_eq!(delivered_to_b.file_offers.len(), 1);
    assert_eq!(delivered_to_b.files.len(), 1);
}

#[test]
fn a_newer_copy_withdraws_a_held_file_question() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x43; 1024 * 1024 + 1];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "old.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let arrivals = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrivals,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let old_id = delivered_to_b.file_offers[0].id;
    assert!(b.awaiting_decision().is_some());

    let newer = a.local_copy(ClipKind::Text, b"something else entirely");
    settle(
        &mut a,
        &mut b,
        Side::A,
        newer,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(delivered_to_b.withdrawn_offers.contains(&old_id));
    assert!(b.awaiting_decision().is_none());
    assert_eq!(
        delivered_to_b.bytes.last().map(Vec::as_slice),
        Some(b"something else entirely".as_slice())
    );
}

#[test]
fn a_lost_delivery_receipt_is_probed_without_redelivery() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_CLIP_RECEIVED, 100usize)];
    let outputs = a.local_copy(ClipKind::Text, b"received once");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    assert!(a.awaiting_send());

    let armed = a.tick(0, None);
    settle(
        &mut a,
        &mut b,
        Side::A,
        armed,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let probe = a.tick(ClipService::SWEEP_DELAY_MS, None);
    settle(
        &mut a,
        &mut b,
        Side::A,
        probe,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(!a.awaiting_send());
    assert_eq!(delivered_to_b.bytes, vec![b"received once".to_vec()]);
}

#[test]
fn receipt_retention_is_bounded_across_clock_wrap() {
    let mut a = service(1);
    let mut b = service(2);
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    let mut drops = [(DH_MSG_CLIP_RECEIVED, 1000usize)];
    let outputs = a.local_copy(ClipKind::Text, b"receipt never arrives");
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    let late_request = [1, 0, 0, 0, 0, 0, 0, 0];
    for _ in 0..3 {
        let late = a.received(0x35, &late_request);
        settle_with_drops(
            &mut a,
            &mut b,
            Side::A,
            late,
            &mut delivered_to_a,
            &mut delivered_to_b,
            &mut drops,
        );
    }

    let start = u32::MAX - 10_000;
    let armed = a.tick(start, None);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        armed,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );
    for elapsed in (2_000..60_000).step_by(2_000) {
        let tick = a.tick(start.wrapping_add(elapsed), None);
        settle_with_drops(
            &mut a,
            &mut b,
            Side::A,
            tick,
            &mut delivered_to_a,
            &mut delivered_to_b,
            &mut drops,
        );
        assert!(a.awaiting_send(), "payload released before {elapsed} ms");
    }

    let expired = a.tick(start.wrapping_add(ClipService::RECEIPT_TIMEOUT_MS), None);
    settle_with_drops(
        &mut a,
        &mut b,
        Side::A,
        expired,
        &mut delivered_to_a,
        &mut delivered_to_b,
        &mut drops,
    );

    assert!(!a.awaiting_send());
    assert!(a.abort_send().is_empty());
    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("receipt was not confirmed"))
    );
    assert_eq!(
        delivered_to_b.bytes,
        vec![b"receipt never arrives".to_vec()]
    );
}

#[test]
fn a_file_provider_with_the_wrong_length_aborts_instead_of_truncating() {
    let mut a = service(1);
    let mut b = service(2);
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "changed.bin".to_owned(),
            size: 16,
        }],
        |out| {
            out.extend_from_slice(b"short");
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(delivered_to_b.files.is_empty());
    assert!(!a.awaiting_send());
    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("abandoned rather than sent short"))
    );
}

#[test]
fn unreadable_files_abort_the_whole_transfer() {
    let mut a = service(1);
    let mut b = service(2);
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "missing.bin".to_owned(),
            size: 8,
        }],
        |_| false,
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(delivered_to_b.files.is_empty());
    assert!(
        delivered_to_a
            .notes
            .iter()
            .any(|note| note.contains("could not be read"))
    );
    assert!(!a.awaiting_send());
}

#[test]
fn an_over_cap_file_offer_is_rejected_and_explained_only_on_arrival() {
    let mut a = service(1);
    let mut b = service(2);
    let reads = Rc::new(Cell::new(0));
    let reads_in_provider = Rc::clone(&reads);
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "too-large.bin".to_owned(),
            size: 3 * 1024 * 1024,
        }],
        move |out| {
            reads_in_provider.set(reads_in_provider.get() + 1);
            out.resize(3 * 1024 * 1024, 0);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert_eq!(reads.get(), 0);
    assert!(delivered_to_b.file_offers.is_empty());
    assert!(delivered_to_b.told_user.is_empty());
    assert!(!a.awaiting_send());

    let arrivals = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrivals,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.told_user.len(), 1);
    assert!(delivered_to_b.told_user[0].contains("larger than the 2 MB clipboard limit"));
    assert!(delivered_to_b.files.is_empty());

    let smaller = a.local_copy_files(
        vec![FileEntry {
            name: "small.bin".to_owned(),
            size: 8,
        }],
        |out| {
            out.extend_from_slice(b"12345678");
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        smaller,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let arrivals = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrivals,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.told_user.len(), 1);
    assert_eq!(delivered_to_b.files.len(), 1);
}

#[test]
fn the_board_size_cap_replaces_the_old_local_limit() {
    let mut a = service(1);
    let mut b = service(2);
    let _ = b.capacity_changed(1);
    let reads = Rc::new(Cell::new(0));
    let reads_in_provider = Rc::clone(&reads);
    let over_cap = a.local_copy_files(
        vec![FileEntry {
            name: "over.bin".to_owned(),
            size: 2 * 1024 * 1024,
        }],
        move |out| {
            reads_in_provider.set(reads_in_provider.get() + 1);
            out.resize(2 * 1024 * 1024, 0);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        over_cap,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(reads.get(), 0);
    assert!(delivered_to_b.files.is_empty());

    let within_cap = a.local_copy_files(
        vec![FileEntry {
            name: "small.txt".to_owned(),
            size: 4,
        }],
        |out| {
            out.extend_from_slice(b"safe");
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        within_cap,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.files.len(), 1);
    assert_eq!(delivered_to_b.files[0].bytes, b"safe");
}

#[test]
fn ending_the_session_withdraws_a_held_file_question() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x44; 1024 * 1024 + 1];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "held.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries {
        auto_user_arrival: true,
        ..Deliveries::default()
    };
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let id = delivered_to_b.file_offers[0].id;
    assert!(b.awaiting_decision().is_some());

    let ended = b.session_ended();
    settle(
        &mut a,
        &mut b,
        Side::B,
        ended,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(delivered_to_b.withdrawn_offers.contains(&id));
    assert!(b.awaiting_decision().is_none());
}

#[test]
fn disabling_receiving_withdraws_a_held_file_question() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x45; 1024 * 1024 + 1];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "held.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries {
        auto_user_arrival: true,
        ..Deliveries::default()
    };
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let id = delivered_to_b.file_offers[0].id;

    let disabled = b.policy_changed(DH_CLIP_MAY_SEND);
    settle(
        &mut a,
        &mut b,
        Side::B,
        disabled,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(delivered_to_b.withdrawn_offers.contains(&id));
    assert!(b.awaiting_decision().is_none());
    assert!(!a.awaiting_send());
}

#[test]
fn copy_side_cancellation_withdraws_the_paste_side_question() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x46; 1024 * 1024 + 1];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "held.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries {
        auto_user_arrival: true,
        ..Deliveries::default()
    };
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let id = delivered_to_b.file_offers[0].id;

    let cancelled = a.abort_send();
    settle(
        &mut a,
        &mut b,
        Side::A,
        cancelled,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    assert!(delivered_to_b.withdrawn_offers.contains(&id));
    assert!(b.awaiting_decision().is_none());
    assert!(b.accept_files(id).is_empty());
}

#[test]
fn quiet_time_before_arrival_does_not_count_against_the_answer_window() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x47; 1024 * 1024 + 1];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "held.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );

    for now in [0, ClipService::HOLD_TIMEOUT_MS * 2] {
        let idle = b.tick(now, None);
        settle(
            &mut a,
            &mut b,
            Side::B,
            idle,
            &mut delivered_to_a,
            &mut delivered_to_b,
        );
    }
    assert!(delivered_to_b.file_offers.is_empty());
    assert!(b.awaiting_decision().is_some());

    let arrived = ClipService::HOLD_TIMEOUT_MS * 2 + 1;
    let arrival = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrival,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.file_offers.len(), 1);

    let armed = b.tick(arrived, None);
    settle(
        &mut a,
        &mut b,
        Side::B,
        armed,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let early = b.tick(arrived + ClipService::HOLD_TIMEOUT_MS - 1, None);
    settle(
        &mut a,
        &mut b,
        Side::B,
        early,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert!(b.awaiting_decision().is_some());

    let expired = b.tick(arrived + ClipService::HOLD_TIMEOUT_MS, None);
    settle(
        &mut a,
        &mut b,
        Side::B,
        expired,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert!(b.awaiting_decision().is_none());
}

#[test]
fn a_late_older_offer_cannot_withdraw_the_newer_question() {
    let mut a = service(1);
    let mut b = service(2);
    let size = 1024 * 1024 + 1usize;
    let first_bytes = vec![0x48; size];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "first.bin".to_owned(),
            size: size as u64,
        }],
        move |out| {
            out.extend_from_slice(&first_bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries {
        auto_user_arrival: true,
        ..Deliveries::default()
    };
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let first_offer = delivered_to_a
        .frames
        .iter()
        .find(|(kind, _)| *kind == DH_MSG_CLIP_OFFER)
        .expect("no first offer crossed")
        .1
        .clone();

    let second_bytes = vec![0x49; size];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "later.bin".to_owned(),
            size: size as u64,
        }],
        move |out| {
            out.extend_from_slice(&second_bytes);
            true
        },
    );
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let newer_id = b.awaiting_decision().expect("newer offer was not held").id;
    assert_eq!(delivered_to_b.file_offers.len(), 2);

    let replay = b.received(DH_MSG_CLIP_OFFER, &first_offer);
    settle(
        &mut a,
        &mut b,
        Side::B,
        replay,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(b.awaiting_decision().map(|offer| offer.id), Some(newer_id));
    assert!(!delivered_to_b.withdrawn_offers.contains(&newer_id));

    let accepted = b.accept_files(newer_id);
    settle(
        &mut a,
        &mut b,
        Side::B,
        accepted,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert_eq!(delivered_to_b.files.len(), 1);
    assert_eq!(delivered_to_b.files[0].files[0].name, "later.bin");
}

#[test]
fn an_unanswered_file_question_is_declined_after_its_hold_timeout() {
    let mut a = service(1);
    let mut b = service(2);
    let bytes = vec![0x33; 1024 * 1024 + 1];
    let outputs = a.local_copy_files(
        vec![FileEntry {
            name: "held.bin".to_owned(),
            size: bytes.len() as u64,
        }],
        move |out| {
            out.extend_from_slice(&bytes);
            true
        },
    );
    let mut delivered_to_a = Deliveries::default();
    let mut delivered_to_b = Deliveries::default();
    settle(
        &mut a,
        &mut b,
        Side::A,
        outputs,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let arrivals = b.user_is_here();
    settle(
        &mut a,
        &mut b,
        Side::B,
        arrivals,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    let id = delivered_to_b.file_offers[0].id;

    let armed = b.tick(1_000, None);
    settle(
        &mut a,
        &mut b,
        Side::B,
        armed,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert!(b.awaiting_decision().is_some());

    let early = b.tick(1_000 + ClipService::HOLD_TIMEOUT_MS - 1, None);
    settle(
        &mut a,
        &mut b,
        Side::B,
        early,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert!(b.awaiting_decision().is_some());

    let expired = b.tick(1_000 + ClipService::HOLD_TIMEOUT_MS, None);
    settle(
        &mut a,
        &mut b,
        Side::B,
        expired,
        &mut delivered_to_a,
        &mut delivered_to_b,
    );
    assert!(b.awaiting_decision().is_none());
    assert!(delivered_to_b.withdrawn_offers.contains(&id));
    assert!(delivered_to_b.files.is_empty());
    assert!(!a.awaiting_send());
}

fn service(seed: u8) -> ClipService {
    let mut counter = 0u8;
    ClipService::new(
        Box::new(TestAead),
        move |out| {
            counter = counter.wrapping_add(1);
            for (index, byte) in out.iter_mut().enumerate() {
                *byte = (index as u8)
                    .wrapping_mul(31)
                    .wrapping_add(seed.wrapping_mul(7))
                    .wrapping_add(counter);
            }
        },
        2 * 1024 * 1024,
    )
}

fn settle(
    a: &mut ClipService,
    b: &mut ClipService,
    origin: Side,
    outputs: Vec<ClipOutput>,
    delivered_to_a: &mut Deliveries,
    delivered_to_b: &mut Deliveries,
) {
    settle_with_drops(
        a,
        b,
        origin,
        outputs,
        delivered_to_a,
        delivered_to_b,
        &mut [],
    );
}

fn settle_with_drops(
    a: &mut ClipService,
    b: &mut ClipService,
    origin: Side,
    outputs: Vec<ClipOutput>,
    delivered_to_a: &mut Deliveries,
    delivered_to_b: &mut Deliveries,
    drops: &mut [(u8, usize)],
) {
    let mut queue: VecDeque<(Side, ClipOutput)> =
        outputs.into_iter().map(|item| (origin, item)).collect();
    let mut rounds = 0;
    while let Some((side, output)) = queue.pop_front() {
        rounds += 1;
        assert!(rounds < 100_000, "helpers did not settle");
        match output {
            ClipOutput::Send { kind, body } => {
                match side {
                    Side::A => delivered_to_a.frames.push((kind, body.clone())),
                    Side::B => delivered_to_b.frames.push((kind, body.clone())),
                }
                let (near, far) = match side {
                    Side::A => (&mut *a, &mut *b),
                    Side::B => (&mut *b, &mut *a),
                };
                for item in near.pump() {
                    queue.push_back((side, item));
                }
                if let Some((_, remaining)) = drops
                    .iter_mut()
                    .find(|(drop_kind, remaining)| *drop_kind == kind && *remaining > 0)
                {
                    *remaining -= 1;
                    continue;
                }
                let far_side = match side {
                    Side::A => Side::B,
                    Side::B => Side::A,
                };
                let arrival = match far_side {
                    Side::A => delivered_to_a.auto_user_arrival,
                    Side::B => delivered_to_b.auto_user_arrival,
                };
                for item in far.received(kind, &body) {
                    queue.push_back((far_side, item));
                }
                if arrival {
                    for item in far.user_is_here() {
                        queue.push_back((far_side, item));
                    }
                }
            }
            ClipOutput::Deliver { kind, bytes } => match side {
                Side::A => {
                    delivered_to_a.kinds.push(kind);
                    delivered_to_a.bytes.push(bytes);
                }
                Side::B => {
                    delivered_to_b.kinds.push(kind);
                    delivered_to_b.bytes.push(bytes);
                }
            },
            ClipOutput::DeliverFiles(delivery) => match side {
                Side::A => delivered_to_a.files.push(delivery),
                Side::B => delivered_to_b.files.push(delivery),
            },
            ClipOutput::FileOffer(offer) => match side {
                Side::A => {
                    delivered_to_a.file_offers.push(offer.clone());
                    if let Some(accept) = delivered_to_a.auto_file_decision {
                        for item in if accept {
                            a.accept_files(offer.id)
                        } else {
                            a.decline_files(offer.id)
                        } {
                            queue.push_back((Side::A, item));
                        }
                    }
                }
                Side::B => {
                    delivered_to_b.file_offers.push(offer.clone());
                    if let Some(accept) = delivered_to_b.auto_file_decision {
                        for item in if accept {
                            b.accept_files(offer.id)
                        } else {
                            b.decline_files(offer.id)
                        } {
                            queue.push_back((Side::B, item));
                        }
                    }
                }
            },
            ClipOutput::FileOfferWithdrawn { transfer_id } => match side {
                Side::A => delivered_to_a.withdrawn_offers.push(transfer_id),
                Side::B => delivered_to_b.withdrawn_offers.push(transfer_id),
            },
            ClipOutput::Note(note) => match side {
                Side::A => delivered_to_a.notes.push(note),
                Side::B => delivered_to_b.notes.push(note),
            },
            ClipOutput::LazyImage { transfer_id, total } => {
                match side {
                    Side::A => delivered_to_a.lazy_images.push((transfer_id, total)),
                    Side::B => delivered_to_b.lazy_images.push((transfer_id, total)),
                }
                let manual = match side {
                    Side::A => delivered_to_a.manual_lazy_requests,
                    Side::B => delivered_to_b.manual_lazy_requests,
                };
                if manual {
                    continue;
                }
                let near = match side {
                    Side::A => &mut *a,
                    Side::B => &mut *b,
                };
                for item in near.request_lazy_image(transfer_id) {
                    queue.push_back((side, item));
                }
            }
            ClipOutput::CancelLazyImage { .. } => {}
            ClipOutput::TellUser(message) => match side {
                Side::A => delivered_to_a.told_user.push(message),
                Side::B => delivered_to_b.told_user.push(message),
            },
            ClipOutput::ProtocolError(message) => match side {
                Side::A => delivered_to_a.protocol_errors.push(message),
                Side::B => delivered_to_b.protocol_errors.push(message),
            },
        }
    }
}
