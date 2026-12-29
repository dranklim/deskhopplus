// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config_api::{
    ApiActionKind, ApiRequest, config_api_parse, config_api_refusal, config_api_state,
};

pub const CONFIG_PAGE: &str = include_str!("../../../webconfig/config-helper-packed.htm");

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const BOARD_ANSWER_TIMEOUT: Duration = Duration::from_secs(2);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(5);

struct ActivityClock {
    started: Instant,
    last_request_ms: AtomicU64,
}

impl ActivityClock {
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }

    fn mark_activity(&self) {
        self.last_request_ms
            .store(self.now_ms().max(1), Ordering::Release);
    }

    fn idle_for(&self, milliseconds: u64) -> bool {
        let last = self.last_request_ms.load(Ordering::Acquire);
        last != 0 && self.now_ms().saturating_sub(last) >= milliseconds
    }
}

struct ReplyState {
    answer: Mutex<Option<String>>,
    ready: Condvar,
}

#[derive(Clone)]
pub struct Reply {
    state: Arc<ReplyState>,
}

impl Reply {
    fn new() -> Self {
        Self {
            state: Arc::new(ReplyState {
                answer: Mutex::new(None),
                ready: Condvar::new(),
            }),
        }
    }

    pub fn send(&self, answer: impl Into<String>) {
        let mut pending = self.state.answer.lock().unwrap();
        if pending.is_none() {
            *pending = Some(answer.into());
            self.state.ready.notify_all();
        }
    }

    fn wait(&self, timeout: Duration) -> Option<String> {
        let pending = self.state.answer.lock().unwrap();
        let (pending, _) = self
            .state
            .ready
            .wait_timeout_while(pending, timeout, |answer| answer.is_none())
            .unwrap();
        pending.clone()
    }
}

type ConnectedCallback = Arc<dyn Fn() -> bool + Send + Sync>;
type LogCallback = Arc<dyn Fn(&str) + Send + Sync>;
type HandlerCallback = Arc<dyn Fn(ApiRequest, Reply) + Send + Sync>;

struct ServeContext {
    page: Arc<str>,
    connected: ConnectedCallback,
    log: LogCallback,
    handler: HandlerCallback,
    activity: Arc<ActivityClock>,
    close_asked: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
}

pub struct ConfigHttp {
    page: Arc<str>,
    wanted_port: u16,
    connected: ConnectedCallback,
    log: LogCallback,
    handler: HandlerCallback,
    activity: Arc<ActivityClock>,
    running: Arc<AtomicBool>,
    close_asked: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    port: u16,
}

impl ConfigHttp {
    pub fn new<Connected, Log, Handler>(
        page: impl Into<String>,
        wanted_port: u16,
        connected: Connected,
        log: Log,
        handler: Handler,
    ) -> Self
    where
        Connected: Fn() -> bool + Send + Sync + 'static,
        Log: Fn(&str) + Send + Sync + 'static,
        Handler: Fn(ApiRequest, Reply) + Send + Sync + 'static,
    {
        Self {
            page: Arc::from(page.into()),
            wanted_port,
            connected: Arc::new(connected),
            log: Arc::new(log),
            handler: Arc::new(handler),
            activity: Arc::new(ActivityClock {
                started: Instant::now(),
                last_request_ms: AtomicU64::new(0),
            }),
            running: Arc::new(AtomicBool::new(false)),
            close_asked: Arc::new(AtomicBool::new(false)),
            thread: None,
            port: 0,
        }
    }

