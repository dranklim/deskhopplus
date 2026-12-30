// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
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

    #[cfg(all(test, windows))]
    pub(crate) fn new_for_test() -> Self {
        Self::new()
    }

    pub fn send(&self, answer: impl Into<String>) {
        let mut pending = self.state.answer.lock().unwrap();
        if pending.is_none() {
            *pending = Some(answer.into());
            self.state.ready.notify_all();
        }
    }

    #[cfg(all(test, windows))]
    pub(crate) fn answer_for_test(&self) -> Option<String> {
        self.state.answer.lock().unwrap().clone()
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

trait ConfigListener: Send {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()>;
    fn local_addr(&self) -> io::Result<SocketAddr>;
    fn accept(&self) -> io::Result<(TcpStream, SocketAddr)>;
}

impl ConfigListener for TcpListener {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        TcpListener::set_nonblocking(self, nonblocking)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        TcpListener::local_addr(self)
    }

    fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        TcpListener::accept(self)
    }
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
        self.start_with(|port| TcpListener::bind(("127.0.0.1", port)))
    }

    fn start_with<L, Bind>(&mut self, bind: Bind) -> bool
    where
        L: ConfigListener + 'static,
        Bind: Fn(u16) -> io::Result<L>,
    {
        if self.running.load(Ordering::Acquire) {
            return true;
        }

        let listener = match bind(self.wanted_port) {
            Ok(listener) => listener,
            Err(_) if self.wanted_port != 0 => match bind(0) {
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

fn serve<L: ConfigListener>(listener: L, context: Arc<ServeContext>) {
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

fn read_request(client: &mut impl Read) -> Option<ApiRequest> {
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
    let line = header
        .split("\r\n")
        .next()
        .expect("the HTTP header terminator was already found");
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ignore_log(_message: &str) {}

    fn ignore_request(_request: ApiRequest, _reply: Reply) {}

    fn disconnected() -> bool {
        false
    }

    #[derive(Default)]
    struct FakeListener {
        fail_configuration: bool,
        fail_address: bool,
        stop: Option<Arc<AtomicBool>>,
    }

    impl ConfigListener for FakeListener {
        fn set_nonblocking(&self, _nonblocking: bool) -> io::Result<()> {
            if self.fail_configuration {
                Err(io::Error::other("synthetic nonblocking failure"))
            } else {
                Ok(())
            }
        }

        fn local_addr(&self) -> io::Result<SocketAddr> {
            if self.fail_address {
                Err(io::Error::other("synthetic address failure"))
            } else {
                Ok(SocketAddr::from(([127, 0, 0, 1], 43_210)))
            }
        }

        fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
            if let Some(stop) = &self.stop {
                stop.store(false, Ordering::Release);
            }
            Err(io::Error::other("synthetic accept failure"))
        }
    }

    fn context(running: Arc<AtomicBool>) -> Arc<ServeContext> {
        Arc::new(ServeContext {
            page: Arc::from(""),
            connected: Arc::new(disconnected),
            log: Arc::new(ignore_log),
            handler: Arc::new(ignore_request),
            activity: Arc::new(ActivityClock {
                started: Instant::now(),
                last_request_ms: AtomicU64::new(0),
            }),
            close_asked: Arc::new(AtomicBool::new(false)),
            running,
        })
    }

    #[test]
    fn bind_and_listener_setup_failures_are_logged_without_starting() {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&logs);
        let mut fixed_port = ConfigHttp::new(
            "",
            12_345,
            || false,
            move |line| captured.lock().unwrap().push(line.to_owned()),
            ignore_request,
        );
        assert!(!fixed_port.start_with(|_| Err::<FakeListener, _>(io::Error::other("bind"))));
        assert!(!fixed_port.running.load(Ordering::Acquire));

        let mut ephemeral = ConfigHttp::new("", 0, disconnected, ignore_log, ignore_request);
        assert!(!ephemeral.start_with(|_| Err::<FakeListener, _>(io::Error::other("bind"))));

        let captured = Arc::clone(&logs);
        let mut configure = ConfigHttp::new(
            "",
            0,
            || false,
            move |line| captured.lock().unwrap().push(line.to_owned()),
            ignore_request,
        );
        assert!(!configure.start_with(|_| {
            Ok(FakeListener {
                fail_configuration: true,
                ..FakeListener::default()
            })
        }));

        let captured = Arc::clone(&logs);
        let mut address = ConfigHttp::new(
            "",
            0,
            || false,
            move |line| captured.lock().unwrap().push(line.to_owned()),
            ignore_request,
        );
        assert!(!address.start_with(|_| {
            Ok(FakeListener {
                fail_address: true,
                ..FakeListener::default()
            })
        }));

        assert_eq!(
            logs.lock().unwrap().as_slice(),
            [
                "config page: could not bind 127.0.0.1",
                "config page: could not configure 127.0.0.1",
                "config page: could not read the bound address",
            ]
        );
    }

    #[test]
    fn a_listener_address_is_recorded_and_the_running_server_stops_cleanly() {
        let mut http = ConfigHttp::new("", 0, disconnected, ignore_log, ignore_request);
        let reply = Reply::new();
        ignore_request(
            ApiRequest {
                method: "GET".to_owned(),
                target: "/".to_owned(),
                body: String::new(),
            },
            reply.clone(),
        );
        reply.send("ignored");
        assert!(!disconnected());

        assert!(http.start_with(|_| Ok(FakeListener::default())));
        assert_eq!(http.port(), 43_210);
        assert!(http.running.load(Ordering::Acquire));

        http.stop();
        assert!(!http.running.load(Ordering::Acquire));
        assert_eq!(http.port(), 43_210);
    }

    #[test]
    fn accept_errors_never_hide_a_stop_or_spin_after_it() {
        let stopping = Arc::new(AtomicBool::new(true));
        serve(
            FakeListener {
                stop: Some(Arc::clone(&stopping)),
                ..FakeListener::default()
            },
            context(Arc::clone(&stopping)),
        );
        assert!(!stopping.load(Ordering::Acquire));

        let running = Arc::new(AtomicBool::new(true));
        let server_running = Arc::clone(&running);
        let thread = thread::spawn(move || serve(FakeListener::default(), context(server_running)));
        thread::sleep(ACCEPT_POLL_INTERVAL * 2);
        running.store(false, Ordering::Release);
        thread.join().unwrap();
    }

    #[test]
    fn request_read_errors_and_stop_without_a_thread_are_handled() {
        struct FailingReader;

        impl Read for FailingReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("synthetic read failure"))
            }
        }

        assert!(read_request(&mut FailingReader).is_none());

        let mut http = ConfigHttp::new("", 0, disconnected, ignore_log, ignore_request);
        http.running.store(true, Ordering::Release);
        http.stop();
        assert!(!http.running.load(Ordering::Acquire));
    }
}
