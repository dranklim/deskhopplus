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
            if let Some((body, position, resolved)) = self.position_body(query_id) {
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
            let mut encoded = [0u8; DH_PLACE_REFUSED_BODY_SIZE];
            if unsafe {
                core::dh_place_refusal_encode(&refusal, encoded.as_mut_ptr(), encoded.len())
            } {
                outputs.push(CursorOutput::Respond {
                    kind: DH_MSG_PLACE_REFUSED,
                    body: encoded.to_vec(),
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

    fn position_body(&mut self, query_id: u8) -> Option<(Vec<u8>, DhPosition, bool)> {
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

        let mut body = [0u8; DH_POSITION_BODY_SIZE];
        if !unsafe { core::dh_position_encode(&position, body.as_mut_ptr(), body.len()) } {
            return None;
        }
        Some((body.to_vec(), position, resolved))
    }
}

fn normalize(value: i32, start: i32, size: i32) -> u16 {
    if size <= 1 {
        return 0;
    }
    let offset = (i64::from(value) - i64::from(start)).clamp(0, i64::from(size) - 1);
    let denominator = i64::from(size) - 1;
    ((offset * 65_535 + denominator / 2) / denominator) as u16
}
