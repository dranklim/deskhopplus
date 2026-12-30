// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::clip::FileEntry;
use deskhop_helper::clip::{ClipKind, ClipOutput, FileDelivery, FileOffer};
use deskhop_helper::core::{DH_MSG_PEER_HELPER, DH_MSG_PLACE};
use deskhop_helper::output_dispatch::{HelperEffects, OutputDispatch};
use deskhop_helper::session::SessionOutput;

#[derive(Default)]
struct Recorder {
    effects: Vec<String>,
    frame_builds: bool,
    transport_takes: bool,
    store_succeeds: bool,
    policy_reply: Vec<ClipOutput>,
}

impl HelperEffects for Recorder {
    fn store_board_key(&mut self, key: &[u8]) -> bool {
        self.effects.push(format!("store_board_key({})", key.len()));
        self.store_succeeds
    }

    fn acquire_channels(&mut self) {
        self.effects.push("acquire".to_owned());
    }

    fn release_channels(&mut self) {
        self.effects.push("release".to_owned());
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        self.effects.push(format!("send({})", frame.len()));
        self.transport_takes
    }

    fn build_frame(&mut self, kind: u8, body: &[u8]) -> Option<Vec<u8>> {
        self.effects.push(format!("build({kind},{})", body.len()));
        self.frame_builds.then(|| vec![0xAB; body.len() + 4])
    }

    fn note_sent(&mut self) {
        self.effects.push("note_sent".to_owned());
    }

    fn note_send_refused(&mut self) {
        self.effects.push("note_send_refused".to_owned());
    }

    fn show_state(&mut self, state: u8) {
        self.effects.push(format!("show_state({state})"));
    }

    fn deliver_text(&mut self, utf8: &[u8]) {
        self.effects
            .push(format!("deliver_text({})", String::from_utf8_lossy(utf8)));
    }

    fn deliver_image(&mut self, png: &[u8]) {
        self.effects.push(format!("deliver_image({})", png.len()));
    }

    fn deliver_bundle(&mut self, utf8: &[u8], png: &[u8]) {
        self.effects
            .push(format!("deliver_bundle({},{})", utf8.len(), png.len()));
    }

    fn lazy_image(&mut self, id: u32, total: u64) {
        self.effects.push(format!("lazy_image({id},{total})"));
    }

    fn cancel_lazy_image(&mut self, id: u32) {
        self.effects.push(format!("cancel_lazy_image({id})"));
    }

    fn ask_about_files(&mut self, offer: &FileOffer) {
        self.effects.push(format!(
            "ask_about_files({},{},{})",
            offer.id,
            offer.files.len(),
            offer.total
        ));
    }

    fn tell_user(&mut self, message: &str) {
        self.effects.push(format!("tell_user: {message}"));
    }

    fn tell_news(&mut self, message: &str) {
        self.effects.push(format!("tell_news: {message}"));
    }

    fn show_peer(&mut self, connected: bool) {
        self.effects.push(format!("show_peer: {connected}"));
    }

    fn withdraw_file_question(&mut self, id: u32) {
        self.effects.push(format!("withdraw_file_question({id})"));
    }

    fn deliver_files(&mut self, delivery: &FileDelivery) {
        self.effects.push(format!(
            "deliver_files({},{})",
            delivery.files.len(),
            delivery.bytes.len()
        ));
    }

    fn schedule_retry(&mut self, after_ms: u32) {
        self.effects.push(format!("retry({after_ms})"));
    }

    fn clip_policy_changed(&mut self, flags: u8, cap_mb: u8) -> Vec<ClipOutput> {
        self.effects.push(format!("clip_policy({flags},{cap_mb})"));
        self.policy_reply.clone()
    }

    fn log(&mut self, message: &str) {
        self.effects.push(format!("log: {message}"));
    }
}

