use anyhow::Result;
use hyper::{Body, Client, Method, Request};
use hyperlocal::{UnixClientExt, Uri};
use serde::{Deserialize, Serialize};

const DSTACK_SOCKET: &str = "/var/run/dstack.sock";

#[derive(Serialize)]
struct GetQuoteRequest {
    #[serde(rename = "reportData")]
    report_data: String,
}

#[derive(Deserialize, Debug)]
pub struct QuoteResponse {
    pub quote: String,
    pub event_log: String,
}

#[derive(Deserialize, Debug)]
#[allow(dead_code)]
pub struct InfoResponse {
    pub app_id: String,
    pub instance_id: String,
    pub app_name: Option<String>,
    pub tcb_info: TcbInfo,
}

#[derive(Deserialize, Debug)]
#[allow(dead_code)]
pub struct TcbInfo {
    pub mrtd: String,
    pub rtmr0: String,
    pub rtmr1: String,
    pub rtmr2: String,
    pub rtmr3: String,
}

pub async fn get_tdx_quote(report_data: &[u8; 64]) -> Result<QuoteResponse> {
    let client = Client::unix();
    let report_data_hex = format!("0x{}", hex::encode(report_data));

    let body = serde_json::to_string(&GetQuoteRequest {
        report_data: report_data_hex,
    })?;

    let uri: hyper::Uri = Uri::new(DSTACK_SOCKET, "/GetQuote").into();
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body))?;

    let resp = client.request(req).await?;
    let body_bytes = hyper::body::to_bytes(resp.into_body()).await?;
    let quote_resp: QuoteResponse = serde_json::from_slice(&body_bytes)?;

    Ok(quote_resp)
}

#[allow(dead_code)]
pub async fn get_info() -> Result<InfoResponse> {
    let client = Client::unix();
    let uri: hyper::Uri = Uri::new(DSTACK_SOCKET, "/Info").into();

    let resp = client.get(uri).await?;
    let body_bytes = hyper::body::to_bytes(resp.into_body()).await?;
    let info: InfoResponse = serde_json::from_slice(&body_bytes)?;

    Ok(info)
}

#[allow(dead_code)]
pub fn is_in_tee() -> bool {
    std::path::Path::new(DSTACK_SOCKET).exists()
}
