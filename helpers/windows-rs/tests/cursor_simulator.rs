// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::RefCell;
use std::rc::Rc;

use deskhop_helper::core::DhDisplayRect;
use deskhop_helper::cursor::{CursorOutput, CursorPlacement, CursorPlatform};

const DH_MSG_PLACE: u8 = 0x20;
const DH_MSG_POS_QUERY: u8 = 0x21;
const DH_MSG_POS_RESPONSE: u8 = 0x22;
const DH_DIRECTION_LEFT: u8 = 1;
const DH_DIRECTION_RIGHT: u8 = 2;

#[derive(Default)]
struct FakeDesktop {
    displays: Vec<DhDisplayRect>,
    primary: usize,
    cursor: Option<(i32, i32)>,
    set_calls: Vec<(i32, i32)>,
    secure: bool,
    higher_integrity: bool,
    foreground_detail: String,
    set_succeeds: bool,
    set_failure: String,
}

impl CursorPlatform for FakeDesktop {
    fn secure_desktop_active(&mut self) -> bool {
        self.secure
    }

    fn foreground_is_higher_integrity(&mut self, detail: &mut String) -> bool {
        *detail = self.foreground_detail.clone();
        self.higher_integrity
    }

    fn set_cursor_and_verify(&mut self, x: i32, y: i32, failure_detail: &mut String) -> bool {
        self.set_calls.push((x, y));
        if !self.set_succeeds {
            *failure_detail = self.set_failure.clone();
            return false;
        }
        self.cursor = Some((x, y));
        true
    }

    fn display_snapshot(
        &mut self,
        rects: &mut Vec<DhDisplayRect>,
        primary_index: &mut usize,
    ) -> bool {
        *rects = self.displays.clone();
        *primary_index = self.primary;
        !rects.is_empty()
    }

    fn cursor_position(&mut self) -> Option<(i32, i32)> {
        self.cursor
    }
}

struct SharedDesktop(Rc<RefCell<FakeDesktop>>);

impl CursorPlatform for SharedDesktop {
    fn secure_desktop_active(&mut self) -> bool {
        self.0.borrow_mut().secure_desktop_active()
    }

    fn foreground_is_higher_integrity(&mut self, detail: &mut String) -> bool {
        self.0.borrow_mut().foreground_is_higher_integrity(detail)
    }

    fn set_cursor_and_verify(&mut self, x: i32, y: i32, failure_detail: &mut String) -> bool {
        self.0
            .borrow_mut()
            .set_cursor_and_verify(x, y, failure_detail)
    }

    fn display_snapshot(
        &mut self,
        rects: &mut Vec<DhDisplayRect>,
        primary_index: &mut usize,
    ) -> bool {
        self.0.borrow_mut().display_snapshot(rects, primary_index)
    }

    fn cursor_position(&mut self) -> Option<(i32, i32)> {
        self.0.borrow_mut().cursor_position()
    }
}

fn desktop() -> FakeDesktop {
    FakeDesktop {
        displays: vec![
            DhDisplayRect {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
            },
            DhDisplayRect {
                x: 2560,
                y: 0,
                width: 2560,
                height: 1440,
            },
        ],
        primary: 0,
        cursor: Some((100, 100)),
        set_calls: Vec::new(),
        secure: false,
        higher_integrity: false,
        foreground_detail: "pid=42 Taskmgr.exe integrity=0x3000 own=0x2000".to_owned(),
        set_succeeds: true,
        set_failure: "was refused (error 5)".to_owned(),
    }
}

#[test]
fn a_normal_placement_moves_and_answers_a_position_query() {
    let fake = desktop();
    let mut placement = CursorPlacement::new(Box::new(fake));

    let outputs = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .expect("PLACE must be handled");
    assert!(
        outputs
            .iter()
            .all(|output| !matches!(output, CursorOutput::Respond { .. }))
    );
    assert!(outputs.iter().any(
        |output| matches!(output, CursorOutput::Log(line) if line.contains("applied x=2560 y=720"))
    ));

    let query = placement
        .received(DH_MSG_POS_QUERY, &[7])
        .expect("POS_QUERY must be handled");
    let response = query
        .iter()
        .find_map(|output| match output {
            CursorOutput::Respond { kind, body } => Some((*kind, body)),
            _ => None,
        })
        .expect("position query must always respond");
    assert_eq!(response.0, DH_MSG_POS_RESPONSE);
    assert_eq!(response.1, &[7, 2, 0, 0, 0x16, 0x80]);
}