    pub fn start(&mut self) -> bool {
        if self.running.load(Ordering::Acquire) {
            return true;
        }

        let listener = match TcpListener::bind(("127.0.0.1", self.wanted_port)) {
            Ok(listener) => listener,
            Err(_) if self.wanted_port != 0 => match TcpListener::bind(("127.0.0.1", 0)) {
                Ok(listener) => listener,
                Err(_) => {
                    (self.log)("config page: could not bind 127.0.0.1");
                    return false;
                }
            },
            Err(_) => {
                (self.log)("config page: could not bind 127.0.0.1");
                return false;
            }
        };
        if listener.set_nonblocking(true).is_err() {
            (self.log)("config page: could not configure 127.0.0.1");
            return false;
        }
        let Ok(address) = listener.local_addr() else {
            (self.log)("config page: could not read the bound address");
            return false;
        };

        self.port = address.port();
        self.activity.mark_activity();
        self.close_asked.store(false, Ordering::Release);
        self.running.store(true, Ordering::Release);

        let context = Arc::new(ServeContext {
            page: Arc::clone(&self.page),
            connected: Arc::clone(&self.connected),
            log: Arc::clone(&self.log),
            handler: Arc::clone(&self.handler),
            activity: Arc::clone(&self.activity),
            close_asked: Arc::clone(&self.close_asked),
            running: Arc::clone(&self.running),
        });
        let bound_port = self.port;
        self.thread = Some(thread::spawn(move || {
            serve(listener, context);
        }));

        (self.log)(&format!("config page: http://127.0.0.1:{bound_port}/"));
        true
    }

    pub fn stop(&mut self) {
        if !self.running.swap(false, Ordering::AcqRel) {
            return;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn idle_for(&self, milliseconds: u64) -> bool {
        self.activity.idle_for(milliseconds)
    }

    pub fn close_asked(&self) -> bool {
        self.close_asked.load(Ordering::Acquire)
    }
}

impl Drop for ConfigHttp {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve(listener: TcpListener, context: Arc<ServeContext>) {
    while context.running.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((client, _)) => {
                answer_client(client, &context);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(_) if !context.running.load(Ordering::Acquire) => break,
            Err(_) => thread::sleep(ACCEPT_POLL_INTERVAL),
        }
    }
}

fn answer_client(mut client: TcpStream, context: &ServeContext) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(2)));
    let Some(request) = read_request(&mut client) else {
        return;
    };
    context.activity.mark_activity();

    let action = config_api_parse(&request);
    match action.kind {
        ApiActionKind::Close => {
            context.close_asked.store(true, Ordering::Release);
            let _ = write_response(&mut client, "200 OK", "application/json", r#"{"status":0}"#);
        }
        ApiActionKind::Page => {
            let _ = write_response(
                &mut client,
                "200 OK",
                "text/html; charset=utf-8",
                &context.page,
            );
        }
        ApiActionKind::State => {
            let _ = write_response(
                &mut client,
                "200 OK",
                "application/json",
                &config_api_state((context.connected)()),
            );
        }
        ApiActionKind::NotFound => {
            let _ = write_response(&mut client, "404 Not Found", "text/plain", "no such path");
        }
        ApiActionKind::BadRequest => {
            (context.log)(&format!(
                "config page: refused a request: {}",
                action.detail
            ));
            let _ = write_response(
                &mut client,
                "400 Bad Request",
                "application/json",
                &config_api_refusal(&action.detail),
            );
        }
        _ => {
            let reply = Reply::new();
            (context.handler)(request, reply.clone());
            if let Some(answer) = reply.wait(BOARD_ANSWER_TIMEOUT) {
                let _ = write_response(&mut client, "200 OK", "application/json", &answer);
            } else {
                (context.log)("config page: no answer from the board in 2 s");
                let _ = write_response(
                    &mut client,
                    "504 Gateway Timeout",
                    "application/json",
                    &config_api_refusal("no answer from the board"),
                );
            }
        }
    }
}

fn read_request(client: &mut TcpStream) -> Option<ApiRequest> {
    let mut bytes = Vec::new();
    let header_end = loop {
        if let Some(position) = find_bytes(&bytes, b"\r\n\r\n") {
            break position + 4;
        }
        if bytes.len() >= MAX_REQUEST_BYTES {
            return None;
        }
        let mut buffer = [0; 2048];
        let read = client.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&buffer[..read]);
    };

    let header = std::str::from_utf8(&bytes[..header_end]).ok()?;
    let line = header.split("\r\n").next()?;
    let first_space = line.find(' ')?;
    let second_space = line[first_space + 1..].find(' ')? + first_space + 1;
    let method = line[..first_space].to_owned();
    let target = line[first_space + 1..second_space].to_owned();
    let body = String::from_utf8_lossy(&bytes[header_end..]).into_owned();

    Some(ApiRequest {
        method,
        target,
        body,
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn write_response(
    client: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(response.as_bytes())
}
