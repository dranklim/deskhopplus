// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Cursor placement and position readback over the shared placement core.

use crate::core::{
    self, DH_MSG_PLACE, DH_MSG_PLACE_REFUSED, DH_MSG_POS_QUERY, DH_MSG_POS_RESPONSE,
    DH_PLACE_REFUSED_BODY_SIZE, DH_PLACE_REFUSED_HIGHER_INTEGRITY, DH_PLACE_REFUSED_NOT_MOVED,
    DH_PLACE_REFUSED_SECURE_DESKTOP, DH_PLACE_REFUSED_UNKNOWN_MONITOR, DH_POS_QUERY_BODY_SIZE,
    DH_POSITION_BODY_SIZE, DhDisplayRect, DhPlace, DhPlacePoint, DhPlaceRefusal, DhPosition,
};

pub trait CursorPlatform {
    fn secure_desktop_active(&mut self) -> bool;
    fn foreground_is_higher_integrity(&mut self, detail: &mut String) -> bool;
    fn set_cursor_and_verify(&mut self, x: i32, y: i32, failure_detail: &mut String) -> bool;
    fn display_snapshot(
        &mut self,
        rects: &mut Vec<DhDisplayRect>,
        primary_index: &mut usize,
    ) -> bool;
    fn cursor_position(&mut self) -> Option<(i32, i32)>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CursorOutput {
    Log(String),
    Respond { kind: u8, body: Vec<u8> },
}

pub struct CursorPlacement {
    platform: Box<dyn CursorPlatform>,
    last_chain_direction: Option<u8>,
}

impl CursorPlacement {
    pub fn new(platform: Box<dyn CursorPlatform>) -> Self {
        Self {
            platform,
            last_chain_direction: None,
        }
    }

    /// Returns `None` when this is not a placement request. Every owned
    /// message, including a malformed one, is consumed and reported.
    pub fn received(&mut self, message_type: u8, body: &[u8]) -> Option<Vec<CursorOutput>> {
        self.received_with(
            message_type,
            body,
            encode_position_core,
            encode_place_refusal_core,
        )
    }

    fn received_with(
        &mut self,
        message_type: u8,
        body: &[u8],
        position_encoder: fn(*const DhPosition, *mut u8, usize) -> bool,
        encode_refusal: fn(*const DhPlaceRefusal, *mut u8, usize) -> bool,
    ) -> Option<Vec<CursorOutput>> {
        if message_type == DH_MSG_POS_QUERY {
            if body.len() != DH_POS_QUERY_BODY_SIZE {
                return Some(vec![CursorOutput::Log(
                    "ignored a malformed cursor position query".to_owned(),
                )]);
            }
            let query_id = body[0];
            let mut outputs = vec![CursorOutput::Log(format!(
                "cursor query id={query_id} received"
            ))];
            if let Some((body, position, resolved)) =
                self.position_body_with(query_id, position_encoder)
            {
                outputs.push(CursorOutput::Log(format!(
                    "cursor response id={} screen={} x={} y={} built{}",
                    position.query_id,
                    position.chain_index,
                    position.x,
                    position.y,
                    if resolved {
                        ""
                    } else {
                        " (main monitor fallback)"
                    }
                )));
                outputs.push(CursorOutput::Respond {
                    kind: DH_MSG_POS_RESPONSE,
                    body,
                });
            }
            return Some(outputs);
        }

        if message_type != DH_MSG_PLACE {
            return None;
        }

        let mut request = DhPlace::default();
        let decoded = unsafe { core::dh_place_decode(body.as_ptr(), body.len(), &mut request) };
        if !decoded {
            return Some(vec![CursorOutput::Log(
                "ignored a malformed cursor placement".to_owned(),
            )]);
        }

        self.last_chain_direction = Some(request.chain_direction);
        let mut outputs = vec![CursorOutput::Log(format!(
            "cursor placement screen={} chain={} border={} position={} received",
            request.chain_index,
            request.chain_direction,
            request.border_direction,
            request.entry_position
        ))];
        let refusal_reason = match self.place(&request) {
            Ok(line) => {
                outputs.push(CursorOutput::Log(line));
                0
            }
            Err((reason, line)) => {
                outputs.push(CursorOutput::Log(line));
                reason
            }
        };

        if refusal_reason != 0 {
            let refusal = DhPlaceRefusal {
                reason: refusal_reason,
            };
            if let Some(body) = encode_place_refusal(&refusal, |refusal, out, cap| {
                encode_refusal(refusal, out, cap)
            }) {
                outputs.push(CursorOutput::Respond {
                    kind: DH_MSG_PLACE_REFUSED,
                    body,
                });
            }
        }
        Some(outputs)
    }

