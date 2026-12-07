//! Ask bar networking: currency rates (ECB data via frankfurter.app, no key)
//! and Ask / Translate with the user's own key for Gemini, ChatGPT (OpenAI) or
//! Claude (Anthropic). Every provider streams server-sent events, so text flows
//! into the notch as it is generated. Every reply is posted as `WM_APP_ASK`.

use crate::sys;
use windows::core::HSTRING;

pub struct Reply {
    /// Which question this answers; stale replies are dropped.
    pub gen: u64,
    pub text: String,
    /// Append to the current answer (streaming) instead of replacing it.
    pub append: bool,
    pub done: bool,
    pub err: bool,
}

fn post(gen: u64, text: String, append: bool, done: bool, err: bool) {
    sys::post(sys::WM_APP_ASK, Reply { gen, text, append, done, err });
}

fn client() -> Option<windows::Web::Http::HttpClient> {
    let c = windows::Web::Http::HttpClient::new().ok()?;
    if let Ok(h) = c.DefaultRequestHeaders() {
        let _ = h.UserAgent().and_then(|ua| ua.TryParseAdd(&HSTRING::from(format!("Perch/{} (Windows)", env!("CARGO_PKG_VERSION")))));
    }
    Some(c)
}

/// Google Cloud (Vertex AI) express-mode API keys start with "AQ.".
fn vertex(key: &str) -> bool {
    key.trim().starts_with("AQ.")
}

fn vertex_base() -> String {
    std::env::var("ISLET_VERTEX_BASE").unwrap_or_else(|_| "https://aiplatform.googleapis.com".into())
}

/// "100 USD" → "1,612,345 IDR" (rates published daily by the European Central Bank).
pub fn currency(gen: u64, amount: f64, from: String, to: String) {
    std::thread::spawn(move || {
        sys::com_mta();
        let res = (|| -> Option<(f64, String)> {
            let url = format!("https://api.frankfurter.app/latest?amount={amount}&from={from}&to={to}");
            let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(url)).ok()?;
            let body = client()?.GetStringAsync(&uri).ok()?.join().ok()?.to_string();
            let v: serde_json::Value = serde_json::from_str(&body).ok()?;
            Some((v["rates"][&to].as_f64()?, v["date"].as_str().unwrap_or("").to_string()))
        })();
        match res {
            Some((v, date)) => post(gen, format!("{} {to}\n{} {from} · ECB rate {date}", crate::calc::fmt(v), crate::calc::fmt(amount)), false, true, false),
            None => post(gen, format!("Couldn't convert {from} to {to}. Check the codes (e.g. USD, EUR, IDR) and your connection."), false, true, true),
        }
    });
}

// ---------------- providers ----------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider {
    Gemini,
    OpenAi,
    Claude,
}

pub const PROVIDERS: [Provider; 3] = [Provider::Gemini, Provider::OpenAi, Provider::Claude];

/// Kept for older callers: Gemini's default.
pub const DEFAULT_MODEL: &str = "gemini-2.5-flash";