#[test]
fn a_secure_desktop_refuses_and_still_answers_a_query_immediately() {
    let mut fake = desktop();
    fake.secure = true;
    fake.higher_integrity = true;
    let mut placement = CursorPlacement::new(Box::new(fake));

    let outputs = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .expect("PLACE must be handled");
    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { kind, body } if *kind == 0x25 && body == &[2]
        )
    }));
    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Log(line)
                if line.contains("secure desktop") && line.contains("Taskmgr.exe")
        )
    }));
    assert!(
        outputs
            .iter()
            .all(|output| !matches!(output, CursorOutput::Log(line) if line.contains("applied")))
    );

    let query = placement
        .received(DH_MSG_POS_QUERY, &[11])
        .expect("POS_QUERY must be handled");
    let response = query
        .iter()
        .find_map(|output| match output {
            CursorOutput::Respond { body, .. } => Some(body),
            _ => None,
        })
        .expect("query must be answered");
    assert_eq!(response[0], 11);
    assert_eq!(response[1], 1);
}

#[test]
fn a_higher_integrity_foreground_window_refuses_and_names_itself() {
    let mut fake = desktop();
    fake.higher_integrity = true;
    let mut placement = CursorPlacement::new(Box::new(fake));

    let outputs = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .expect("PLACE must be handled");
    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { kind, body } if *kind == 0x25 && body == &[1]
        )
    }));
    assert!(
        outputs.iter().any(
            |output| matches!(output, CursorOutput::Log(line) if line.contains("Taskmgr.exe"))
        )
    );
}

#[test]
fn an_unknown_monitor_is_refused_with_the_same_reason() {
    let fake = desktop();
    let mut placement = CursorPlacement::new(Box::new(fake));

    let outputs = placement
        .received(
            DH_MSG_PLACE,
            &[3, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .expect("PLACE must be handled");

    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { kind, body } if *kind == 0x25 && body == &[3]
        )
    }));
    assert!(
        outputs.iter().any(
            |output| matches!(output, CursorOutput::Log(line) if line.contains("Taskmgr.exe"))
        )
    );
}

#[test]
fn a_refused_or_clamped_move_sends_one_refusal_and_is_never_retried() {
    let fake = Rc::new(RefCell::new(desktop()));
    fake.borrow_mut().set_succeeds = false;
    let mut placement = CursorPlacement::new(Box::new(SharedDesktop(Rc::clone(&fake))));

    let first = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .expect("PLACE must be handled");
    assert!(first.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { kind, body } if *kind == 0x25 && body == &[4]
        )
    }));
    assert_eq!(fake.borrow().set_calls, vec![(2560, 720)]);

    fake.borrow_mut().set_succeeds = true;
    let _ = placement
        .received(DH_MSG_POS_QUERY, &[1])
        .expect("POS_QUERY must be handled");
    assert_eq!(
        fake.borrow().set_calls,
        vec![(2560, 720)],
        "answering a query retried the refused placement"
    );

    fake.borrow_mut().set_succeeds = false;
    fake.borrow_mut().set_failure =
        "was clamped or did not reach the requested position".to_owned();
    let second = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .expect("PLACE must be handled");
    assert!(second.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { kind, body } if *kind == 0x25 && body == &[4]
        )
    }));
    assert_eq!(fake.borrow().set_calls.len(), 2);
}

