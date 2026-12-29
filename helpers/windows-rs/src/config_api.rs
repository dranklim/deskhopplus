// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::fmt::Write;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ApiRequest {
    pub method: String,
    pub target: String,
    pub body: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ApiActionKind {
    Page,
    State,
    Close,
    Read,
    Write,
    Save,
    Service,
    Trace,
    #[default]
    NotFound,
    BadRequest,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ApiAction {
    pub kind: ApiActionKind,
    pub id: u8,
    pub half: u8,
    pub value: Vec<u8>,
    pub detail: String,
}

pub fn config_api_parse(request: &ApiRequest) -> ApiAction {
    let (path, query) = request
        .target
        .split_once('?')
        .map_or((request.target.as_str(), ""), |(path, query)| (path, query));

    match (request.method.as_str(), path) {
        ("GET", "/") => ApiAction {
            kind: ApiActionKind::Page,
            ..ApiAction::default()
        },
        ("GET", "/api/state") => ApiAction {
            kind: ApiActionKind::State,
            ..ApiAction::default()
        },
        ("POST", "/api/close") => ApiAction {
            kind: ApiActionKind::Close,
            ..ApiAction::default()
        },
        ("POST", "/api/save") => ApiAction {
            kind: ApiActionKind::Save,
            ..ApiAction::default()
        },
        ("POST", "/api/service") => parse_service(query),
        ("POST", "/api/trace") => parse_trace(query),
        ("POST", "/api/field") => parse_field(query),
        _ => ApiAction::default(),
    }
}

pub fn config_api_parse_value(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() {
        return Some(Vec::new());
    }

    let mut value = Vec::new();
    for field in text.split(',') {
        if field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value.push(field.parse::<u8>().ok()?);
        if value.len() > crate::core::DH_CFG_VALUE_SLOT {
            return None;
        }
    }
    Some(value)
}

pub fn config_api_answer(status: u8, value: &[u8]) -> String {
    let mut answer = format!(r#"{{"status":{status},"value":["#);
    for (index, byte) in value.iter().enumerate() {
        if index != 0 {
            answer.push(',');
        }
        write!(&mut answer, "{byte}").expect("writing to a String cannot fail");
    }
    answer.push_str("]}");
    answer
}

pub fn config_api_state(connected: bool) -> String {
    format!(r#"{{"connected":{}}}"#, u8::from(connected))
}

pub fn config_api_refusal(detail: &str) -> String {
    let mut safe = String::with_capacity(detail.len());
    for character in detail.chars() {
        if matches!(character, '"' | '\\') {
            safe.push('_');
        } else {
            safe.push(character);
        }
    }
    format!(r#"{{"status":4,"detail":"{safe}"}}"#)
}

fn parse_field(query: &str) -> ApiAction {
    let id = match query_parameter(query, "id").and_then(parse_u8) {
        Some(id) => id,
        None => {
            return ApiAction {
                kind: ApiActionKind::BadRequest,
                detail: "no field id".into(),
                ..ApiAction::default()
            };
        }
    };

    match query_parameter(query, "value") {
        None => ApiAction {
            kind: ApiActionKind::Read,
            id,
            ..ApiAction::default()
        },
        Some(value) => match config_api_parse_value(value) {
            Some(value) => ApiAction {
                kind: ApiActionKind::Write,
                id,
                value,
                ..ApiAction::default()
            },
            None => ApiAction {
                kind: ApiActionKind::BadRequest,
                detail: "the value is not bytes".into(),
                ..ApiAction::default()
            },
        },
    }
}

fn parse_service(query: &str) -> ApiAction {
    let command = query_parameter(query, "cmd");
    if command.is_none_or(str::is_empty) {
        return bad_request("no service");
    }
    let command = command.unwrap();
    if !command.bytes().all(|byte| byte.is_ascii_digit()) {
        return bad_request("the service is not a number");
    }
    let command = command.parse::<u16>().ok().filter(|command| *command != 0);
    match command.and_then(|command| u8::try_from(command).ok()) {
        Some(command) => ApiAction {
            kind: ApiActionKind::Service,
            id: command,
            ..ApiAction::default()
        },
        None => bad_request("the service does not fit in a byte"),
    }
}

fn parse_trace(query: &str) -> ApiAction {
    let index = query_parameter(query, "index");
    let half = query_parameter(query, "half");
    if index.is_none_or(str::is_empty) || half.is_none_or(str::is_empty) {
        return bad_request("no trace record or half");
    }
    let index = index.unwrap();
    let half = half.unwrap();
    if !index.bytes().all(|byte| byte.is_ascii_digit()) {
        return bad_request("the trace record is not a number");
    }
    if !half.bytes().all(|byte| byte.is_ascii_digit()) {
        return bad_request("the trace half is not a number");
    }
    let (Some(index), Some(half)) = (parse_u8(index), parse_u8(half)) else {
        return bad_request("the trace record or half does not fit in a byte");
    };
    ApiAction {
        kind: ApiActionKind::Trace,
        id: index,
        half,
        ..ApiAction::default()
    }
}

fn bad_request(detail: &str) -> ApiAction {
    ApiAction {
        kind: ApiActionKind::BadRequest,
        detail: detail.into(),
        ..ApiAction::default()
    }
}

fn query_parameter<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

fn parse_u8(text: &str) -> Option<u8> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
