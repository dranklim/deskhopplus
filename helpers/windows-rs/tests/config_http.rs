// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use deskhop_helper::config_http::{CONFIG_PAGE, ConfigHttp};

fn ask(port: u16, method: &str, target: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let request = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

fn status(response: &str) -> &str {
    response.lines().next().unwrap()
}

fn body(response: &str) -> &str {
    response.split_once("\r\n\r\n").unwrap().1
}

#[test]
fn state_and_the_config_page_are_answered_without_the_board() {
    let connected = Arc::new(AtomicBool::new(true));
    let connected_out = Arc::clone(&connected);
    let mut http = ConfigHttp::new(
        "<html>the config page</html>",
        0,
        move || connected_out.load(Ordering::Relaxed),
        |_| {},
        |_, _| panic!("built-in routes must not reach the board"),
    );

    assert!(http.start());
    let port = http.port();
    assert_ne!(port, 0);
    assert!(http.idle_for(0));

    let state = ask(port, "GET", "/api/state");
    assert!(status(&state).contains("200 OK"));
    assert_eq!(body(&state), r#"{"connected":1}"#);

    connected.store(false, Ordering::Relaxed);
    let state = ask(port, "GET", "/api/state");
    assert_eq!(body(&state), r#"{"connected":0}"#);

    let page = ask(port, "GET", "/");
    assert!(status(&page).contains("200 OK"));
    assert_eq!(body(&page), "<html>the config page</html>");
}

#[test]
fn board_routes_use_the_handler_and_bad_routes_never_do() {
    let handed = Arc::new(AtomicUsize::new(0));
    let handed_out = Arc::clone(&handed);
    let mut http = ConfigHttp::new(
        "<html></html>",
        0,
        || false,
        |_| {},
        move |_, reply| {
            handed_out.fetch_add(1, Ordering::Relaxed);
            reply.send(r#"{"status":0,"value":[1,2,3]}"#);
        },
    );
    assert!(http.start());
    let port = http.port();

    let field = ask(port, "POST", "/api/field?id=77&value=1,2");
    assert!(status(&field).contains("200 OK"));
    assert_eq!(body(&field), r#"{"status":0,"value":[1,2,3]}"#);
    assert_eq!(handed.load(Ordering::Relaxed), 1);

    let service = ask(port, "POST", "/api/service?cmd=1");
    assert!(status(&service).contains("200 OK"));
    assert_eq!(body(&service), r#"{"status":0,"value":[1,2,3]}"#);
    assert_eq!(handed.load(Ordering::Relaxed), 2);

    assert!(status(&ask(port, "POST", "/api/service")).contains("400"));
    assert_eq!(handed.load(Ordering::Relaxed), 2);
    assert!(status(&ask(port, "GET", "/api/nothing")).contains("404"));
    assert!(status(&ask(port, "POST", "/api/field")).contains("400"));
    assert_eq!(handed.load(Ordering::Relaxed), 2);

    assert!(!http.close_asked());
    let close = ask(port, "POST", "/api/close");
    assert!(status(&close).contains("200 OK"));
    assert!(http.close_asked());
    assert_eq!(handed.load(Ordering::Relaxed), 2);
}

#[test]
fn an_unanswered_board_request_becomes_a_gateway_timeout() {
    let mut http = ConfigHttp::new("<html></html>", 0, || true, |_| {}, |_, _reply| {});
    assert!(http.start());

    let answer = ask(http.port(), "POST", "/api/field?id=1");
    assert!(status(&answer).contains("504 Gateway Timeout"));
    assert_eq!(
        body(&answer),
        r#"{"status":4,"detail":"no answer from the board"}"#
    );

    std::thread::sleep(Duration::from_millis(10));
    assert!(http.idle_for(5));
}

#[test]
fn the_compiled_page_is_the_generated_helper_page() {
    assert!(CONFIG_PAGE.starts_with("<!DOCTYPE html>"));
    assert!(CONFIG_PAGE.ends_with("</html>"));
    assert_eq!(CONFIG_PAGE.len(), 58_232);
}

#[test]
fn an_occupied_preferred_port_falls_back_to_loopback_and_start_is_idempotent() {
    let occupied = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let preferred = occupied.local_addr().unwrap().port();
    let mut http = ConfigHttp::new(
        "<html></html>",
        preferred,
        || false,
        |_| {},
        |_, _| unreachable!(),
    );

    assert!(http.start());
    assert_ne!(http.port(), preferred);
    let bound = http.port();
    assert!(http.start());
    assert_eq!(http.port(), bound);
}

#[test]
fn malformed_or_truncated_http_requests_close_without_reaching_the_board() {
    let handled = Arc::new(AtomicUsize::new(0));
    let handled_out = Arc::clone(&handled);
    let mut http = ConfigHttp::new(
        "<html></html>",
        0,
        || true,
        |_| {},
        move |_, _| {
            handled_out.fetch_add(1, Ordering::Relaxed);
        },
    );
    assert!(http.start());

    for request in [
        b"BAD\r\n\r\n".as_slice(),
        b"GET / HTTP/1.1\r\n".as_slice(),
        b"GET /\r\n\r\n".as_slice(),
        b"\xff\xfe /\r\n\r\n".as_slice(),
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", http.port())).unwrap();
        stream.write_all(request).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        assert!(answer.is_empty(), "a malformed request got: {answer:?}");
    }
    {
        let mut stream = TcpStream::connect(("127.0.0.1", http.port())).unwrap();
        let _ = stream.write_all(&vec![b'x'; 70_000]);
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        assert!(answer.is_empty());
    }
    assert_eq!(handled.load(Ordering::Relaxed), 0);
}

#[test]
fn a_handler_can_only_produce_one_reply_and_an_unstarted_server_stops_cleanly() {
    let mut http = ConfigHttp::new(
        "<html></html>",
        0,
        || true,
        |_| {},
        |_, reply| {
            reply.send(r#"{"status":0,"value":[1]}"#);
            reply.send(r#"{"status":0,"value":[2]}"#);
        },
    );
    http.stop();
    assert!(http.start());
    let answer = ask(http.port(), "POST", "/api/field?id=1");
    assert_eq!(body(&answer), r#"{"status":0,"value":[1]}"#);

    let unstarted = ConfigHttp::new("<html></html>", 0, || true, |_| {}, |_, _| {});
    drop(unstarted);
}
