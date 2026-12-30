// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Exhaustive mapping from shared session/clipboard outputs to platform effects.

use crate::bundle::{PART_PNG, PART_TEXT, unpack};
use crate::clip::{ClipKind, ClipOutput, FileDelivery, FileOffer};
use crate::core::{self, DH_MSG_PEER_HELPER};
use crate::session::SessionOutput;
use crate::words;

pub trait HelperEffects {
    fn store_board_key(&mut self, key: &[u8]) -> bool;
    fn acquire_channels(&mut self);
    fn release_channels(&mut self);
    fn send(&mut self, frame: &[u8]) -> bool;
    fn build_frame(&mut self, kind: u8, body: &[u8]) -> Option<Vec<u8>>;
    fn note_sent(&mut self);
    fn note_send_refused(&mut self);
    fn show_state(&mut self, state: u8);
    fn deliver_text(&mut self, utf8: &[u8]);
    fn deliver_image(&mut self, png: &[u8]);
    fn deliver_bundle(&mut self, utf8: &[u8], png: &[u8]);
    fn lazy_image(&mut self, id: u32, total: u64);
    fn cancel_lazy_image(&mut self, id: u32);
    fn ask_about_files(&mut self, offer: &FileOffer);
    fn tell_user(&mut self, message: &str);
    fn tell_news(&mut self, message: &str);
    fn show_peer(&mut self, connected: bool);
    fn withdraw_file_question(&mut self, id: u32);
    fn deliver_files(&mut self, delivery: FileDelivery);
    fn schedule_retry(&mut self, after_ms: u32);
    fn clip_policy_changed(&mut self, flags: u8, cap_mb: u8) -> Vec<ClipOutput>;
    fn log(&mut self, message: &str);
}

pub struct OutputDispatch<'a, E: HelperEffects> {
    effects: &'a mut E,
}

impl<'a, E: HelperEffects> OutputDispatch<'a, E> {
    pub fn new(effects: &'a mut E) -> Self {
        Self { effects }
    }

    pub fn effects(&self) -> &E {
        self.effects
    }

    pub fn effects_mut(&mut self) -> &mut E {
        self.effects
    }

    pub fn apply(&mut self, output: &SessionOutput) {
        match output {
            SessionOutput::StoreBoardKey(key) => {
                if !self.effects.store_board_key(key) {
                    self.effects.log(
                        "paired, but the board key could not be stored \u{2014} pairing will not survive a restart",
                    );
                }
                self.effects.tell_news("Paired");
            }
            SessionOutput::OpenChannels => self.effects.acquire_channels(),
            SessionOutput::CloseChannels => self.effects.release_channels(),
            SessionOutput::Send(frame) => {
                self.send_frame(frame, "a session frame");
            }
            SessionOutput::State(state) => {
                if !words::state_is_known(*state) {
                    self.effects.log(&format!(
                        "the core reported state {state}, which this helper has no words for"
                    ));
                }
                let message = words::state_message(*state);
                self.effects.log(&format!(
                    "state: {}",
                    if message.is_empty() {
                        "(nothing to report)"
                    } else {
                        message
                    }
                ));
                self.effects.show_state(*state);
            }
            SessionOutput::Retry(after_ms) => self.effects.schedule_retry(*after_ms),
            SessionOutput::Note { code, a, b } => {
                let line = words::note_line(*code, *a, *b, "");
                self.effects.log(&line);
            }
            SessionOutput::ClipPolicy { flags, cap_mb } => {
                let outputs = self.effects.clip_policy_changed(*flags, *cap_mb);
                self.emit_batch(&outputs);
            }
            SessionOutput::Unknown(message) => self.effects.log(message),
        }
    }

    pub fn apply_batch(&mut self, outputs: &[SessionOutput]) {
        for output in outputs {
            self.apply(output);
        }
    }

    pub fn emit(&mut self, output: &ClipOutput) {
        self.emit_ref(output);
    }

    pub fn emit_owned(&mut self, output: ClipOutput) {
        if let ClipOutput::DeliverFiles(delivery) = output {
            self.effects.deliver_files(delivery);
        } else {
            self.emit_ref(&output);
        }
    }