#[test]
fn clipboard_frames_are_built_and_only_accepted_sends_charge_liveness() {
    let mut recorder = Recorder {
        frame_builds: true,
        transport_takes: true,
        ..Recorder::default()
    };
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Send {
        kind: 64,
        body: vec![0x33; 16],
    });
    assert_eq!(recorder.effects, ["build(64,16)", "send(20)", "note_sent"]);

    recorder.effects.clear();
    recorder.transport_takes = false;
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Send {
        kind: 64,
        body: vec![0x33; 16],
    });
    assert_eq!(
        recorder.effects,
        [
            "build(64,16)",
            "send(20)",
            "note_send_refused",
            "log: a clipboard frame of type 64 was not taken by the transport and is lost"
        ]
    );

    recorder.effects.clear();
    recorder.frame_builds = false;
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Send {
        kind: 64,
        body: vec![0x33; 16],
    });
    assert_eq!(
        recorder.effects,
        [
            "build(64,16)",
            "log: a clipboard frame could not be built; there is no session"
        ]
    );
}

#[test]
fn a_bundle_is_unpacked_and_written_once_or_uses_the_only_usable_part() {
    let mut recorder = Recorder::default();
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Deliver {
        kind: ClipKind::Bundle,
        bytes: vec![
            0, 2, 0, 0, 0, b'h', b'i', 1, 4, 0, 0, 0, 0x89, b'P', b'N', b'G',
        ],
    });
    assert_eq!(recorder.effects, ["deliver_bundle(2,4)"]);

    recorder.effects.clear();
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Deliver {
        kind: ClipKind::Bundle,
        bytes: vec![7, 3, 0, 0, 0, b'r', b't', b'f', 0, 2, 0, 0, 0, b'h', b'i'],
    });
    assert_eq!(recorder.effects, ["deliver_text(hi)"]);

    recorder.effects.clear();
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Deliver {
        kind: ClipKind::Bundle,
        bytes: vec![1, 4, 0, 0, 0, 0x89, b'P', b'N', b'G'],
    });
    assert_eq!(recorder.effects, ["deliver_image(4)"]);

    recorder.effects.clear();
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Deliver {
        kind: ClipKind::Bundle,
        bytes: vec![0, 9, 0, 0, 0, b'h', b'i'],
    });
    assert_eq!(
        recorder.effects,
        ["log: a bundle arrived that could not be unpacked; nothing was written"]
    );

    recorder.effects.clear();
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Deliver {
        kind: ClipKind::Bundle,
        bytes: vec![
            0, 0, 0, 0, 0, 0, 2, 0, 0, 0, b'h', b'i', 1, 0, 0, 0, 0, 1, 4, 0, 0, 0, 0x89, b'P',
            b'N', b'G',
        ],
    });
    assert_eq!(recorder.effects, ["deliver_bundle(2,4)"]);

    recorder.effects.clear();
    OutputDispatch::new(&mut recorder).emit(&ClipOutput::Deliver {
        kind: ClipKind::Bundle,
        bytes: vec![0, 0, 0, 0, 0, 1, 4, 0, 0, 0, 0x89, b'P', b'N', b'G'],
    });
    assert_eq!(recorder.effects, ["deliver_image(4)"]);
}

#[test]
fn session_outputs_reach_their_effects_and_policy_replies_are_not_dropped() {
    let mut recorder = Recorder {
        store_succeeds: false,
        policy_reply: vec![ClipOutput::Note(
            "the far end may no longer receive".to_owned(),
        )],
        ..Recorder::default()
    };

    OutputDispatch::new(&mut recorder).apply_batch(&[
        SessionOutput::StoreBoardKey(vec![0x11; 64]),
        SessionOutput::OpenChannels,
        SessionOutput::State(5),
        SessionOutput::State(200),
        SessionOutput::Retry(4000),
        SessionOutput::ClipPolicy {
            flags: 1,
            cap_mb: 32,
        },
        SessionOutput::CloseChannels,
    ]);

    assert_eq!(
        recorder.effects,
        [
            "store_board_key(64)",
            "log: paired, but the board key could not be stored \u{2014} pairing will not survive a restart",
            "tell_news: Paired",
            "acquire",
            "log: state: Device not connected",
            "show_state(5)",
            "log: the core reported state 200, which this helper has no words for",
            "log: state: (nothing to report)",
            "show_state(200)",
            "retry(4000)",
            "clip_policy(1,32)",
            "log: the far end may no longer receive",
            "release",
        ]
    );
}

