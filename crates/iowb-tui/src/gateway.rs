use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{Client, Method, Url, header::LOCATION, redirect::Policy};
use serde_json::Value;

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct GatewayError {
    pub status: Option<u16>,
    pub message: String,
    /// A mutation may have reached the gateway even though its response was
    /// lost or malformed. The caller must inspect current gateway state before
    /// offering a retry.
    pub outcome_unknown: bool,
}

impl GatewayError {
    fn local(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            outcome_unknown: false,
        }
    }

    fn response(status: u16, body: &Value, mutating: bool) -> Self {
        let message = body
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| body.get("error").and_then(Value::as_str))
            .or_else(|| {
                body.get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
            })
            .map(str::to_string)
            .unwrap_or_else(|| format!("IO-Gateway returned HTTP {status}"));
        Self {
            status: Some(status),
            message: if mutating && status >= 500 {
                format!(
                    "{message}. The mutation outcome may be unknown; inspect gateway state before retrying."
                )
            } else {
                message
            },
            outcome_unknown: mutating && status >= 500,
        }
    }

    fn uncertain(status: Option<u16>, message: impl Into<String>) -> Self {
        Self {
            status,
            message: format!(
                "{}. The mutation outcome may be unknown; inspect gateway state before retrying.",
                message.into()
            ),
            outcome_unknown: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GatewayReply {
    pub status: u16,
    pub body: Value,
    /// Session cookie is kept only in memory by the TUI.
    pub cookie: Option<String>,
}

#[derive(Clone)]
pub struct GatewayApi {
    http: Client,
    base: Url,
    cookie: Option<String>,
    admin_api_key: Option<String>,
}

impl GatewayApi {
    pub fn normalize_base_url(value: &str) -> Result<String, GatewayError> {
        let value = value.trim();
        if value.is_empty() {
            return Err(GatewayError::local("Enter an IO-Gateway service URL."));
        }
        let with_scheme = if value.contains("://") {
            value.to_string()
        } else {
            format!("http://{value}")
        };
        let mut url = Url::parse(&with_scheme)
            .map_err(|_| GatewayError::local("Enter a valid http:// or https:// URL."))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(GatewayError::local(
                "IO-Gateway URL must use http:// or https:// and must not contain credentials.",
            ));
        }
        let path = url.path().trim_end_matches('/').to_ascii_lowercase();
        for suffix in ["/api/anthropic", "/api/coding", "/api/paas"] {
            if path.ends_with(suffix) {
                let keep = url.path().len() - suffix.len();
                let root = url.path()[..keep].to_string();
                url.set_path(&root);
                break;
            }
        }
        url.set_query(None);
        url.set_fragment(None);
        let base = url.as_str().trim_end_matches('/').to_string();
        Ok(base)
    }

    pub fn new(
        base: &str,
        cookie: Option<String>,
        admin_api_key: Option<String>,
    ) -> Result<Self, GatewayError> {
        let normalized = Self::normalize_base_url(base)?;
        let base =
            Url::parse(&normalized).map_err(|_| GatewayError::local("Invalid IO-Gateway URL."))?;
        let http = Client::builder()
            // Admin cookies and API keys must never be forwarded to a redirect target.
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| {
                GatewayError::local(format!("Could not create HTTP client: {error}"))
            })?;
        Ok(Self {
            http,
            base,
            cookie: cookie.filter(|value| !value.trim().is_empty()),
            admin_api_key: admin_api_key.filter(|value| !value.trim().is_empty()),
        })
    }

    fn url(&self, path: &str, query: &[(String, String)]) -> Result<Url, GatewayError> {
        if !path.starts_with('/') || path.starts_with("//") || path.contains(['\r', '\n']) {
            return Err(GatewayError::local(
                "Use a path on the configured IO-Gateway host, starting with one slash.",
            ));
        }
        let mut base = self.base.clone();
        let base_path = base.path().trim_end_matches('/');
        base.set_path(&format!("{base_path}/"));
        let mut url = base
            .join(path.trim_start_matches('/'))
            .map_err(|_| GatewayError::local("Invalid IO-Gateway request path."))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(
                query
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str())),
            );
        }
        Ok(url)
    }

    fn request_builder(&self, method: Method, url: Url) -> reqwest::RequestBuilder {
        let mut request = self.http.request(method, url);
        if let Some(key) = &self.admin_api_key {
            request = request.bearer_auth(key).header("x-api-key", key);
        }
        if let Some(cookie) = &self.cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request
    }

    async fn finish(
        &self,
        response: reqwest::Response,
        mutating: bool,
    ) -> Result<GatewayReply, GatewayError> {
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get(LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let cookie = response
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .find_map(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if (300..400).contains(&status) {
            let target = location
                .as_deref()
                .and_then(|value| Url::parse(value).ok())
                .and_then(|url| url.host_str().map(str::to_string))
                .or_else(|| location.clone())
                .unwrap_or_else(|| "another address".into());
            let message = format!(
                "IO-Gateway redirected to {target} (HTTP {status}). Check the configured URL or sign-in proxy."
            );
            return Err(if mutating {
                GatewayError::uncertain(Some(status), message)
            } else {
                GatewayError {
                    status: Some(status),
                    message,
                    outcome_unknown: false,
                }
            });
        }
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                if mutating {
                    GatewayError::uncertain(
                        Some(status),
                        format!("IO-Gateway response failed: {error}"),
                    )
                } else {
                    GatewayError::local(format!("IO-Gateway response failed: {error}"))
                }
            })?;
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                let message = "IO-Gateway response is larger than the 8 MiB TUI limit.";
                return Err(if mutating {
                    GatewayError::uncertain(Some(status), message)
                } else {
                    GatewayError::local(message)
                });
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice::<Value>(&bytes).map_err(|error| {
                let text = String::from_utf8_lossy(&bytes);
                let message = if text.trim_start().starts_with('<') {
                    format!("IO-Gateway returned a web page instead of JSON (HTTP {status}).")
                } else {
                    format!("IO-Gateway returned invalid JSON (HTTP {status}): {error}")
                };
                if mutating && ((200..300).contains(&status) || status >= 500) {
                    GatewayError::uncertain(Some(status), message)
                } else {
                    GatewayError {
                        status: Some(status),
                        message,
                        outcome_unknown: false,
                    }
                }
            })?
        };
        if !(200..300).contains(&status) {
            return Err(GatewayError::response(status, &body, mutating));
        }
        Ok(GatewayReply {
            status,
            body,
            cookie,
        })
    }

    pub async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(String, String)],
        body: Option<Value>,
    ) -> Result<GatewayReply, GatewayError> {
        let url = self.url(path, query)?;
        let mutating = method != Method::GET;
        let mut request = self.request_builder(method, url);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|error| {
            let message = format!("IO-Gateway request failed: {error}");
            if mutating {
                if error.is_connect() {
                    GatewayError::local(message)
                } else {
                    GatewayError::uncertain(None, message)
                }
            } else {
                GatewayError::local(message)
            }
        })?;
        self.finish(response, mutating).await
    }

    pub async fn request_form(
        &self,
        method: Method,
        path: &str,
        query: &[(String, String)],
        form: &[(String, String)],
    ) -> Result<GatewayReply, GatewayError> {
        let url = self.url(path, query)?;
        let mutating = method != Method::GET;
        let response = self
            .request_builder(method, url)
            .form(form)
            .send()
            .await
            .map_err(|error| {
                let message = format!("IO-Gateway form request failed: {error}");
                if error.is_connect() {
                    GatewayError::local(message)
                } else {
                    GatewayError::uncertain(None, message)
                }
            })?;
        self.finish(response, mutating).await
    }

    pub async fn login(
        &self,
        otp: &str,
        admin_api_key: Option<&str>,
    ) -> Result<GatewayReply, GatewayError> {
        let url = self.url("/admin/login", &[])?;
        let mut form = vec![("otp", otp.trim())];
        if let Some(key) = admin_api_key.map(str::trim).filter(|key| !key.is_empty()) {
            form.push(("api_key", key));
        }
        let mut request = self.request_builder(Method::POST, url);
        // Login may be the first call with an admin key, so pass it only to this
        // configured host and keep the cookie returned in memory.
        if let Some(key) = admin_api_key.map(str::trim).filter(|key| !key.is_empty()) {
            request = request.bearer_auth(key).header("x-api-key", key);
        }
        let response =
            request.form(&form).send().await.map_err(|error| {
                GatewayError::local(format!("IO-Gateway login failed: {error}"))
            })?;
        self.finish(response, true).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn normalizes_service_urls_and_rejects_embedded_credentials() {
        assert_eq!(
            GatewayApi::normalize_base_url("gateway.example/api/anthropic?x=1").unwrap(),
            "http://gateway.example"
        );
        assert_eq!(
            GatewayApi::normalize_base_url("https://gateway.example/").unwrap(),
            "https://gateway.example"
        );
        assert!(GatewayApi::normalize_base_url("https://user:pass@gateway.example").is_err());
        assert!(GatewayApi::normalize_base_url("file:///tmp/gateway").is_err());
    }

    #[test]
    fn only_same_host_absolute_paths_are_accepted() {
        let api = GatewayApi::new("http://localhost:9000", None, None).unwrap();
        assert!(api.url("/admin/session", &[]).is_ok());
        assert!(api.url("//evil.example/admin/session", &[]).is_err());
        assert!(api.url("https://evil.example/admin/session", &[]).is_err());
    }

    #[test]
    fn gateway_routes_keep_a_reverse_proxy_base_path() {
        let api = GatewayApi::new("https://gateway.example/workbench/gateway", None, None).unwrap();
        assert_eq!(
            api.url("/admin/session", &[]).unwrap().as_str(),
            "https://gateway.example/workbench/gateway/admin/session"
        );
    }

    #[tokio::test]
    async fn a_lost_gateway_mutation_response_is_marked_uncertain() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let _ = socket.read(&mut request).await.unwrap();
            // The server received the mutation and closed without replying.
        });

        let api = GatewayApi::new(&format!("http://{address}"), None, None).unwrap();
        let error = api
            .request(
                Method::POST,
                "/admin/api-keys/revoke",
                &[],
                Some(serde_json::json!({"id":"key-1"})),
            )
            .await
            .unwrap_err();
        server.await.unwrap();
        assert!(error.outcome_unknown);
        assert!(
            error
                .message
                .contains("inspect gateway state before retrying")
        );
    }

    #[tokio::test]
    async fn a_connection_refused_before_a_mutation_is_not_marked_uncertain() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);

        let api = GatewayApi::new(&format!("http://{address}"), None, None).unwrap();
        let error = api
            .request(
                Method::POST,
                "/admin/api-keys/revoke",
                &[],
                Some(serde_json::json!({"id":"key-1"})),
            )
            .await
            .unwrap_err();
        assert!(!error.outcome_unknown);
    }

    #[test]
    fn gateway_server_errors_keep_mutation_outcomes_uncertain() {
        let error =
            GatewayError::response(502, &serde_json::json!({"message":"upstream failed"}), true);
        assert!(error.outcome_unknown);
        assert!(
            error
                .message
                .contains("inspect gateway state before retrying")
        );

        let rejected = GatewayError::response(400, &serde_json::json!({"error":"invalid"}), true);
        assert!(!rejected.outcome_unknown);
    }

    #[tokio::test]
    async fn gateway_request_keeps_workbench_auth_out_and_does_not_follow_redirects() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let size = socket.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..size]).to_ascii_lowercase();
            socket
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            request
        });
        let api = GatewayApi::new(&format!("http://{address}"), None, None).unwrap();
        let result = api
            .request(Method::GET, "/admin/session", &[], None)
            .await
            .unwrap_err();
        assert_eq!(result.status, Some(302));
        let request = server.await.unwrap();
        assert!(request.starts_with("get /admin/session http/1.1"));
        assert!(!request.contains("authorization: bearer"));
        assert!(!request.contains("workbench"));
    }

    #[tokio::test]
    async fn gateway_form_request_uses_url_encoding_and_only_gateway_auth() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            loop {
                let size = socket.read(&mut chunk).await.unwrap();
                if size == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..size]);
                if request
                    .windows(b"credit_id=grant+1".len())
                    .any(|window| window == b"credit_id=grant+1")
                {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                )
                .await
                .unwrap();
            request
        });
        let api = GatewayApi::new(
            &format!("http://{address}"),
            Some("gateway-session".into()),
            Some("gateway-key".into()),
        )
        .unwrap();
        let result = api
            .request_form(
                Method::POST,
                "/codex/rate-limit-reset-credit/consume",
                &[],
                &[
                    ("file_name".into(), "account/one.json".into()),
                    ("credit_id".into(), "grant 1".into()),
                ],
            )
            .await
            .unwrap();
        assert_eq!(result.status, 200);
        let request = server.await.unwrap();
        assert!(request.contains("post /codex/rate-limit-reset-credit/consume http/1.1"));
        assert!(request.contains("content-type: application/x-www-form-urlencoded"));
        assert!(request.contains("cookie: gateway-session"));
        assert!(request.contains("authorization: bearer gateway-key"));
        assert!(request.contains("file_name=account%2fone.json"));
        assert!(request.contains("credit_id=grant+1"));
        assert!(!request.contains("workbench"));
    }
}
