use operator_ipc::{
    DEFAULT_MAX_IN_FLIGHT_BODY_BYTES, InFlightBodyBudget, LogicalHeader, PROTOCOL_VERSION,
    RequestFrame, RequestHeader, windows::WindowsEndpoint,
};
use std::{env, path::PathBuf, sync::Arc, time::Duration};

#[tokio::main]
async fn main() {
    let data = PathBuf::from(env::args().nth(1).expect("data-dir"));
    let method = env::args().nth(2).unwrap_or_else(|| "GET".into());
    let path = env::args().nth(3).unwrap_or_else(|| "/v1/workspaces".into());
    // Prefer env body so PowerShell cannot strip JSON quotes from argv.
    let body = env::var("LITECOWORK_SMOKE_BODY").unwrap_or_else(|_| {
        env::args().nth(4).unwrap_or_default()
    });

    let endpoint = match WindowsEndpoint::derive(&data) {
        Ok(endpoint) => endpoint,
        Err(error) => {
            eprintln!("derive_failed={error:?}");
            std::process::exit(2);
        }
    };
    let budget = Arc::new(
        InFlightBodyBudget::new(DEFAULT_MAX_IN_FLIGHT_BODY_BYTES).expect("body budget"),
    );
    let body_bytes = body.into_bytes();
    let mut headers = Vec::new();
    if method != "GET" && method != "HEAD" {
        headers.push(LogicalHeader {
            name: "content-type".into(),
            value: "application/json".into(),
        });
        headers.push(LogicalHeader {
            name: "idempotency-key".into(),
            value: env::var("LITECOWORK_SMOKE_IDEMPOTENCY_KEY").unwrap_or_else(|_| {
                format!("smoke-{}", std::process::id())
            }),
        });
    }
    if let Ok(workspace_id) = env::var("LITECOWORK_SMOKE_WORKSPACE_ID") {
        if !workspace_id.is_empty() {
            headers.push(LogicalHeader {
                name: "x-workspace-id".into(),
                value: workspace_id,
            });
        }
    }
    if let Ok(if_match) = env::var("LITECOWORK_SMOKE_IF_MATCH") {
        if !if_match.is_empty() {
            headers.push(LogicalHeader {
                name: "if-match".into(),
                value: if_match,
            });
        }
    }
    if let Ok(descriptor_revision) = env::var("LITECOWORK_SMOKE_DESCRIPTOR_REVISION") {
        if !descriptor_revision.is_empty() {
            headers.push(LogicalHeader {
                name: "x-agent-descriptor-revision".into(),
                value: descriptor_revision,
            });
        }
    }
    let frame = RequestFrame::new(
        RequestHeader {
            protocol_version: PROTOCOL_VERSION,
            request_id: format!("smoke-{}", std::process::id()),
            method,
            path_and_query: path,
            headers,
            body_length: body_bytes.len() as u64,
        },
        body_bytes,
        &budget,
    )
    .expect("frame");

    let mut conn = match endpoint.connect().await {
        Ok(conn) => conn,
        Err(error) => {
            eprintln!("connect_failed={error:?}");
            std::process::exit(3);
        }
    };
    if let Err(error) = conn.write_request(&frame).await {
        eprintln!("write_failed={error:?}");
        std::process::exit(4);
    }
    // Probe/OpenCode first-turn can exceed the default Operator read window.
    let read_secs = env::var("LITECOWORK_SMOKE_READ_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(120);
    let response = match tokio::time::timeout(Duration::from_secs(read_secs), conn.read_response(&budget))
        .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            eprintln!("read_failed={error:?}");
            std::process::exit(5);
        }
        Err(_) => {
            eprintln!("read_deadline");
            std::process::exit(6);
        }
    };
    println!(
        "status={} body={}",
        response.header.status,
        String::from_utf8_lossy(response.body())
    );
}