#[test]
fn malformed_placements_are_consumed_without_side_effects_and_other_frames_are_not_claimed() {
    let fake = Rc::new(RefCell::new(desktop()));
    let mut placement = CursorPlacement::new(Box::new(SharedDesktop(Rc::clone(&fake))));

    let malformed = placement
        .received(DH_MSG_PLACE, &[1, 2])
        .expect("a malformed PLACE is still ours");
    assert!(
        malformed
            .iter()
            .all(|output| matches!(output, CursorOutput::Log(_)))
    );
    let malformed_query = placement
        .received(DH_MSG_POS_QUERY, &[])
        .expect("a malformed query is still ours");
    assert!(
        malformed_query
            .iter()
            .all(|output| matches!(output, CursorOutput::Log(_)))
    );

    assert!(placement.received(0x24, &[]).is_none());
    assert!(fake.borrow().set_calls.is_empty());
}

#[test]
fn an_unreadable_cursor_falls_back_to_the_main_monitor_and_logs_it() {
    let mut fake = desktop();
    fake.cursor = None;
    let mut placement = CursorPlacement::new(Box::new(fake));

    let outputs = placement
        .received(DH_MSG_POS_QUERY, &[9])
        .expect("POS_QUERY must be handled");

    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { kind, body }
                if *kind == DH_MSG_POS_RESPONSE && body == &[9, 1, 0, 0, 0, 0]
        )
    }));
    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Log(line)
                if line == "cursor response id=9 screen=1 x=0 y=0 built (main monitor fallback)"
        )
    }));
}

#[test]
fn an_empty_display_snapshot_refuses_and_a_one_pixel_monitor_normalizes_to_zero() {
    let mut fake = desktop();
    fake.displays.clear();
    let mut placement = CursorPlacement::new(Box::new(fake));
    let outputs = placement
        .received(
            DH_MSG_PLACE,
            &[1, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .expect("PLACE must be handled");
    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { kind, body } if *kind == 0x25 && body == &[3]
        )
    }));

    let mut fake = desktop();
    fake.displays.truncate(1);
    fake.displays[0].width = 1;
    fake.cursor = Some((0, 0));
    let mut placement = CursorPlacement::new(Box::new(fake));
    let _ = placement
        .received(
            DH_MSG_PLACE,
            &[1, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .unwrap();
    let query = placement.received(DH_MSG_POS_QUERY, &[8]).unwrap();
    assert!(query.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { body, .. } if body.len() == 6 && body[..4] == [8, 1, 0, 0]
        )
    }));
}

#[test]
fn a_query_whose_topology_or_cursor_cannot_be_resolved_still_answers_from_the_main_monitor() {
    let mut placement = CursorPlacement::new(Box::new(desktop()));

    let initial = placement.received(DH_MSG_POS_QUERY, &[1]).unwrap();
    assert!(initial.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { body, .. } if body == &[1, 1, 0, 0, 0, 0]
        )
    }));

    let _ = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .unwrap();
    placement
        .received(DH_MSG_POS_QUERY, &[2])
        .unwrap()
        .into_iter()
        .find(|output| matches!(output, CursorOutput::Respond { .. }))
        .expect("the placed query must respond");

    let outside = Rc::new(RefCell::new(desktop()));
    let mut placement = CursorPlacement::new(Box::new(SharedDesktop(Rc::clone(&outside))));
    let _ = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .unwrap();
    outside.borrow_mut().cursor = Some((-20, 10));
    let query = placement.received(DH_MSG_POS_QUERY, &[3]).unwrap();
    assert!(query.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { body, .. } if body == &[3, 1, 0, 0, 0, 0]
        )
    }));

    let mut unavailable = desktop();
    unavailable.displays.clear();
    let mut placement = CursorPlacement::new(Box::new(unavailable));
    let _ = placement
        .received(
            DH_MSG_PLACE,
            &[2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 0, 128],
        )
        .unwrap();
    let query = placement.received(DH_MSG_POS_QUERY, &[4]).unwrap();
    assert!(query.iter().any(|output| {
        matches!(
            output,
            CursorOutput::Respond { body, .. } if body == &[4, 1, 0, 0, 0, 0]
        )
    }));
}
