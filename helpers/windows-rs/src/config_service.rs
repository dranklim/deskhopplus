// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use crate::core;

pub const ANSWER_WINDOW_MS: u32 = 500;

type SendCallback<'a> = Box<dyn FnMut(u8, &[u8]) -> bool + 'a>;
type LogCallback<'a> = Box<dyn FnMut(&str) + 'a>;
type DoneCallback<'a> = Box<dyn FnMut(u32, Answer) + 'a>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Answer {
    pub ok: bool,
    pub status: u8,
    pub value: [u8; core::DH_CFG_VALUE_SLOT],
}

impl Default for Answer {
    fn default() -> Self {
        Self {
            ok: false,
            status: 4,
            value: [0; core::DH_CFG_VALUE_SLOT],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Verb {
    Read,
    Write,
    Save,
    Service,
    Trace,
    Image,
}

pub struct ConfigService<'a> {
    send: SendCallback<'a>,
    log: LogCallback<'a>,
    done: DoneCallback<'a>,
    in_flight: bool,
    cookie: u32,
    next_cookie: u32,
    verb: Verb,
    id: u8,
    kind: u8,
    deadline: u32,
}

impl<'a> ConfigService<'a> {
    pub fn new<Send, Log, Done>(send: Send, log: Log, done: Done) -> Self
    where
        Send: FnMut(u8, &[u8]) -> bool + 'a,
        Log: FnMut(&str) + 'a,
        Done: FnMut(u32, Answer) + 'a,
    {
        Self {
            send: Box::new(send),
            log: Box::new(log),
            done: Box::new(done),
            in_flight: false,
            cookie: 0,
            next_cookie: 1,
            verb: Verb::Read,
            id: 0,
            kind: 0,
            deadline: 0,
        }
    }

    pub fn read(&mut self, id: u8, now_ms: u32) -> u32 {
        if self.in_flight {
            return 0;
        }
        let mut body = [0; core::DH_CFG_GET_BODY_SIZE];
        let encoded = unsafe { core::dh_cfg_get_encode(id, body.as_mut_ptr(), body.len()) };
        if !encoded || !(self.send)(core::DH_MSG_CFG_GET, &body) {
            (self.log)(&format!("config read could not be sent: field {id}"));
            return 0;
        }
        self.start_request(Verb::Read, id, now_ms)
    }

    pub fn write(&mut self, id: u8, value: &[u8], now_ms: u32) -> u32 {
        if self.in_flight || value.len() > core::DH_CFG_VALUE_SLOT {
            return 0;
        }
        let mut item = core::DhCfgItem { id, value: [0; 8] };
        item.value[..value.len()].copy_from_slice(value);
        let mut body = [0; core::DH_CFG_SET_BODY_SIZE];
        let encoded = unsafe { core::dh_cfg_set_encode(&item, body.as_mut_ptr(), body.len()) };
        if !encoded || !(self.send)(core::DH_MSG_CFG_SET, &body) {
            (self.log)(&format!("config write could not be sent: field {id}"));
            return 0;
        }
        self.start_request(Verb::Write, id, now_ms)
    }

    pub fn save(&mut self, now_ms: u32) -> u32 {
        if self.in_flight {
            return 0;
        }
        if !(self.send)(core::DH_MSG_CFG_SAVE, &[]) {
            (self.log)("config save could not be sent");
            return 0;
        }
        self.start_request(Verb::Save, 0, now_ms)
    }

    pub fn service(&mut self, service: u8, now_ms: u32) -> u32 {
        if self.in_flight {
            return 0;
        }
        let mut body = [0; 1];
        let encoded =
            unsafe { core::dh_cfg_service_encode(service, body.as_mut_ptr(), body.len()) };
        if !encoded || !(self.send)(core::DH_MSG_CFG_SERVICE, &body) {
            (self.log)(&format!("config service could not be sent: {service}"));
            return 0;
        }
        self.start_request(Verb::Service, 0, now_ms)
    }

    pub fn trace(&mut self, index: u8, half: u8, now_ms: u32) -> u32 {
        if self.in_flight {
            return 0;
        }
        let mut body = [0; core::DH_CFG_TRACE_BODY_SIZE];
        let encoded =
            unsafe { core::dh_cfg_trace_encode(index, half, body.as_mut_ptr(), body.len()) };
        if !encoded || !(self.send)(core::DH_MSG_CFG_TRACE, &body) {
            (self.log)(&format!("config trace could not be sent: record {index}"));
            return 0;
        }
        self.start_request(Verb::Trace, index, now_ms)
    }

    pub fn image_begin(&mut self, total: u32, now_ms: u32) -> u32 {
        if self.in_flight {
            return 0;
        }
        let mut body = [0; core::DH_CFG_IMAGE_BEGIN_BODY_SIZE];
        let encoded =
            unsafe { core::dh_cfg_image_begin_encode(total, body.as_mut_ptr(), body.len()) };
        if !encoded || !(self.send)(core::DH_MSG_CFG_IMAGE, &body) {
            (self.log)("firmware image begin could not be sent");
            return 0;
        }
        self.start_image(core::DH_CFG_IMAGE_KIND_BEGIN, now_ms)
    }

    pub fn image_data(&mut self, offset: u32, data: &[u8], now_ms: u32) -> u32 {
        if self.in_flight || data.is_empty() || !data.len().is_multiple_of(core::DH_CFG_IMAGE_PAGE)
        {
            return 0;
        }
        if core::DH_CFG_IMAGE_DATA_HEAD_SIZE + data.len() > core::DH_FRAME_MAX_PAYLOAD {
            (self.log)(&format!(
                "firmware image page does not fit one frame: {} bytes",
                data.len()
            ));
            return 0;
        }
        let mut body = vec![0; core::DH_CFG_IMAGE_DATA_HEAD_SIZE + data.len()];
        let encoded = unsafe {
            core::dh_cfg_image_data_encode(
                offset,
                data.as_ptr(),
                data.len() as u32,
                body.as_mut_ptr(),
                body.len(),
            )
        };
        if !encoded || !(self.send)(core::DH_MSG_CFG_IMAGE, &body) {
            (self.log)(&format!(
                "firmware image page could not be sent: offset {offset}"
            ));
            return 0;
        }
        self.start_image(core::DH_CFG_IMAGE_KIND_DATA, now_ms)
    }

    pub fn image_finish(&mut self, now_ms: u32) -> u32 {
        if self.in_flight {
            return 0;
        }
        let mut body = [0; core::DH_CFG_IMAGE_KIND_BODY_SIZE];
        let encoded = unsafe {
            core::dh_cfg_image_kind_encode(
                core::DH_CFG_IMAGE_KIND_FINISH,
                body.as_mut_ptr(),
                body.len(),
            )
        };
        if !encoded || !(self.send)(core::DH_MSG_CFG_IMAGE, &body) {
            (self.log)("firmware image finish could not be sent");
            return 0;
        }
        self.start_image(core::DH_CFG_IMAGE_KIND_FINISH, now_ms)
    }

    pub fn image_offset_of(answer: &Answer) -> u32 {
        u32::from_le_bytes([
            answer.value[1],
            answer.value[2],
            answer.value[3],
            answer.value[4],
        ])
    }

    pub fn image_kind_of(answer: &Answer) -> u8 {
        answer.value[0]
    }

    pub fn busy(&self) -> bool {
        self.in_flight
    }

    pub fn send_refused(&mut self) -> u32 {
        let cookie = self.cookie;
        self.in_flight = false;
        self.cookie = 0;
        cookie
    }

    pub fn received(&mut self, kind: u8, body: &[u8], _now_ms: u32) -> bool {
        match kind {
            core::DH_MSG_CFG_VALUE => {
                let mut id = 0;
                let mut status = 4;
                let mut value = [0; core::DH_CFG_VALUE_SLOT];
                let decoded = unsafe {
                    core::dh_cfg_value_decode(
                        body.as_ptr(),
                        body.len(),
                        &mut id,
                        &mut status,
                        value.as_mut_ptr(),
                    )
                };
                if !decoded {
                    return true;
                }
                if !self.in_flight || self.verb != Verb::Read || id != self.id {
                    (self.log)(&format!("stale config value for field {id} ignored"));
                    return true;
                }

                self.finish(Answer {
                    ok: status == 0,
                    status: status as u8,
                    value,
                });
                true
            }
            core::DH_MSG_CFG_SET_ACK => {
                let mut id = 0;
                let mut status = 4;
                let decoded = unsafe {
                    core::dh_cfg_ack_decode(body.as_ptr(), body.len(), &mut id, &mut status)
                };
                if !decoded {
                    return true;
                }
                if !self.in_flight || self.verb != Verb::Write || id != self.id {
                    (self.log)(&format!("stale config write ack for field {id} ignored"));
                    return true;
                }

                self.finish(Answer {
                    ok: status == 0,
                    status: status as u8,
                    value: [0; core::DH_CFG_VALUE_SLOT],
                });
                true
            }
            core::DH_MSG_CFG_SAVE_ACK => {
                let mut status = 4;
                let decoded =
                    unsafe { core::dh_cfg_save_ack_decode(body.as_ptr(), body.len(), &mut status) };
                if !decoded {
                    return true;
                }
                if !self.in_flight || self.verb != Verb::Save {
                    (self.log)("stale config save ack ignored");
                    return true;
                }

                self.finish(Answer {
                    ok: status == 0,
                    status: status as u8,
                    value: [0; core::DH_CFG_VALUE_SLOT],
                });
                true
            }
            core::DH_MSG_CFG_SERVICE_ACK => {
                let mut status = 4;
                let decoded = unsafe {
                    core::dh_cfg_service_ack_decode(body.as_ptr(), body.len(), &mut status)
                };
                if !decoded {
                    return true;
                }
                if !self.in_flight || self.verb != Verb::Service {
                    (self.log)("stale config service ack ignored");
                    return true;
                }

                self.finish(Answer {
                    ok: status == 0,
                    status: status as u8,
                    value: [0; core::DH_CFG_VALUE_SLOT],
                });
                true
            }
            core::DH_MSG_CFG_TRACE_ACK => {
                let mut answer = [0; core::DH_CFG_TRACE_ACK_BODY_SIZE];
                let decoded = unsafe {
                    core::dh_cfg_trace_ack_decode(body.as_ptr(), body.len(), answer.as_mut_ptr())
                };
                if !decoded {
                    return true;
                }
                if !self.in_flight || self.verb != Verb::Trace || answer[0] != self.id {
                    (self.log)("stale config trace answer ignored");
                    return true;
                }

                self.finish(Answer {
                    ok: true,
                    status: 0,
                    value: answer,
                });
                true
            }
            core::DH_MSG_CFG_IMAGE_ACK => {
                let mut kind = 0;
                let mut offset = 0;
                let mut status = 4;
                let decoded = unsafe {
                    core::dh_cfg_image_ack_decode(
                        body.as_ptr(),
                        body.len(),
                        &mut kind,
                        &mut offset,
                        &mut status,
                    )
                };
                if !decoded {
                    return true;
                }
                if !self.in_flight || self.verb != Verb::Image || kind != self.kind {
                    (self.log)(&format!("stale firmware image ack for kind {kind} ignored"));
                    return true;
                }

                let mut value = [0; core::DH_CFG_VALUE_SLOT];
                value[0] = kind;
                value[1..5].copy_from_slice(&offset.to_le_bytes());
                value[5] = status as u8;
                self.finish(Answer {
                    ok: status == 0,
                    status: status as u8,
                    value,
                });
                true
            }
            _ => false,
        }
    }

    pub fn tick(&mut self, now_ms: u32) {
        if !self.in_flight || (now_ms.wrapping_sub(self.deadline) as i32) < 0 {
            return;
        }
        (self.log)(&format!("config request timed out: field {}", self.id));
        self.finish(Answer::default());
    }

    pub fn session_ended(&mut self) {
        if !self.in_flight {
            return;
        }
        (self.log)("config request dropped: the session ended");
        self.finish(Answer::default());
    }

    fn start_request(&mut self, verb: Verb, id: u8, now_ms: u32) -> u32 {
        self.cookie = self.next_cookie;
        self.next_cookie = self.next_cookie.wrapping_add(1);
        if self.next_cookie == 0 {
            self.next_cookie = 1;
        }
        self.in_flight = true;
        self.verb = verb;
        self.id = id;
        self.deadline = now_ms.wrapping_add(ANSWER_WINDOW_MS);
        self.cookie
    }

    fn start_image(&mut self, kind: u8, now_ms: u32) -> u32 {
        self.kind = kind;
        self.start_request(Verb::Image, 0, now_ms)
    }

    fn finish(&mut self, answer: Answer) {
        let cookie = self.cookie;
        self.in_flight = false;
        self.cookie = 0;
        (self.done)(cookie, answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accept_send(_: u8, _: &[u8]) -> bool {
        true
    }

    fn reject_send(_: u8, _: &[u8]) -> bool {
        false
    }

    fn ignore_log(_: &str) {}

    fn ignore_done(_: u32, _: Answer) {}

    #[test]
    fn request_cookies_wrap_from_the_maximum_without_using_zero() {
        let mut service = ConfigService::new(accept_send, ignore_log, ignore_done);
        service.next_cookie = u32::MAX;

        assert_eq!(service.read(7, 100), u32::MAX);
        service.session_ended();

        assert_eq!(service.read(8, 200), 1);
        assert_eq!(service.next_cookie, 2);
        service.session_ended();
        assert!(!service.busy());

        let mut refused = ConfigService::new(reject_send, ignore_log, ignore_done);
        assert_eq!(refused.read(9, 300), 0);
    }

    #[test]
    fn a_refused_transport_send_clears_the_pending_request_without_completing_it() {
        let mut service = ConfigService::new(accept_send, ignore_log, ignore_done);

        assert_eq!(service.send_refused(), 0);
        let cookie = service.read(9, 300);
        assert_ne!(cookie, 0);
        assert!(service.busy());

        assert_eq!(service.send_refused(), cookie);
        assert!(!service.busy());
    }
}
