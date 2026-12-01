use super::{ConfiguredRepo, PackageSummary, SearchResponse};
use reqwest::{
    header::{self, HeaderMap},
    Client, ClientBuilder, Method, RequestBuilder, Response, StatusCode,
};
use serde::{de::DeserializeOwned, Deserialize, Deserializer};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use url::Url;

mod identity;

const MAX_REDIRECTS: u32 = 21;
const API_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub(super) fn installability<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(Some(truthy(&Value::deserialize(d)?)))
}

#[derive(Deserialize)]
struct Envelope {
    status: i64,
    #[serde(default, alias = "message")]
    msg: Value,
    data: Option<Value>,
}

pub(super) struct ApiRequest {
    pub(super) client: Client,
    pub(super) request: RequestBuilder,
    same_origin_only: bool,
}

impl ApiRequest {
    pub(super) fn new(client: Client, request: RequestBuilder) -> Self {
        Self {
            client,
            request,
            same_origin_only: false,
        }
    }

    pub(super) fn same_origin_only(mut self) -> Self {
        self.same_origin_only = true;
        self
    }
}

pub(super) fn terminal_headers(request: RequestBuilder) -> RequestBuilder {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86-64",
        "aarch64" => "arm64",
        other => other,
    };
    request
        .header("terminal", "CLT")
        .header("terminal-platform", std::env::consts::OS)
        .header("terminal-arch", arch)
        .header("terminal-type", "Installed")
}

pub(super) async fn fetch<T: DeserializeOwned>(request: ApiRequest) -> Result<T, String> {
    fetch_optional(request)
        .await?
        .ok_or_else(|| "镜像列表数据缺失".into())
}

pub(super) async fn fetch_optional<T: DeserializeOwned>(
    request: ApiRequest,
) -> Result<Option<T>, String> {
    fetch_envelope(request).await?.success()
}

pub(super) async fn release_info(request: ApiRequest) -> Result<Option<Value>, String> {
    match lookup_release(request).await? {
        ReleaseLookup::Published(pkg) => Ok(Some(pkg)),
        ReleaseLookup::MissingArchitecture => Ok(None),
        ReleaseLookup::MissingPackage => Err("镜像未收录该软件包".into()),
    }
}

pub(super) enum ReleaseLookup {
    Published(Value),
    MissingArchitecture,
    MissingPackage,
}

pub(super) async fn lookup_release(request: ApiRequest) -> Result<ReleaseLookup, String> {
    let envelope = fetch_envelope(request).await?;
    if envelope.status == 10021 {
        return Ok(ReleaseLookup::MissingArchitecture);
    }
    if envelope.missing_package() {
        return Ok(ReleaseLookup::MissingPackage);
    }
    envelope
        .success()?
        .map(ReleaseLookup::Published)
        .ok_or_else(|| "镜像未返回发布信息".into())
}

async fn fetch_envelope(request: ApiRequest) -> Result<Envelope, String> {
    let response = send(request, API_TIMEOUT).await?;
    if !response.status().is_success() {
        return Err(format!(
            "镜像请求失败（HTTP {}）",
            response.status().as_u16()
        ));
    }
    // Check the business status before decoding the success payload.
    let body = response.bytes().await.map_err(|_| "未能完整读取镜像响应")?;
    serde_json::from_slice(&body).map_err(|error| {
        if error.is_data() {
            "镜像响应格式无效"
        } else {
            "镜像未返回有效 JSON"
        }
        .into()
    })
}

struct Follow {
    client: Client,
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    timeout: Duration,
    same_origin_only: bool,
}

impl Follow {
    fn new(api: ApiRequest, timeout: Duration) -> Result<Self, String> {
        let request = api.request.build().map_err(|_| "镜像请求构造失败")?;
        Ok(Self {
            client: api.client,
            method: request.method().clone(),
            url: request.url().clone(),
            headers: request.headers().clone(),
            body: request
                .body()
                .and_then(|body| body.as_bytes().map(<[u8]>::to_vec)),
            timeout: request.timeout().copied().unwrap_or(timeout),
            same_origin_only: api.same_origin_only,
        })
    }

    fn build(&self) -> Result<reqwest::Request, String> {
        let mut request = self
            .client
            .request(self.method.clone(), self.url.clone())
            .headers(self.headers.clone())
            .timeout(self.timeout);
        if let Some(body) = &self.body {
            request = request.body(body.clone());
        }
        request.build().map_err(|_| "镜像请求构造失败".into())
    }