    fn place(&mut self, request: &DhPlace) -> Result<String, (u8, String)> {
        let mut foreground = String::new();
        let higher_integrity = self
            .platform
            .foreground_is_higher_integrity(&mut foreground);
        let with_foreground = |mut message: String| {
            if !foreground.is_empty() {
                message.push_str("; foreground: ");
                message.push_str(&foreground);
            }
            message
        };

        if self.platform.secure_desktop_active() {
            return Err((
                DH_PLACE_REFUSED_SECURE_DESKTOP,
                with_foreground(
                    "cursor placement abandoned while the secure desktop is active".to_owned(),
                ),
            ));
        }
        if higher_integrity {
            return Err((
                DH_PLACE_REFUSED_HIGHER_INTEGRITY,
                format!(
                    "cursor placement refused while a higher-integrity window has focus: {foreground}"
                ),
            ));
        }

        let Some(wanted) = self.target(request) else {
            return Err((
                DH_PLACE_REFUSED_UNKNOWN_MONITOR,
                with_foreground(
                    "cursor placement named a monitor outside the configured display chain"
                        .to_owned(),
                ),
            ));
        };

        let mut detail = String::new();
        if !self
            .platform
            .set_cursor_and_verify(wanted.x, wanted.y, &mut detail)
        {
            return Err((
                DH_PLACE_REFUSED_NOT_MOVED,
                with_foreground(format!("cursor placement refused: {detail}")),
            ));
        }

        Ok(format!(
            "cursor placement applied x={} y={}",
            wanted.x, wanted.y
        ))
    }

    fn target(&mut self, request: &DhPlace) -> Option<DhPlacePoint> {
        let mut displays = Vec::new();
        let mut primary = 0;
        if !self.platform.display_snapshot(&mut displays, &mut primary) {
            return None;
        }
        let mut target = DhPlacePoint::default();
        let found = unsafe {
            core::dh_place_target(
                request,
                displays.as_ptr(),
                displays.len(),
                primary,
                &mut target,
            )
        };
        found.then_some(target)
    }

