//! Small `fetch` helpers for the HTTP API (same origin: the admin cookie goes along).

use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{RequestInit, Response};

/// What went wrong, in words for the user, and the HTTP status (0 when there was no answer).
#[derive(Clone, Debug)]
pub struct Failure {
    pub status: u16,
    pub text: String,
}

impl From<Failure> for String {
    fn from(f: Failure) -> Self {
        f.text
    }
}

fn failure(status: u16, text: &str) -> Failure {
    Failure {
        status,
        text: text.to_owned(),
    }
}

/// The server's answer as text, or a plain description of what went wrong.
pub async fn fetch(url: &str, init: &RequestInit) -> Result<String, Failure> {
    let window = web_sys::window().ok_or_else(|| failure(0, "no window"))?;
    let resp = JsFuture::from(window.fetch_with_str_and_init(url, init))
        .await
        .map_err(|_| failure(0, "Tonearm could not be reached"))?
        .dyn_into::<Response>()
        .map_err(|_| failure(0, "unexpected answer"))?;
    let text = match resp.text() {
        Ok(p) => JsFuture::from(p)
            .await
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default(),
        Err(_) => String::new(),
    };
    if resp.ok() {
        return Ok(text);
    }
    let text = text.trim();
    Err(Failure {
        status: resp.status(),
        text: if text.is_empty() {
            format!("the server answered {}", resp.status())
        } else {
            text.chars().take(300).collect()
        },
    })
}

/// [`fetch`], keeping only the words.
pub async fn fetch_text(url: &str, init: &RequestInit) -> Result<String, String> {
    fetch(url, init).await.map_err(String::from)
}

fn parse<T: DeserializeOwned>(text: &str) -> Result<T, Failure> {
    serde_json::from_str(text).map_err(|_| failure(0, "unexpected answer from the server"))
}

pub async fn get<T: DeserializeOwned>(url: &str) -> Result<T, Failure> {
    parse(&fetch(url, &RequestInit::new()).await?)
}

/// A request with `body`, sent as `content_type`.
pub fn post_init(content_type: &str, body: &JsValue) -> RequestInit {
    let headers = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &headers,
        &JsValue::from_str("Content-Type"),
        &JsValue::from_str(content_type),
    );
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_headers(&headers);
    init.set_body(body);
    init
}

/// `POST` a JSON body; the answer's text (empty for 204).
pub async fn post<B: Serialize>(url: &str, body: &B) -> Result<String, Failure> {
    let body = serde_json::to_string(body).map_err(|e| failure(0, &e.to_string()))?;
    fetch(
        url,
        &post_init("application/json", &JsValue::from_str(&body)),
    )
    .await
}

/// `POST` with no body (an action named by the address alone).
pub async fn post_empty(url: &str) -> Result<String, Failure> {
    let init = RequestInit::new();
    init.set_method("POST");
    fetch(url, &init).await
}

/// `POST` a JSON body and read a JSON answer.
pub async fn post_for<B: Serialize, T: DeserializeOwned>(
    url: &str,
    body: &B,
) -> Result<T, Failure> {
    parse(&post(url, body).await?)
}

/// A path segment, percent-encoded.
pub fn seg(s: &str) -> String {
    js_sys::encode_uri_component(s)
        .as_string()
        .unwrap_or_default()
}