impl Provider {
    pub fn from_index(i: u8) -> Provider {
        PROVIDERS[(i as usize).min(2)]
    }
    pub fn index(self) -> u8 {
        PROVIDERS.iter().position(|p| *p == self).unwrap_or(0) as u8
    }
    pub fn name(self) -> &'static str {
        match self {
            Provider::Gemini => "Gemini",
            Provider::OpenAi => "ChatGPT",
            Provider::Claude => "Claude",
        }
    }
    pub fn default_model(self) -> &'static str {
        match self {
            Provider::Gemini => DEFAULT_MODEL,
            Provider::OpenAi => "gpt-5",
            Provider::Claude => "claude-opus-5-5",
        }
    }
    /// ponytail: dev-only knobs (ISLET_GEMINI_BASE / ISLET_OPENAI_BASE / ISLET_CLAUDE_BASE) point Ask at local stand-ins for tests.
    fn base(self) -> String {
        let (var, real) = match self {
            Provider::Gemini => ("ISLET_GEMINI_BASE", "https://generativelanguage.googleapis.com"),
            Provider::OpenAi => ("ISLET_OPENAI_BASE", "https://api.openai.com"),
            Provider::Claude => ("ISLET_CLAUDE_BASE", "https://api.anthropic.com"),
        };
        std::env::var(var).unwrap_or_else(|_| real.into())
    }
    fn stream_url(self, model: &str, key: &str) -> String {
        match self {
            // Google Cloud (Vertex AI) express keys ("AQ.…") use Vertex's endpoint; same body.
            Provider::Gemini if vertex(key) => format!("{}/v1/publishers/google/models/{model}:streamGenerateContent?alt=sse", vertex_base()),
            Provider::Gemini => format!("{}/v1beta/models/{model}:streamGenerateContent?alt=sse", self.base()),
            Provider::OpenAi => format!("{}/v1/chat/completions", self.base()),
            Provider::Claude => format!("{}/v1/messages", self.base()),
        }
    }
    fn check_url(self, key: &str) -> String {
        match self {
            Provider::Gemini if vertex(key) => format!("{}/v1/publishers/google/models/{}", vertex_base(), self.default_model()),
            Provider::Gemini => format!("{}/v1beta/models?pageSize=1", self.base()),
            Provider::OpenAi | Provider::Claude => format!("{}/v1/models", self.base()),
        }
    }
    /// Auth headers. Keys always travel in headers, never in the URL (Vertex accepts the same header).

    fn headers(self, key: &str) -> Vec<(&'static str, String)> {
        match self {
            Provider::Gemini => vec![("x-goog-api-key", key.into())],
            Provider::OpenAi => vec![("Authorization", format!("Bearer {key}"))],
            Provider::Claude => vec![("x-api-key", key.into()), ("anthropic-version", "2026-10-21".into())],
        }
    }
}

fn system_prompt(translate_to: Option<&str>) -> String {
    match translate_to {
        Some(t) => format!(
            "You translate text. Detect the language of the user's message and translate it into {t}. \
             If it is already in {t}, translate it into English instead. Reply with only the translation, no notes."
        ),
        None => format!(
            "You are {}, a helpful assistant living in a small notch at the top of a Windows PC. \
             Answer directly and briefly (under 120 words unless asked for more). Plain text only: no markdown, \
             no headings, no bullet symbols.",
            crate::APP_NAME
        ),
    }
}

/// Claude models that take the server-side refusal fallback and `effort`.
fn claude_current(model: &str) -> bool {
    ["claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-5", "claude-fable-5-2", "claude-fable-5-1"].contains(&model)
}

/// Request body for one question, per provider.
pub fn request_body(p: Provider, model: &str, prompt: &str, translate_to: Option<&str>) -> String {
    let system = system_prompt(translate_to);
    match p {
        Provider::Gemini => serde_json::json!({
            "systemInstruction": { "parts": [{ "text": system }] },
            "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
            "generationConfig": { "maxOutputTokens": 1024 }
        }),
        Provider::OpenAi => serde_json::json!({
            "model": model,
            "stream": true,
            "messages": [{ "role": "system", "content": system }, { "role": "user", "content": prompt }]
        }),
        Provider::Claude => {
            let mut b = serde_json::json!({
                "model": model,
                "max_tokens": 16000,
                "stream": true,
                "system": system,
                "messages": [{ "role": "user", "content": prompt }]
            });
            if claude_current(model) {
                // Short chat answers: low effort keeps replies quick. On a policy decline the
                // API re-runs the request on a fallback model instead of stopping.
                b["output_config"] = serde_json::json!({ "effort": "low" });
                b["fallbacks"] = serde_json::json!("default");
            }
            b
        }
    }
    .to_string()
}

pub enum Piece {
    Text(String),
    /// The model declined to answer (Claude `stop_reason: "refusal"`).
    Refusal,
    Error(String),
}