    fn emit_ref(&mut self, output: &ClipOutput) {
        match output {
            ClipOutput::Send { kind, body } => {
                self.send_payload(
                    *kind,
                    body,
                    "a clipboard frame",
                    &format!(" of type {kind}"),
                );
            }
            ClipOutput::Deliver { kind, bytes } => match kind {
                ClipKind::Text => self.effects.deliver_text(bytes),
                ClipKind::Png => self.effects.deliver_image(bytes),
                ClipKind::Bundle => self.deliver_bundle(bytes),
                ClipKind::Files => self.effects.log(&format!(
                    "a payload of kind {} arrived, which this helper does not write",
                    *kind as u8
                )),
            },
            ClipOutput::LazyImage { transfer_id, total } => {
                self.effects.lazy_image(*transfer_id, *total);
            }
            ClipOutput::CancelLazyImage { transfer_id } => {
                self.effects.cancel_lazy_image(*transfer_id);
            }
            ClipOutput::FileOffer(offer) => self.effects.ask_about_files(offer),
            ClipOutput::FileOfferWithdrawn { transfer_id } => {
                self.effects.withdraw_file_question(*transfer_id);
            }
            ClipOutput::DeliverFiles(delivery) => self.effects.deliver_files(delivery.clone()),
            ClipOutput::Note(note) => self.effects.log(note),
            ClipOutput::TellUser(note) => {
                self.effects.log(note);
                self.effects.tell_user(note);
            }
            ClipOutput::ProtocolError(note) => {
                self.effects.log(&format!(
                    "clipboard protocol error: {note}; dropping the connection"
                ));
                self.effects.release_channels();
            }
        }
    }

    pub fn emit_batch(&mut self, outputs: &[ClipOutput]) {
        for output in outputs {
            self.emit(output);
        }
    }

    pub fn send_payload(
        &mut self,
        kind: u8,
        body: &[u8],
        name: &str,
        refusal_suffix: &str,
    ) -> bool {
        let Some(frame) = self.effects.build_frame(kind, body) else {
            self.effects
                .log(&format!("{name} could not be built; there is no session"));
            return false;
        };
        self.send_frame(&frame, &format!("{name}{refusal_suffix}"))
    }

    pub fn peer_status(&mut self, kind: u8, body: &[u8]) -> bool {
        if kind != DH_MSG_PEER_HELPER {
            return false;
        }
        if body.len() != 1 {
            self.effects.log(&format!(
                "a PEER_HELPER of {} bytes, not 1, was ignored",
                body.len()
            ));
            return true;
        }
        let connected = body[0] != 0;
        self.effects.log(if connected {
            "other computer connected"
        } else {
            "other computer not connected"
        });
        self.effects.show_peer(connected);
        true
    }

    fn send_frame(&mut self, frame: &[u8], name: &str) -> bool {
        if self.effects.send(frame) {
            self.effects.note_sent();
            true
        } else {
            self.effects.note_send_refused();
            self.effects.log(&format!(
                "{name} was not taken by the transport and is lost"
            ));
            false
        }
    }

    fn deliver_bundle(&mut self, payload: &[u8]) {
        let Some(bundle) = unpack(payload) else {
            self.effects
                .log("a bundle arrived that could not be unpacked; nothing was written");
            return;
        };

        let mut text = None;
        let mut png = None;
        for part in bundle {
            match part.kind {
                PART_TEXT if !part.bytes.is_empty() && text.is_none() => text = Some(part.bytes),
                PART_PNG if !part.bytes.is_empty() && png.is_none() => png = Some(part.bytes),
                _ => {}
            }
        }
        match (text, png) {
            (Some(text), Some(png)) => self.effects.deliver_bundle(&text, &png),
            (Some(text), None) => self.effects.deliver_text(&text),
            (None, png) => self
                .effects
                .deliver_image(png.as_deref().unwrap_or_default()),
        }
    }
}

const _: () = assert!(core::DH_HELPER_STATE_COUNT == 10);