    fn redirect(&mut self, status: StatusCode, next: Url) -> Result<(), String> {
        if is_https_downgrade(&self.url, &next)
            || (next.scheme() == "http" && self.url.host() != next.host())
        {
            return Err("镜像请求不能跳转到不安全的 HTTP 地址".into());
        }
        if self.url.origin() != next.origin() {
            if self.same_origin_only {
                return Err("认证请求不能跳转到其他来源".into());
            }
            self.client = client()?.clone();
        }
        let code = status.as_u16();
        let rewriting = ((code == 301 || code == 302) && self.method == Method::POST)
            || (code == 303 && self.method != Method::GET && self.method != Method::HEAD);
        if rewriting {
            self.method = Method::GET;
            self.body = None;
            let content: Vec<_> = self
                .headers
                .keys()
                .filter(|name| name.as_str().starts_with("content-"))
                .cloned()
                .collect();
            for name in content {
                self.headers.remove(name);
            }
        }
        self.headers.remove(header::HOST);
        strip_sensitive_headers(&mut self.headers, &self.url, &next);
        self.url = next;
        Ok(())
    }
}

pub(super) fn is_https_downgrade(current: &Url, next: &Url) -> bool {
    current.scheme() == "https" && next.scheme() == "http"
}

fn host_key(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_owned(),
        _ => String::new(),
    }
}

fn is_subdomain(candidate: &str, parent: &str) -> bool {
    candidate.len() > parent.len()
        && candidate.ends_with(parent)
        && candidate.as_bytes()[candidate.len() - parent.len() - 1] == b'.'
}

fn strips_credentials(current: &Url, next: &Url) -> bool {
    let downgrade = next.scheme() != current.scheme() && next.scheme() != "https";
    let cross_origin =
        host_key(next) != host_key(current) && !is_subdomain(&host_key(next), &host_key(current));
    downgrade || cross_origin
}

pub(super) fn strip_sensitive_headers(headers: &mut HeaderMap, current: &Url, next: &Url) {
    let redirect = strips_credentials(current, next);
    if !redirect && current.origin() == next.origin() {
        return;
    }
    if redirect {
        headers.remove(header::PROXY_AUTHORIZATION);
    }
    headers.remove(header::AUTHORIZATION);
    headers.remove(header::COOKIE);
}

fn location(response: &Response) -> Result<Option<Url>, String> {
    if !(300..400).contains(&response.status().as_u16()) {
        return Ok(None);
    }
    let Some(location) = response.headers().get(header::LOCATION) else {
        return Ok(None);
    };
    let location = location.to_str().map_err(|_| "镜像请求跳转地址无效")?;
    if location.is_empty() {
        return Ok(None);
    }
    let next = response
        .url()
        .join(location)
        .map_err(|_| "镜像请求跳转地址无效")?;
    if !matches!(next.scheme(), "http" | "https")
        || next.host().is_none()
        || !next.username().is_empty()
        || next.password().is_some()
    {
        return Err("镜像请求跳转地址无效".into());
    }
    Ok(Some(next))
}

pub(super) async fn send(request: ApiRequest, timeout: Duration) -> Result<Response, String> {
    let mut follow = Follow::new(request, timeout)?;
    let mut redirects = 0;
    loop {
        let response = follow
            .client
            .execute(follow.build()?)
            .await
            .map_err(|_| "无法连接镜像源或请求已超时".to_owned())?;
        let Some(next) = location(&response)? else {
            return Ok(response);
        };
        redirects += 1;
        if redirects > MAX_REDIRECTS {
            return Err("镜像请求跳转过多".into());
        }
        let status = response.status();
        drop(response);
        follow.redirect(status, next)?;
    }
}

impl Envelope {
    fn missing_package(&self) -> bool {
        self.status == -1
            && self.msg.as_str().is_some_and(|m| {
                m.starts_with("Package not Exist: ") || m.starts_with("软件包不存在：")
            })
    }

    fn success<T: DeserializeOwned>(self) -> Result<Option<T>, String> {
        if self.status != 200 {
            if self.missing_package() {
                return Err("镜像未收录该软件包".into());
            }
            return Err(format!("镜像请求失败（状态 {}）", self.status));
        }
        self.data
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "镜像返回的数据格式无效".into())
    }
}