/// Split complete SSE events off `buf`: (their `data:` payloads, unconsumed tail).
pub fn sse_data(buf: &str) -> (Vec<String>, String) {
    let mut out = Vec::new();
    let mut rest = buf;
    while let Some(end) = rest.find("\n\n").or_else(|| rest.find("\r\n\r\n")) {
        let (event, tail) = rest.split_at(end);
        rest = tail.trim_start_matches(['\r', '\n']);
        for line in event.lines() {
            if let Some(d) = line.strip_prefix("data:") {
                out.push(d.trim().to_string());
            }
        }
    }
    (out, rest.to_string())
}

/// What one event payload carries, per provider.
pub fn pieces(p: Provider, data: &str) -> Vec<Piece> {
    if data == "[DONE]" {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else { return Vec::new() };
    if let Some(m) = v["error"]["message"].as_str() {
        return vec![Piece::Error(m.to_string())];
    }
    match p {
        Provider::Gemini => v["candidates"][0]["content"]["parts"]
            .as_array()
            .map(|parts| parts.iter().filter_map(|x| x["text"].as_str()).map(|t| Piece::Text(t.to_string())).collect())
            .unwrap_or_default(),
        Provider::OpenAi => v["choices"][0]["delta"]["content"].as_str().map(|t| vec![Piece::Text(t.to_string())]).unwrap_or_default(),
        Provider::Claude => match v["type"].as_str() {
            Some("content_block_delta") if v["delta"]["type"] == "text_delta" => v["delta"]["text"].as_str().map(|t| vec![Piece::Text(t.to_string())]).unwrap_or_default(),
            Some("message_delta") if v["delta"]["stop_reason"] == "refusal" => vec![Piece::Refusal],
            _ => Vec::new(), // thinking deltas, pings, block starts/stops
        },
    }
}

/// Ask (or translate, when `translate_to` is set) and stream the answer.
pub fn ask(gen: u64, p: Provider, key: String, model: String, prompt: String, translate_to: Option<String>) {
    std::thread::spawn(move || {
        sys::com_mta();
        if let Err(msg) = stream(gen, p, &key, &model, &prompt, translate_to.as_deref()) {
            post(gen, msg, false, true, true);
        }
    });
}

fn stream(gen: u64, p: Provider, key: &str, model: &str, prompt: &str, translate_to: Option<&str>) -> Result<(), String> {
    use windows::Storage::Streams::{DataReader, InputStreamOptions, UnicodeEncoding};
    use windows::Web::Http::*;
    let name = p.name();
    let offline = |_| format!("Couldn't reach {name}. Check your connection.");
    let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(p.stream_url(model, &key))).map_err(|_| "Bad model name".to_string())?;
    let req = HttpRequestMessage::Create(&HttpMethod::Post().map_err(offline)?, &uri).map_err(offline)?;
    let body = HttpStringContent::CreateFromStringWithEncodingAndMediaType(&HSTRING::from(request_body(p, model, prompt, translate_to)), UnicodeEncoding::Utf8, &HSTRING::from("application/json")).map_err(offline)?;
    req.SetContent(&body).map_err(offline)?;
    let h = req.Headers().map_err(offline)?;
    for (k, v) in p.headers(key) {
        h.Append(&HSTRING::from(k), &HSTRING::from(v)).map_err(offline)?;
    }
    if p == Provider::Claude && claude_current(model) {
        h.Append(&HSTRING::from("anthropic-beta"), &HSTRING::from("server-side-fallback-2026-07-01")).map_err(offline)?;
    }
    let c = client().ok_or("Couldn't start a connection")?;
    let resp = c.SendRequestWithOptionAsync(&req, HttpCompletionOption::ResponseHeadersRead).map_err(offline)?.join().map_err(offline)?;
    let status = resp.StatusCode().map(|s| s.0).unwrap_or(0);
    let content = resp.Content().map_err(offline)?;
    if status != 200 {
        let text = content.ReadAsStringAsync().ok().and_then(|o| o.join().ok()).map(|h| h.to_string()).unwrap_or_default();
        let msg = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["error"]["message"].as_str().map(str::to_string));
        return Err(match status {
            400 | 401 | 403 => format!("{name} refused the request: {}", msg.unwrap_or_else(|| "check the key in Settings → Ask".into())),
            404 => format!("{name} has no model \"{model}\". Pick another in Settings → Ask."),
            429 => format!("{name} is rate-limiting this key. Try again in a moment."),
            _ => msg.unwrap_or_else(|| format!("{name} error {status}")),
        });
    }
    let input = content.ReadAsInputStreamAsync().map_err(offline)?.join().map_err(offline)?;
    let reader = DataReader::CreateDataReader(&input).map_err(offline)?;
    reader.SetInputStreamOptions(InputStreamOptions::Partial).map_err(offline)?;
    let (mut bytes, mut pending, mut any) = (Vec::<u8>::new(), String::new(), false);
    let handle = |data: Vec<String>, any: &mut bool| -> Result<(), String> {
        for d in data {
            for piece in pieces(p, &d) {
                match piece {
                    Piece::Text(t) => {
                        *any = true;
                        post(gen, t, true, false, false);
                    }
                    Piece::Refusal => return Err(format!("{name} declined to answer that.")),
                    Piece::Error(m) => return Err(format!("{name}: {m}")),
                }
            }
        }
        Ok(())
    };
    loop {
        let n = reader.LoadAsync(8192).map_err(offline)?.join().map_err(offline)?;
        if n == 0 {
            break;
        }
        let mut chunk = vec![0u8; n as usize];
        reader.ReadBytes(&mut chunk).map_err(offline)?;
        bytes.extend_from_slice(&chunk);
        // Only decode up to the last complete UTF-8 character.
        let valid = match std::str::from_utf8(&bytes) {
            Ok(_) => bytes.len(),
            Err(e) => e.valid_up_to(),
        };
        pending.push_str(std::str::from_utf8(&bytes[..valid]).unwrap_or(""));
        bytes.drain(..valid);
        let (data, rest) = sse_data(&pending);
        pending = rest;
        handle(data, &mut any)?;
    }
    let (data, _) = sse_data(&(pending + "\n\n"));
    handle(data, &mut any)?;
    if any {
        post(gen, String::new(), true, true, false);
        Ok(())
    } else {
        Err(format!("{name} sent an empty answer. Try rephrasing."))
    }
}

