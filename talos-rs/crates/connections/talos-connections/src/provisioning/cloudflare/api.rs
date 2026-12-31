use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use ::cloudflare::framework::endpoint::{spec::EndpointSpec, RequestBody};
use reqwest::{header, Client, Method, RequestBuilder, StatusCode};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;

use super::{invalid, transient, ProviderError, Result};

const MAX_BYTES: usize = 1024 * 1024;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Purpose {
    Activation,
    Cleanup,
}

#[derive(Default)]
struct Budget {
    recent: VecDeque<(Instant, Purpose)>,
    pause: Option<Instant>,
}

impl Budget {
    // The lifecycle budget counts operations. Also bound actual HTTP requests
    // (including every inventory page) and reserve 60/minute for retirement.
    fn admit(&mut self, purpose: Purpose) -> Result<()> {
        let now = Instant::now();
        if let Some(left) = self
            .pause
            .and_then(|until| until.checked_duration_since(now))
        {
            return Err(ProviderError::RateLimited {
                retry_after_secs: left.as_secs() + 1,
            });
        }
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= 180
            || (purpose == Purpose::Activation
                && self
                    .recent
                    .iter()
                    .filter(|(_, kind)| *kind == purpose)
                    .count()
                    >= 120)
        {
            return Err(ProviderError::Transient(
                "Cloudflare request budget exhausted.".into(),
            ));
        }
        self.recent.push_back((now, purpose));
        Ok(())
    }
}

pub(super) struct Api {
    pub(super) base_url: String,
    client: Client,
    budget: Mutex<Budget>,
}

#[derive(Deserialize)]
struct Envelope {
    success: bool,
    errors: Vec<Value>,
    result: Value,
    result_info: Option<Page>,
}

#[derive(Deserialize)]
struct Page {
    page: usize,
    count: usize,
    total_count: usize,
    total_pages: Option<usize>,
}

impl Api {
    pub(super) fn new(token: String) -> Result<Self> {
        if token.is_empty() || token.len() > 4096 || !token.bytes().all(|c| c.is_ascii_graphic()) {
            return Err(invalid());
        }
        let mut auth =
            header::HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| invalid())?;
        auth.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, auth);
        let client = Client::builder()
            .default_headers(headers)
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| invalid())?;
        Ok(Self {
            client,
            budget: Mutex::default(),
            base_url: "https://api.cloudflare.com/client/v4".into(),
        })
    }

    pub(super) fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client
            .request(method, format!("{}/{path}", self.base_url))
    }

    // Reuse the SDK request specifications. Its response types omit DNS
    // comments and its client does not expose Retry-After on rejection.
    pub(super) fn endpoint(&self, spec: impl EndpointSpec) -> Result<RequestBuilder> {
        let mut path = spec.path();
        if let Some(query) = spec.query() {
            path.push('?');
            path.push_str(&query);
        }
        let req = self.request(spec.method(), &path);
        match spec.body() {
            Some(RequestBody::Json(body)) => Ok(req
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)),
            None => Ok(req),
            _ => Err(invalid()),
        }
    }

    async fn send(
        &self,
        request: RequestBuilder,
        purpose: Purpose,
    ) -> Result<(StatusCode, Envelope)> {
        self.budget
            .lock()
            .expect("Cloudflare budget")
            .admit(purpose)?;
        let mut response = request.send().await.map_err(|_| transient())?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let secs = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|h| h.to_str().ok())
                .and_then(|s| {
                    s.parse().ok().or_else(|| {
                        let date = httpdate::parse_http_date(s).ok()?;
                        Some(
                            date.duration_since(SystemTime::now())
                                .unwrap_or_default()
                                .as_secs()
                                + 1,
                        )
                    })
                })
                .unwrap_or(60u64)
                .clamp(1, i32::MAX as u64);
            let mut budget = self.budget.lock().expect("Cloudflare budget");
            budget.pause = budget
                .pause
                .max(Some(Instant::now() + Duration::from_secs(secs)));
            return Err(ProviderError::RateLimited {
                retry_after_secs: secs,
            });
        }
        if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
            return Err(transient());
        }
        if !status.is_success() && status != StatusCode::NOT_FOUND {
            return Err(ProviderError::Permanent(format!(
                "Cloudflare rejected request ({}).",
                status.as_u16()
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| transient())? {
            if bytes.len() + chunk.len() > MAX_BYTES {
                return Err(transient());
            }
            bytes.extend_from_slice(&chunk);
        }
        let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| transient())?;
        Ok((status, envelope))
    }

    async fn checked(&self, request: RequestBuilder, purpose: Purpose) -> Result<Envelope> {
        let (status, envelope) = self.send(request, purpose).await?;
        if !status.is_success() || !envelope.success || !envelope.errors.is_empty() {
            return Err(transient());
        }
        Ok(envelope)
    }

    pub(super) async fn dns_by_id<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>> {
        let (status, envelope) = self
            .send(self.request(Method::GET, path), Purpose::Cleanup)
            .await?;
        if status == StatusCode::NOT_FOUND
            && !envelope.success
            && envelope.result.is_null()
            && matches!(envelope.errors.as_slice(), [error] if error["code"] == 81044)
        {
            return Ok(None);
        }
        if !status.is_success() || !envelope.success || !envelope.errors.is_empty() {
            return Err(transient());
        }
        serde_json::from_value(envelope.result)
            .map(Some)
            .map_err(|_| transient())
    }

    pub(super) async fn one<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
        purpose: Purpose,
    ) -> Result<T> {
        serde_json::from_value(self.checked(request, purpose).await?.result)
            .map_err(|_| transient())
    }

    pub(super) async fn list<T: DeserializeOwned>(
        &self,
        purpose: Purpose,
        request: impl Fn(usize) -> Result<RequestBuilder>,
    ) -> Result<Vec<T>> {
        let mut all = Vec::new();
        let mut total = None;
        for page in 1..=100 {
            let response = self.checked(request(page)?, purpose).await?;
            let info = response.result_info.ok_or_else(transient)?;
            let items: Vec<T> = serde_json::from_value(response.result).map_err(|_| transient())?;
            if info.page != page
                || info.count != items.len()
                || items.len() > 100
                || total
                    .replace(info.total_count)
                    .is_some_and(|prev| prev != info.total_count)
            {
                return Err(transient());
            }
            all.extend(items);
            if all.len() == info.total_count {
                if info.total_pages.is_some_and(|pages| pages.max(1) != page) {
                    return Err(transient());
                }
                return Ok(all);
            }
            if info.count == 0 || all.len() > info.total_count {
                return Err(transient());
            }
        }
        Err(transient())
    }
}
