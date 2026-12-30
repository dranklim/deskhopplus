// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::config_api::{
    ApiActionKind, ApiRequest, config_api_answer, config_api_parse, config_api_refusal,
    config_api_state,
};

fn request(method: &str, target: &str) -> ApiRequest {
    ApiRequest {
        method: method.into(),
        target: target.into(),
        body: String::new(),
    }
}

#[test]
fn fixed_routes_are_recognized_without_reaching_the_board() {
    assert_eq!(
        config_api_parse(&request("GET", "/")).kind,
        ApiActionKind::Page
    );
    assert_eq!(
        config_api_parse(&request("GET", "/api/state")).kind,
        ApiActionKind::State
    );
    assert_eq!(
        config_api_parse(&request("POST", "/api/close")).kind,
        ApiActionKind::Close
    );
    assert_eq!(
        config_api_parse(&request("POST", "/api/save")).kind,
        ApiActionKind::Save
    );
    assert_eq!(
        config_api_parse(&request("POST", "/nonsense")).kind,
        ApiActionKind::NotFound
    );
}

#[test]
fn field_requests_parse_reads_and_decimal_byte_values() {
    let read = config_api_parse(&request("POST", "/api/field?id=207"));
    assert_eq!(read.kind, ApiActionKind::Read);
    assert_eq!(read.id, 207);
    assert!(read.value.is_empty());

    let write = config_api_parse(&request("POST", "/api/field?id=17&value=5,0,0,0,0,0,0,0"));
    assert_eq!(write.kind, ApiActionKind::Write);
    assert_eq!(write.id, 17);
    assert_eq!(write.value, [5, 0, 0, 0, 0, 0, 0, 0]);

    let empty = config_api_parse(&request("POST", "/api/field?id=1&value="));
    assert_eq!(empty.kind, ApiActionKind::Write);
    assert!(empty.value.is_empty());
}

#[test]
fn service_and_trace_requests_preserve_their_numeric_arguments() {
    let service = config_api_parse(&request("POST", "/api/service?cmd=4"));
    assert_eq!(service.kind, ApiActionKind::Service);
    assert_eq!(service.id, 4);

    let trace = config_api_parse(&request("POST", "/api/trace?index=255&half=1"));
    assert_eq!(trace.kind, ApiActionKind::Trace);
    assert_eq!(trace.id, 255);
    assert_eq!(trace.half, 1);
}

#[test]
fn malformed_requests_are_refused_with_specific_details() {
    let cases = [
        ("/api/field", "no field id"),
        ("/api/field?id=", "no field id"),
        ("/api/field?id=x", "the field id is not a number"),
        ("/api/field?id=+1", "the field id is not a number"),
        ("/api/field?id=300", "the field id does not fit in a byte"),
        ("/api/field?id=1&value=1,x", "the value is not bytes"),
        ("/api/field?id=1&value=256", "the value is not bytes"),
        (
            "/api/field?id=1&value=1,2,3,4,5,6,7,8,9",
            "the value is not bytes",
        ),
        ("/api/service", "no service"),
        ("/api/service?cmd=", "no service"),
        ("/api/service?cmd=x", "the service is not a number"),
        ("/api/service?cmd=0", "the service does not fit in a byte"),
        ("/api/service?cmd=300", "the service does not fit in a byte"),
        ("/api/trace?index=1", "no trace record or half"),
        ("/api/trace?half=1", "no trace record or half"),
        (
            "/api/trace?index=x&half=0",
            "the trace record is not a number",
        ),
        (
            "/api/trace?index=1&half=x",
            "the trace half is not a number",
        ),
        (
            "/api/trace?index=300&half=0",
            "the trace record or half does not fit in a byte",
        ),
    ];

    for (target, detail) in cases {
        let action = config_api_parse(&request("POST", target));
        assert_eq!(action.kind, ApiActionKind::BadRequest, "{target}");
        assert_eq!(action.detail, detail, "{target}");
    }
}

#[test]
fn responses_are_the_exact_json_shape_the_page_reads() {
    assert_eq!(
        config_api_answer(0, &[2, 5, 1]),
        r#"{"status":0,"value":[2,5,1]}"#
    );
    assert_eq!(config_api_answer(2, &[]), r#"{"status":2,"value":[]}"#);
    assert_eq!(config_api_state(true), r#"{"connected":1}"#);
    assert_eq!(config_api_state(false), r#"{"connected":0}"#);
    assert_eq!(
        config_api_refusal(r#"bad "thing" \ now"#),
        r#"{"status":4,"detail":"bad _thing_ _ now"}"#
    );
}