/// Settings: check a freshly pasted key with one cheap request. Posts WM_APP_KEYCHECK (Box<String>).
pub fn check_key(p: Provider, key: String) {
    std::thread::spawn(move || {
        sys::com_mta();
        let name = p.name();
        let verdict = (|| -> String {
            let Some(c) = client() else { return "Couldn't start a connection".into() };
            let Ok(uri) = windows::Foundation::Uri::CreateUri(&HSTRING::from(p.check_url(&key))) else { return "?".into() };
            let Ok(m) = windows::Web::Http::HttpMethod::Get() else { return "?".into() };
            let Ok(req) = windows::Web::Http::HttpRequestMessage::Create(&m, &uri) else { return "?".into() };
            if let Ok(h) = req.Headers() {
                for (k, v) in p.headers(&key) {
                    let _ = h.Append(&HSTRING::from(k), &HSTRING::from(v));
                }
            }
            match c.SendRequestAsync(&req).ok().and_then(|o| o.join().ok()).and_then(|r| r.StatusCode().ok()) {
                Some(s) if s.0 == 200 => format!("{name} key works ✓"),
                Some(s) if matches!(s.0, 400 | 401 | 403) => format!("{name} rejected this key"),
                Some(s) => format!("Couldn't verify the {name} key (HTTP {})", s.0),
                None => format!("Couldn't reach {name} — check your connection"),
            }
        })();
        sys::post(sys::WM_APP_KEYCHECK, verdict);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(p: Provider, buf: &str) -> (Vec<String>, String) {
        let (data, rest) = sse_data(buf);
        let t = data.iter().flat_map(|d| pieces(p, d)).filter_map(|x| if let Piece::Text(t) = x { Some(t) } else { None }).collect();
        (t, rest)
    }

    #[test]
    fn gemini_stream_is_split_into_texts() {
        let buf = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}\n\ndata: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]}}]}\n\ndata: {\"cand";
        let (t, rest) = texts(Provider::Gemini, buf);
        assert_eq!(t, vec!["Hel".to_string(), "lo".to_string()]);
        assert_eq!(rest, "data: {\"cand"); // partial event waits for more bytes
    }

    #[test]
    fn openai_stream_is_split_into_texts() {
        let buf = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" there\"}}]}\n\ndata: [DONE]\n\n";
        assert_eq!(texts(Provider::OpenAi, buf).0, vec!["Hi".to_string(), " there".to_string()]);
    }

    #[test]
    fn claude_stream_text_and_refusal() {
        let buf = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"text_delta\",\"text\":\"Paris\"}}\n\n";
        assert_eq!(texts(Provider::Claude, buf).0, vec!["Paris".to_string()], "thinking deltas are skipped");
        let refusal = pieces(Provider::Claude, "{\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"}}");
        assert!(matches!(refusal.as_slice(), [Piece::Refusal]));
        let err = pieces(Provider::Claude, "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}");
        assert!(matches!(err.as_slice(), [Piece::Error(m)] if m == "Overloaded"));
    }

    #[test]
    fn bodies_carry_prompt_model_and_mode() {
        let g: serde_json::Value = serde_json::from_str(&request_body(Provider::Gemini, "gemini-2.5-flash", "hola", Some("English"))).unwrap();
        assert_eq!(g["contents"][0]["parts"][0]["text"], "hola");
        assert!(g["systemInstruction"]["parts"][0]["text"].as_str().unwrap().contains("into English"));
        let o: serde_json::Value = serde_json::from_str(&request_body(Provider::OpenAi, "gpt-5", "hi", None)).unwrap();
        assert_eq!((o["model"].as_str(), o["stream"].as_bool()), (Some("gpt-5"), Some(true)));
        assert_eq!(o["messages"][1]["content"], "hi");
        let c: serde_json::Value = serde_json::from_str(&request_body(Provider::Claude, "claude-opus-5-5", "hi", None)).unwrap();
        assert_eq!(c["model"], "claude-opus-5-5");
        assert!(c["system"].as_str().unwrap().contains(crate::APP_NAME));
        assert_eq!(c["messages"][0]["content"], "hi");
        assert_eq!(c["output_config"]["effort"], "low");
        assert_eq!(c["fallbacks"], "default");
        assert!(c.get("thinking").is_none() && c.get("temperature").is_none(), "no params this model rejects");
        let old: serde_json::Value = serde_json::from_str(&request_body(Provider::Claude, "claude-haiku-4-5", "hi", None)).unwrap();
        assert!(old.get("fallbacks").is_none() && old.get("output_config").is_none(), "older models get a plain request");
    }

    #[test]
    fn keys_go_in_headers() {
        assert_eq!(Provider::OpenAi.headers("k")[0], ("Authorization", "Bearer k".to_string()));
        let c = Provider::Claude.headers("k");
        assert!(c.contains(&("x-api-key", "k".to_string())) && c.contains(&("anthropic-version", "2026-10-21".to_string())));
        assert!(!Provider::Gemini.stream_url("m", "k").contains("key="));
        assert!(Provider::Gemini.stream_url("m", "AQ.abc").starts_with("https://aiplatform.googleapis.com/v1/publishers/google/models/m:"));
        assert!(!Provider::Gemini.stream_url("m", "AQ.abc").contains("AQ."), "the key never goes in the URL");
    }
}