pub(super) fn api_base(raw: &str) -> Result<Url, String> {
    let mut base = crate::config::mirror_base(raw)?;
    base.path_segments_mut()
        .map_err(|_| "无效的镜像路径")?
        .pop_if_empty()
        .push("v1")
        .push("");
    Ok(base)
}

pub(super) fn cookie(name: &str, value: &str) -> Result<header::HeaderValue, String> {
    if !value
        .bytes()
        .all(|b| matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e))
    {
        return Err("镜像登录凭据格式无效".into());
    }
    let mut h = header::HeaderValue::from_str(&format!("{name}={value}"))
        .map_err(|_| "镜像登录凭据格式无效")?;
    h.set_sensitive(true);
    Ok(h)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    auth_mode: String,
}

async fn fetch_auth_mode(client: &Client, base: &Url) -> Result<String, String> {
    let request = client
        .get(base.join("config").map_err(|_| "无效的配置地址")?)
        .header("terminal", "CLT");
    let config: Config = fetch(ApiRequest::new(client.clone(), request)).await?;
    Ok(config.auth_mode)
}

async fn auth_mode(client: &Client, base: &Url) -> Result<String, String> {
    // Only cache the anonymous mirror protocol, never identity-specific responses.
    static MODES: OnceLock<Mutex<HashMap<Url, (Instant, String)>>> = OnceLock::new();
    let modes = MODES.get_or_init(Mutex::default);
    if let Some((_, mode)) = modes
        .lock()
        .unwrap()
        .get(base)
        .filter(|(time, _)| time.elapsed() < Duration::from_secs(60))
    {
        return Ok(mode.clone());
    }
    let mode = fetch_auth_mode(client, base).await?;
    let mut entries = modes.lock().unwrap();
    entries.retain(|_, (time, _)| time.elapsed() < Duration::from_secs(60));
    entries.insert(base.clone(), (Instant::now(), mode.clone()));
    Ok(mode)
}

#[derive(Deserialize)]
struct Page {
    count: u64,
    packages: Vec<PackageSummary>,
}

fn client_builder() -> ClientBuilder {
    Client::builder().redirect(reqwest::redirect::Policy::none())
}

pub(super) fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            client_builder()
                .build()
                .map_err(|_| "无法初始化镜像连接".to_owned())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(super) async fn healthy(raw: &str) -> bool {
    let (Ok(base), Ok(client)) = (api_base(raw), client()) else {
        return false;
    };
    let (Ok(ping), Ok(config)) = (base.join("health/ping"), base.join("config")) else {
        return false;
    };
    let read = |url| async move {
        let request = client
            .get(url)
            .header("terminal", "CLT")
            .timeout(Duration::from_millis(500));
        let resp = send(
            ApiRequest::new(client.clone(), request),
            Duration::from_millis(500),
        )
        .await
        .ok()?;
        let status = resp.status();
        Some((status, resp.json::<Value>().await.ok()))
    };
    let (p, c) = tokio::join!(read(ping), read(config));
    match p {
        Some((s, Some(body))) if s.is_success() && body["status"] == 200 => true,
        Some((s, _)) if !s.is_success() && s != reqwest::StatusCode::NOT_FOUND => false,
        _ => c.is_some_and(|(s, b)| {
            s.is_success()
                && b.is_some_and(|v| {
                    v["data"]["ecmpBaseURL"]
                        .as_str()
                        .is_some_and(|url| !url.is_empty())
                })
        }),
    }
}

pub(super) async fn search(
    repo: &ConfiguredRepo,
    keyword: &str,
    page_num: u32,
    page_size: u32,
) -> Result<SearchResponse, String> {
    let num = page_num.to_string();
    let size = page_size.to_string();
    let request = get(
        repo,
        "packages",
        &[("pageNum", &num), ("pageSize", &size), ("keyword", keyword)],
    )
    .await?;
    let page: Page = fetch(request).await?;
    Ok(SearchResponse {
        count: page.count,
        packages: page.packages,
        page_num,
        page_size,
    })
}

pub(super) async fn mirror_client(
    repo: &ConfiguredRepo,
    base: &Url,
) -> Result<Option<Client>, String> {
    identity::client(repo, base).await
}

