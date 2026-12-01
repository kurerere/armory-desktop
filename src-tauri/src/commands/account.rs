use super::{catalog, AccountStatus, ConfiguredRepo};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{header, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use url::Url;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
struct Discovery {
    #[serde(rename = "authMode")]
    mode: String,
    #[serde(rename = "ecmpBaseURL")]
    center: Option<String>,
    #[serde(rename = "clientLoginURL")]
    route: Option<String>,
    #[serde(rename = "clientLoginApiParams")]
    fields: Option<String>,
}

impl Discovery {
    async fn load(repo: &ConfiguredRepo) -> Result<Self, String> {
        catalog::mirror_config(repo).await
    }

    fn endpoint(&self, mirror: &Url, route: &str) -> Result<Url, String> {
        let mut center = Url::parse(self.center.as_deref().ok_or("镜像未指定认证服务器")?)
            .map_err(|_| "认证服务器地址无效")?;
        if !matches!(center.scheme(), "http" | "https")
            || center.host().is_none()
            || !center.username().is_empty()
            || center.password().is_some()
            || center.query().is_some()
            || center.fragment().is_some()
            || (center.scheme() == "http" && center.origin() != mirror.origin())
        {
            return Err("认证服务器必须使用 HTTPS，或与已配置的 HTTP 镜像同源".into());
        }
        let path = route.strip_prefix('/').unwrap_or(route);
        let mut segments = center
            .path_segments_mut()
            .map_err(|_| "认证服务器地址无效")?;
        segments.pop_if_empty();
        for segment in path.split('/') {
            if matches!(segment, "" | "." | "..")
                || !segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_~.".contains(&b))
            {
                return Err("认证服务路径无效".into());
            }
            segments.push(segment);
        }
        drop(segments);
        Ok(center)
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum LoginError {
    Message(String),
    Confirm {
        #[serde(rename = "confirmOrigin")]
        origin: String,
    },
}

impl From<String> for LoginError {
    fn from(value: String) -> Self {
        Self::Message(value)
    }
}

impl From<&str> for LoginError {
    fn from(value: &str) -> Self {
        Self::Message(value.into())
    }
}

pub(super) struct Credentials {
    token: String,
    original: String,
}

impl Credentials {
    pub(super) fn store(self, entry: &mut Value) {
        entry["token"] = self.token.into();
        entry["originalToken"] = self.original.into();
    }
}

pub(super) async fn login(
    repo: &ConfiguredRepo,
    username: &str,
    password: &str,
    approved: Option<&str>,
) -> Result<Credentials, LoginError> {
    let base = catalog::api_base(&repo.url)?;
    let conf = Discovery::load(repo).await?;
    if !matches!(conf.mode.as_str(), "gateway" | "oauth") {
        return Err("镜像认证方式不受支持".into());
    }
    let endpoint = conf.endpoint(&base, conf.route.as_deref().unwrap_or("/v1/auth/login"))?;
    let origin = endpoint.origin().ascii_serialization();
    if endpoint.origin() != base.origin() && approved != Some(&origin) {
        return Err(LoginError::Confirm { origin });
    }
    let (user, pass) = conf
        .fields
        .as_deref()
        .unwrap_or("account,password")
        .split_once(',')
        .ok_or("登录字段配置无效")?;
    if user == pass
        || [user, pass].iter().any(|s| {
            s.is_empty()
                || s.len() > 64
                || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    {
        return Err("登录字段配置无效".into());
    }
    #[derive(Deserialize)]
    struct Grant {
        #[serde(rename = "accessToken")]
        access_token: String,
    }
    let mirror_client = match catalog::mirror_client(repo, &base).await? {
        Some(client) => client,
        None => catalog::client()?.clone(),
    };
    let identity_client = if endpoint.origin() == base.origin() {
        &mirror_client
    } else {
        catalog::client()?
    };
    let login = catalog::terminal_headers(
        identity_client
            .post(endpoint)
            .json(&json!({(user): username, (pass): password})),
    );
    let grant: Grant =
        catalog::fetch(catalog::ApiRequest::new(identity_client.clone(), login).same_origin_only())
            .await?;
    let gateway_cookie = catalog::cookie("USER_TOKEN", &grant.access_token)?;
    if grant.access_token.is_empty() {
        return Err("认证服务器未返回登录票据".into());
    }
    let mut url = base.join("auth/token").map_err(|_| "令牌兑换地址无效")?;
    url.query_pairs_mut()
        .append_pair("oaToken", &grant.access_token);
    let mut exchange = mirror_client.get(url);
    if conf.mode == "gateway" {
        exchange = exchange.header(header::COOKIE, gateway_cookie);
    }
    let token: String = catalog::fetch(
        catalog::ApiRequest::new(mirror_client, catalog::terminal_headers(exchange))
            .same_origin_only(),
    )
    .await?;
    if token.is_empty() {
        return Err("镜像未返回登录凭据".into());
    }
    catalog::cookie("armory_token", &token)?;
    Ok(Credentials {
        token,
        original: grant.access_token,
    })
}

#[derive(Deserialize)]
struct Identity {
    username: String,
    namespace: Option<String>,
    email: Option<String>,
}

fn local_identity(token: &str) -> Option<Identity> {
    let mut parts = token.split('.');
    let (_, claims, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || claims.len() > 65536 {
        return None;
    }
    #[derive(Deserialize)]
    struct Claims {
        payload: Identity,
    }
    Some(
        serde_json::from_slice::<Claims>(&URL_SAFE_NO_PAD.decode(claims).ok()?)
            .ok()?
            .payload,
    )
}

fn set_identity(status: &mut AccountStatus, id: Identity, source: &str) {
    if !id.username.is_empty() {
        status.username = Some(id.username);
        status.namespace = id.namespace;
        status.email = id.email;
        status.identity_source = Some(source.into());
    }
}

pub(super) async fn status(repo: &ConfiguredRepo, approved: Option<&str>) -> AccountStatus {
    let mut status = AccountStatus::logged_out();
    let token = repo.token.as_deref().filter(|s| !s.is_empty());
    let original = repo.original_token.as_deref().filter(|s| !s.is_empty());
    if token.is_none() && original.is_none() {
        return status;
    }
    status.logged_in = true;
    if let Some(id) = token.and_then(local_identity) {
        set_identity(&mut status, id, "local");
    }
    let Ok(base) = catalog::api_base(&repo.url) else {
        return status;
    };
    let Ok(conf) = Discovery::load(repo).await else {
        return status;
    };
    status.auth_mode = Some(conf.mode.clone());
    if conf.mode == "oauth" {
        status.valid = token.map(|_| true);
        return status;
    }
    if conf.mode != "gateway" {
        return status;
    }
    let Some(original) = original else {
        return status;
    };
    let Ok(detail) = conf.endpoint(&base, "v1/auth/user/unify/detail") else {
        return status;
    };
    let origin = detail.origin().ascii_serialization();
    if detail.origin() != base.origin() && approved != Some(&origin) {
        status.verification_origin = Some(origin);
        return status;
    }
    let Ok(client) = catalog::client() else {
        return status;
    };
    status.checked = true;
    let request = client
        .get(detail)
        .timeout(Duration::from_secs(5))
        .bearer_auth(original);
    let Ok(res) = catalog::send(
        catalog::ApiRequest::new(client.clone(), request).same_origin_only(),
        Duration::from_secs(5),
    )
    .await
    else {
        return status;
    };
    let http = res.status();
    if http == StatusCode::UNAUTHORIZED {
        status.valid = Some(false);
        return status;
    }
    if !http.is_success() {
        return status;
    }
    let Ok(body) = res.json::<Value>().await else {
        return status;
    };
    if body["status"] == 401 {
        status.valid = Some(false);
    }
    if body["status"] == 200 && body["data"].is_object() {
        let Ok(mut id) = serde_json::from_value::<Identity>(body["data"].clone()) else {
            return status;
        };
        if id.username.is_empty() {
            return status;
        }
        status.valid = Some(true);
        if status.username.is_none() {
            id.namespace = None;
            set_identity(&mut status, id, "usercenter");
        }
    }
    status
}