#[test]
fn a_stored_board_key_is_announced_without_the_storage_warning() {
    let mut recorder = Recorder {
        store_succeeds: true,
        ..Recorder::default()
    };

    OutputDispatch::new(&mut recorder).apply(&SessionOutput::StoreBoardKey(vec![0x11; 64]));

    assert_eq!(
        recorder.effects,
        ["store_board_key(64)", "tell_news: Paired"]
    );
}

#[test]
fn file_peer_and_protocol_outputs_reach_or_tear_down_the_platform() {
    let mut recorder = Recorder {
        frame_builds: true,
        transport_takes: true,
        ..Recorder::default()
    };
    let offer = FileOffer {
        id: 9,
        total: 307_200,
        files: vec![
            FileEntry {
                name: "a.txt".to_owned(),
                size: 204_800,
            },
            FileEntry {
                name: "b.txt".to_owned(),
                size: 102_400,
            },
        ],
    };
    let delivery = FileDelivery {
        files: vec![FileEntry {
            name: "a.txt".to_owned(),
            size: 3,
        }],
        bytes: vec![1, 2, 3],
    };

    OutputDispatch::new(&mut recorder).emit_batch(&[
        ClipOutput::LazyImage {
            transfer_id: 7,
            total: 2_000_000,
        },
        ClipOutput::CancelLazyImage { transfer_id: 7 },
        ClipOutput::FileOffer(offer),
        ClipOutput::FileOfferWithdrawn { transfer_id: 9 },
        ClipOutput::DeliverFiles(delivery),
        ClipOutput::TellUser("answer the file question".to_owned()),
        ClipOutput::Deliver {
            kind: ClipKind::Files,
            bytes: vec![0x44; 8],
        },
    ]);

    assert_eq!(
        recorder.effects,
        [
            "lazy_image(7,2000000)",
            "cancel_lazy_image(7)",
            "ask_about_files(9,2,307200)",
            "withdraw_file_question(9)",
            "deliver_files(1,3)",
            "log: answer the file question",
            "tell_user: answer the file question",
            "log: a payload of kind 2 arrived, which this helper does not write",
        ]
    );

    recorder.effects.clear();
    let mut dispatch = OutputDispatch::new(&mut recorder);
    assert!(dispatch.peer_status(DH_MSG_PEER_HELPER, &[1]));
    assert!(dispatch.peer_status(DH_MSG_PEER_HELPER, &[0]));
    assert!(dispatch.peer_status(DH_MSG_PEER_HELPER, &[]));
    assert!(!dispatch.peer_status(DH_MSG_PLACE, &[1]));
    dispatch.emit(&ClipOutput::ProtocolError(
        "a second helper claims this seal".to_owned(),
    ));
    assert_eq!(
        recorder.effects,
        [
            "log: other computer connected",
            "show_peer: true",
            "log: other computer not connected",
            "show_peer: false",
            "log: a PEER_HELPER of 0 bytes, not 1, was ignored",
            "log: clipboard protocol error: a second helper claims this seal; dropping the connection",
            "release",
        ]
    );
}

#[test]
fn dispatch_accessors_and_text_image_bundle_edges_are_observable() {
    let mut recorder = Recorder::default();
    {
        let mut dispatch = OutputDispatch::new(&mut recorder);
        assert!(dispatch.effects().effects.is_empty());
        dispatch.effects_mut().effects.push("direct".to_owned());
        dispatch.apply(&SessionOutput::Unknown("unmapped output".to_owned()));
        dispatch.emit(&ClipOutput::Deliver {
            kind: ClipKind::Text,
            bytes: b"hello".to_vec(),
        });
        dispatch.emit(&ClipOutput::Deliver {
            kind: ClipKind::Png,
            bytes: vec![1, 2, 3],
        });
        dispatch.emit(&ClipOutput::Deliver {
            kind: ClipKind::Bundle,
            bytes: vec![0, 1, 0, 0, 0, b'x', 0, 1, 0, 0, 0, b'y'],
        });
        dispatch.emit(&ClipOutput::Deliver {
            kind: ClipKind::Bundle,
            bytes: vec![1, 2, 0, 0, 0, 1, 2],
        });
    }
    assert_eq!(
        recorder.effects,
        [
            "direct",
            "log: unmapped output",
            "deliver_text(hello)",
            "deliver_image(3)",
            "deliver_text(x)",
            "deliver_image(2)"
        ]
    );
}