pub(super) async fn mirror_config<T: DeserializeOwned>(repo: &ConfiguredRepo) -> Result<T, String> {
    let base = api_base(&repo.url)?;
    let url = base.join("config").map_err(|_| "镜像配置地址无效")?;
    let dedicated = mirror_client(repo, &base).await?;
    let client = dedicated.unwrap_or(client()?.clone());
    let request = terminal_headers(client.get(url));
    fetch(ApiRequest::new(client, request)).await
}

pub(super) async fn get(
    repo: &ConfiguredRepo,
    route: &str,
    query: &[(&str, &str)],
) -> Result<ApiRequest, String> {
    let base = api_base(&repo.url)?;
    let mut url = base.join(route).map_err(|_| "无效的镜像接口地址")?;
    if url.origin() != base.origin() || !url.path().starts_with(base.path()) {
        return Err("接口不属于当前镜像源".into());
    }
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    let dedicated = mirror_client(repo, &base).await?;
    let client = match &dedicated {
        Some(client) => client.clone(),
        None => client()?.clone(),
    };
    let mut request = client.get(url);
    let token = repo.token.as_deref().filter(|v| !v.is_empty());
    let original = repo.original_token.as_deref().filter(|v| !v.is_empty());
    let credential = if let Some(original) = original {
        let mode = if dedicated.is_some() {
            fetch_auth_mode(&client, &base).await?
        } else {
            auth_mode(&client, &base).await?
        };
        match mode.as_str() {
            "gateway" => Some(("USER_TOKEN", original)),
            "oauth" => Some((
                "armory_token",
                token.ok_or("登录凭据缺失，请重新登录镜像源")?,
            )),
            _ => return Err("镜像返回了不支持的登录方式".into()),
        }
    } else {
        token.map(|t| ("armory_token", t))
    };
    if let Some((name, value)) = credential {
        request = request.header(header::COOKIE, cookie(name, value)?);
    }
    Ok(ApiRequest::new(client, terminal_headers(request)))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    pub(in crate::commands) fn mirror(
        replies: Vec<String>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            replies
                .into_iter()
                .map(|reply| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let request = BufReader::new(&stream)
                        .lines()
                        .map(Result::unwrap)
                        .take_while(|line| !line.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    stream.write_all(reply.as_bytes()).unwrap();
                    request
                })
                .collect()
        });
        (url, worker)
    }

    pub(in crate::commands) fn ok(data: Value) -> String {
        let body = serde_json::json!({"status":200,"data":data}).to_string();
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn requests_scoped_pages_with_the_current_cookie_and_preserves_unknowns() {
        tauri::async_runtime::block_on(async {
            use serde_json::json;
            for (mode, prefix, cookie, changed) in [
                (
                    "gateway",
                    "/mount",
                    "USER_TOKEN=original",
                    "USER_TOKEN=changed",
                ),
                ("oauth", "", "armory_token=token", "armory_token=changed"),
            ] {
                let page = ok(json!({"count":19,"packages":[
                    {"namespace":"n","name":"a","version":"1","installable":1},
                    {"namespace":"n","name":"b","version":"2","installable":0},
                    {"namespace":"n","name":"c","version":"3","installable":"1"},
                    {"namespace":"n","name":"d","version":"4","installable":null},
                    {"namespace":"n","name":"e","version":"5","installable":2},
                    {"namespace":"n","name":"f","version":null}
                ]}));
                let (base, server) = mirror(vec![ok(json!({"authMode":mode})), page.clone(), page]);
                let mut repo = ConfiguredRepo {
                    alias: None,
                    url: format!("{base}{prefix}/"),
                    token: Some("token".into()),
                    original_token: Some("original".into()),
                };
                let result = search(&repo, "@test/a & b", 2, 16).await.unwrap();
                assert_eq!(
                    (result.count, result.page_num, result.page_size),
                    (19, 2, 16)
                );
                assert_eq!(
                    result
                        .packages
                        .iter()
                        .map(|p| p.installable)
                        .collect::<Vec<_>>(),
                    [
                        Some(true),
                        Some(false),
                        Some(true),
                        Some(false),
                        Some(true),
                        None
                    ]
                );
                repo.token = Some("changed".into());
                repo.original_token = Some("changed".into());
                search(&repo, "", 1, 8).await.unwrap();
                let requests = server.join().unwrap();
                assert!(requests[0].starts_with(&format!("GET {prefix}/v1/config ")));
                assert!(!requests[0].to_lowercase().contains("cookie:"));
                assert!(!requests[0].to_lowercase().contains("terminal-platform:"));
                assert!(requests[1].starts_with(&format!(
                    "GET {prefix}/v1/packages?pageNum=2&pageSize=16&keyword=%40test%2Fa+%26+b "
                )));
                assert!(requests[1].contains(cookie));
                assert!(requests[1].to_lowercase().contains("terminal-platform: "));
                assert!(!requests[1].to_lowercase().contains("terminal-version: "));
                assert!(requests[2].contains(changed));
            }
        });
    }

    #[tokio::test]
    async fn distinguishes_missing_package_from_bad_json_without_exposing_the_response() {
        let cases = [
            (
                r#"{"status":-1,"msg":"Package not Exist: @qa/old"}"#,
                "镜像未收录该软件包",
            ),
            (
                r#"{"status":-1,"msg":"private server details"}"#,
                "镜像请求失败（状态 -1）",
            ),
            (r#"{"status":"unexpected"}"#, "镜像响应格式无效"),
            ("<html></html>", "镜像未返回有效 JSON"),
        ];
        let (base, server) = mirror(
            cases
                .iter()
                .map(|(body, _)| format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}"))
                .collect(),
        );
        for (_, expected) in cases {
            let client = client().unwrap();
            assert_eq!(
                fetch::<Value>(ApiRequest::new(client.clone(), client.get(&base)))
                    .await
                    .unwrap_err(),
                expected
            );
        }
        assert_eq!(server.join().unwrap().len(), cases.len());
    }

    #[test]
    fn follows_same_host_redirects_with_cookies_and_business_errors_stay_visible() {
        tauri::async_runtime::block_on(async {
            let (base, server) = mirror(vec![
                "HTTP/1.1 302 Found\r\nLocation: moved?x=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                ok(serde_json::json!({"count":0,"packages":[]})),
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"status\":401,\"data\":null}".into(),
            ]);
            let repo = ConfiguredRepo {
                alias: None,
                url: base,
                token: Some("manual".into()),
                original_token: None,
            };
            let page = search(&repo, "", 1, 16).await.unwrap();
            assert_eq!(page.count, 0);
            assert!(search(&repo, "", 1, 16).await.unwrap_err().contains("401"));
            let requests = server.join().unwrap();
            assert!(requests[0].contains("armory_token=manual"));
            assert!(requests[1].starts_with("GET /v1/moved?x=1 "));
            assert!(requests[1].contains("armory_token=manual"));
            assert!(cookie("armory_token", "a;b").is_err());
            assert!(api_base("https://test.invalid/?next=other").is_err());
        });
    }

    #[test]
    fn follows_up_to_twenty_one_redirects_and_rejects_a_longer_chain() {
        tauri::async_runtime::block_on(async {
            let redirect = |i: usize| {
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: /hop/{i}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            };
            let mut replies: Vec<String> = (0..MAX_REDIRECTS as usize).map(redirect).collect();
            replies.push(ok(serde_json::json!({"count":0,"packages":[]})));
            let (base, server) = mirror(replies);
            let repo = ConfiguredRepo {
                alias: None,
                url: base.clone(),
                token: None,
                original_token: None,
            };
            assert!(search(&repo, "", 1, 16).await.is_ok());
            assert_eq!(server.join().unwrap().len(), MAX_REDIRECTS as usize + 1);

            let replies: Vec<String> = (0..=MAX_REDIRECTS as usize).map(redirect).collect();
            let (base, server) = mirror(replies);
            let repo = ConfiguredRepo {
                alias: None,
                url: base,
                token: None,
                original_token: None,
            };
            assert!(search(&repo, "", 1, 16)
                .await
                .unwrap_err()
                .contains("跳转过多"));
            assert_eq!(server.join().unwrap().len(), MAX_REDIRECTS as usize + 1);
        });
    }

    #[test]
    fn cross_host_redirects_are_followed_without_the_mirror_cookie() {
        tauri::async_runtime::block_on(async {
            let (destination, observed) =
                mirror(vec![ok(serde_json::json!({"count":0,"packages":[]}))]);
            let (base, _) = mirror(vec![format!(
                "HTTP/1.1 301 Moved Permanently\r\nLocation: {destination}/v1/packages\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )]);
            let repo = ConfiguredRepo {
                alias: None,
                url: base,
                token: Some("secret".into()),
                original_token: None,
            };
            search(&repo, "", 1, 16).await.unwrap();
            let request = &observed.join().unwrap()[0];
            assert!(request.starts_with("GET /v1/packages "));
            assert!(!request.to_lowercase().contains("cookie:"));
            assert!(request.to_lowercase().contains("terminal-platform: "));
        });
    }

    #[test]
    fn authentication_redirects_are_bound_to_the_approved_origin() {
        let client = client().unwrap();
        let start = Url::parse("https://identity.invalid/login").unwrap();
        let mut follow = Follow::new(
            ApiRequest::new(client.clone(), client.post(start.clone())).same_origin_only(),
            API_TIMEOUT,
        )
        .unwrap();
        for next in [
            "https://identity.invalid:8443/next",
            "https://other.invalid/next",
            "http://identity.invalid/next",
        ] {
            assert!(follow
                .redirect(StatusCode::TEMPORARY_REDIRECT, Url::parse(next).unwrap())
                .is_err());
            assert_eq!(follow.url, start);
        }
        let next = start.join("next").unwrap();
        follow
            .redirect(StatusCode::TEMPORARY_REDIRECT, next.clone())
            .unwrap();
        assert_eq!(follow.url, next);
        assert_eq!(follow.method, Method::POST);
    }

    #[test]
    fn catalog_redirects_do_not_downgrade_https() {
        let client = client().unwrap();
        let start = Url::parse("https://mirror.invalid/packages").unwrap();
        let mut follow = Follow::new(
            ApiRequest::new(client.clone(), client.get(start.clone())),
            API_TIMEOUT,
        )
        .unwrap();
        let next = Url::parse("http://mirror.invalid/packages").unwrap();
        assert!(follow.redirect(StatusCode::FOUND, next).is_err());
        assert_eq!(follow.url, start);
    }

    #[test]
    fn redirects_strip_credentials_like_follow_redirects_and_axios() {
        let run = |current: &str, next: &str| {
            let mut headers = HeaderMap::new();
            for (name, value) in [
                (header::AUTHORIZATION, "Basic origin"),
                (header::PROXY_AUTHORIZATION, "Basic proxy"),
                (header::COOKIE, "armory_token=token"),
                (header::WWW_AUTHENTICATE, "Basic"),
                (header::ACCEPT, "application/json"),
            ] {
                headers.insert(name, value.parse().unwrap());
            }
            strip_sensitive_headers(
                &mut headers,
                &Url::parse(current).unwrap(),
                &Url::parse(next).unwrap(),
            );
            assert!(headers.contains_key(header::WWW_AUTHENTICATE));
            assert!(headers.contains_key(header::ACCEPT));
            (
                headers.contains_key(header::AUTHORIZATION),
                headers.contains_key(header::PROXY_AUTHORIZATION),
                headers.contains_key(header::COOKIE),
            )
        };
        assert_eq!(
            run(
                "http://mirror.internal/armory",
                "http://mirror.internal/cdn"
            ),
            (true, true, true)
        );
        assert_eq!(
            run(
                "http://mirror.internal/armory",
                "https://mirror.internal/cdn"
            ),
            (false, true, false)
        );
        assert_eq!(
            run(
                "http://mirror.internal/armory",
                "https://cdn.mirror.internal/object"
            ),
            (false, true, false)
        );
        assert_eq!(
            run(
                "http://mirror.internal/armory",
                "http://mirror.internal:8080/object"
            ),
            (false, false, false)
        );
        assert_eq!(
            run(
                "http://mirror.internal/armory",
                "https://other.internal/object"
            ),
            (false, false, false)
        );
        assert_eq!(
            run(
                "https://mirror.internal/armory",
                "http://mirror.internal/object"
            ),
            (false, false, false)
        );
        assert_eq!(
            run(
                "https://mirror.internal/armory",
                "https://mirror.internal:443/object"
            ),
            (true, true, true)
        );
        assert!(!strips_credentials(
            &Url::parse("http://mirror.internal").unwrap(),
            &Url::parse("http://mirror.internal:80").unwrap()
        ));
    }
}