    fn position_body_with(
        &mut self,
        query_id: u8,
        position_encoder: fn(*const DhPosition, *mut u8, usize) -> bool,
    ) -> Option<(Vec<u8>, DhPosition, bool)> {
        let mut position = DhPosition {
            query_id,
            chain_index: 1,
            x: 0,
            y: 0,
        };
        let mut resolved = false;

        if let Some(chain_direction) = self.last_chain_direction {
            let mut displays = Vec::new();
            let mut primary = 0;
            if self.platform.display_snapshot(&mut displays, &mut primary)
                && let Some((cursor_x, cursor_y)) = self.platform.cursor_position()
            {
                let current = displays.iter().position(|rect| {
                    cursor_x >= rect.x
                        && cursor_x < rect.x + rect.width
                        && cursor_y >= rect.y
                        && cursor_y < rect.y + rect.height
                });
                let mut chain_index = 0;
                if let Some(current) = current {
                    for index in 1..=displays.len().min(u8::MAX as usize) {
                        let request = DhPlace {
                            chain_index: index as u8,
                            chain_direction,
                            border_direction: core::DH_DIRECTION_TOP,
                            entry_position: 0,
                        };
                        let mut point = DhPlacePoint::default();
                        let found = unsafe {
                            core::dh_place_target(
                                &request,
                                displays.as_ptr(),
                                displays.len(),
                                primary,
                                &mut point,
                            )
                        };
                        if found && point.display_index == current {
                            chain_index = index as u8;
                            break;
                        }
                    }
                }
                if chain_index != 0 {
                    let rect = displays[current.expect("chain index requires a display")];
                    position = DhPosition {
                        query_id,
                        chain_index,
                        x: normalize(cursor_x, rect.x, rect.width),
                        y: normalize(cursor_y, rect.y, rect.height),
                    };
                    resolved = true;
                }
            }
        }

        let body = encode_position(&position, |position, out, cap| {
            position_encoder(position, out, cap)
        })?;
        Some((body, position, resolved))
    }
}

fn encode_position_core(position: *const DhPosition, out: *mut u8, capacity: usize) -> bool {
    unsafe { core::dh_position_encode(position, out, capacity) }
}

fn encode_place_refusal_core(
    refusal: *const DhPlaceRefusal,
    out: *mut u8,
    capacity: usize,
) -> bool {
    unsafe { core::dh_place_refusal_encode(refusal, out, capacity) }
}

fn normalize(value: i32, start: i32, size: i32) -> u16 {
    if size <= 1 {
        return 0;
    }
    let offset = (i64::from(value) - i64::from(start)).clamp(0, i64::from(size) - 1);
    let denominator = i64::from(size) - 1;
    ((offset * 65_535 + denominator / 2) / denominator) as u16
}

fn encode_place_refusal(
    refusal: &DhPlaceRefusal,
    encode: impl FnOnce(*const DhPlaceRefusal, *mut u8, usize) -> bool,
) -> Option<Vec<u8>> {
    let mut encoded = [0u8; DH_PLACE_REFUSED_BODY_SIZE];
    encode(refusal, encoded.as_mut_ptr(), encoded.len()).then(|| encoded.to_vec())
}

fn encode_position(
    position: &DhPosition,
    encode: impl FnOnce(*const DhPosition, *mut u8, usize) -> bool,
) -> Option<Vec<u8>> {
    let mut body = [0u8; DH_POSITION_BODY_SIZE];
    encode(position, body.as_mut_ptr(), body.len()).then(|| body.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestPlatform {
        secure: bool,
        higher_integrity: bool,
        set_succeeds: bool,
        displays: Vec<DhDisplayRect>,
        cursor: Option<(i32, i32)>,
    }

    impl CursorPlatform for TestPlatform {
        fn secure_desktop_active(&mut self) -> bool {
            self.secure
        }

        fn foreground_is_higher_integrity(&mut self, _detail: &mut String) -> bool {
            self.higher_integrity
        }

        fn set_cursor_and_verify(&mut self, x: i32, y: i32, _failure_detail: &mut String) -> bool {
            self.cursor = Some((x, y));
            self.set_succeeds
        }

        fn display_snapshot(
            &mut self,
            rects: &mut Vec<DhDisplayRect>,
            primary_index: &mut usize,
        ) -> bool {
            rects.extend_from_slice(&self.displays);
            *primary_index = 0;
            true
        }

        fn cursor_position(&mut self) -> Option<(i32, i32)> {
            self.cursor
        }
    }

    fn rejecting_position(_position: *const DhPosition, _out: *mut u8, _capacity: usize) -> bool {
        false
    }

    fn rejecting_refusal(_refusal: *const DhPlaceRefusal, _out: *mut u8, _capacity: usize) -> bool {
        false
    }

    #[test]
    fn impossible_cursor_encode_failures_produce_no_response_body() {
        assert_eq!(
            encode_place_refusal(
                &DhPlaceRefusal {
                    reason: DH_PLACE_REFUSED_SECURE_DESKTOP,
                },
                |_, _, _| false,
            ),
            None
        );
        assert_eq!(
            encode_position(
                &DhPosition {
                    query_id: 1,
                    chain_index: 1,
                    x: 2,
                    y: 3,
                },
                |_, _, _| false,
            ),
            None
        );
    }

    #[test]
    fn impossible_live_encode_failures_consume_messages_without_responding() {
        let mut placement = CursorPlacement::new(Box::new(TestPlatform {
            secure: false,
            higher_integrity: false,
            set_succeeds: true,
            displays: vec![
                DhDisplayRect {
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 100,
                },
                DhDisplayRect {
                    x: 100,
                    y: 0,
                    width: 100,
                    height: 100,
                },
            ],
            cursor: Some((150, 50)),
        }));

        let request = DhPlace {
            chain_index: 2,
            chain_direction: core::DH_DIRECTION_RIGHT,
            border_direction: core::DH_DIRECTION_LEFT,
            entry_position: 32_768,
        };
        let mut body = [0u8; core::DH_PLACE_BODY_SIZE];
        assert!(unsafe { core::dh_place_encode(&request, body.as_mut_ptr(), body.len()) });
        let placed = placement.received(DH_MSG_PLACE, &body).unwrap();
        assert!(
            !placed
                .iter()
                .any(|output| matches!(output, CursorOutput::Respond { .. }))
        );

        let queried = placement
            .received(DH_MSG_POS_QUERY, &[7])
            .expect("the query is still consumed");
        assert!(
            queried
                .iter()
                .any(|output| matches!(output, CursorOutput::Respond { .. }))
        );

        let failed_position = placement
            .received_with(
                DH_MSG_POS_QUERY,
                &[8],
                rejecting_position,
                encode_place_refusal_core,
            )
            .unwrap();
        assert!(
            !failed_position
                .iter()
                .any(|output| matches!(output, CursorOutput::Respond { .. }))
        );

        placement.platform = Box::new(TestPlatform {
            secure: true,
            higher_integrity: false,
            set_succeeds: true,
            displays: Vec::new(),
            cursor: None,
        });
        let failed_refusal = placement
            .received_with(DH_MSG_PLACE, &body, encode_position_core, rejecting_refusal)
            .unwrap();
        assert!(
            !failed_refusal
                .iter()
                .any(|output| matches!(output, CursorOutput::Respond { .. }))
        );
    }
}
