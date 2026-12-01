use super::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Exchange {
    request: String,
    headers: String,
    body: Vec<u8>,
}

async fn mirror(
    responses: impl FnOnce(&str) -> Vec<(u16, Value)>,
) -> (ConfiguredRepo, tokio::task::JoinHandle<Vec<Exchange>>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", socket.local_addr().unwrap());
    let replies = responses(&host);
    let server = tokio::spawn(async move {
        let mut seen = Vec::new();
        for (http, reply) in replies {
            let (socket, _) = tokio::time::timeout(Duration::from_secs(5), socket.accept())
                .await
                .unwrap()
                .unwrap();
            let mut stream = BufReader::new(socket);
            let mut request = String::new();
            stream.read_line(&mut request).await.unwrap();
            let mut headers = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((name, n)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = n.trim().parse().unwrap();
                    }
                }
                headers += &line;
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await.unwrap();
            let payload = reply.to_string();
            let response = format!(
                "HTTP/1.1 {http} reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            stream
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
            seen.push(Exchange {
                request,
                headers,
                body,
            });
        }
        seen
    });
    (
        ConfiguredRepo {
            alias: None,
            url: format!("{host}/mirror"),
            token: None,
            original_token: None,
        },
        server,
    )
}

fn success(data: Value) -> (u16, Value) {
    (200, json!({"status":200,"data":data}))
}

#[tokio::test]
async fn exchanges_only_the_new_grant_and_preserves_the_identity_service_mount() {
    for mode in ["oauth", "gateway"] {
        let (mut repo,worker) = mirror(|host| vec![
            success(json!({"authMode":mode,"ecmpBaseURL":format!("{host}/account"),"clientLoginURL":"/auth/login","clientLoginApiParams":"loginName,secret"})),
            success(json!({"accessToken":"issued+/="})),success(json!("armory-result"))
        ]).await;
        repo.token = Some("previous-token".into());
        let grant = login(&repo, "operator", "fixture-pass", None)
            .await
            .ok()
            .unwrap();
        let mut stored = json!({"url":repo.url});
        grant.store(&mut stored);
        assert_eq!(stored["token"], "armory-result");
        assert_eq!(stored["originalToken"], "issued+/=");
        let seen = worker.await.unwrap();
        assert!(seen[1].request.starts_with("POST /account/auth/login "));
        assert_eq!(
            serde_json::from_slice::<Value>(&seen[1].body).unwrap(),
            json!({"loginName":"operator","secret":"fixture-pass"})
        );
        assert!(seen[2]
            .request
            .starts_with("GET /mirror/v1/auth/token?oaToken=issued%2B%2F%3D "));
        assert_eq!(
            seen[2].headers.contains("USER_TOKEN=issued+/="),
            mode == "gateway"
        );
        assert!(!seen.iter().any(|r| r.headers.contains("previous-token")));
    }
}

#[tokio::test]
async fn cross_origin_login_stops_before_password_and_failed_exchange_returns_no_credentials() {
    let (repo, w) = mirror(|_| {
        vec![success(
            json!({"authMode":"oauth","ecmpBaseURL":"https://identity.invalid"}),
        )]
    })
    .await;
    assert!(
        matches!(login(&repo,"operator","fixture-pass",Some("https://old.invalid")).await,
        Err(LoginError::Confirm{origin}) if origin == "https://identity.invalid")
    );
    assert_eq!(w.await.unwrap().len(), 1);
    let (repo, w) = mirror(|host| {
        vec![
            success(json!({"authMode":"oauth","ecmpBaseURL":host})),
            success(json!({"accessToken":"never-return-this"})),
            (200, json!({"status":403,"data":"never-return-this"})),
        ]
    })
    .await;
    assert!(
        matches!(login(&repo,"operator","fixture-pass",None).await,Err(LoginError::Message(m)) if !m.contains("never-return-this"))
    );
    assert_eq!(w.await.unwrap().len(), 3);
}

#[tokio::test]
async fn gateway_rejections_and_indeterminate_verifications_remain_distinct() {
    for (reply, expected) in [
        (
            success(json!({"username":"operator","email":"qa@example.invalid"})),
            Some(true),
        ),
        ((401, Value::Null), Some(false)),
        ((200, json!({"status":401})), Some(false)),
        ((502, Value::Null), None),
        (success(json!({})), None),
    ] {
        let (mut repo, w) = mirror(|host| {
            vec![
                success(json!({"authMode":"gateway","ecmpBaseURL":format!("{host}/uc")})),
                reply,
            ]
        })
        .await;
        repo.original_token = Some("only-for-provider".into());
        let result = status(&repo, None).await;
        assert_eq!(result.valid, expected);
        assert!(result.checked && result.logged_in);
        assert_eq!(
            result.username.as_deref(),
            expected.filter(|v| *v).map(|_| "operator")
        );
        let seen = w.await.unwrap();
        assert!(!seen[0].headers.contains("only-for-provider"));
        assert!(seen[1]
            .request
            .starts_with("GET /uc/v1/auth/user/unify/detail "));
        assert!(seen[1].headers.contains("Bearer only-for-provider"));
    }
}

#[tokio::test]
async fn offline_identity_is_for_display_and_does_not_prove_validity() {
    let (mut repo, w) = mirror(|_| vec![(503, Value::Null)]).await;
    let claims = URL_SAFE_NO_PAD.encode(br#"{"payload":{"username":"cached","namespace":"lab"}}"#);
    repo.token = Some(format!("header.{claims}.signature"));
    let result = status(&repo, None).await;
    assert_eq!(result.username.as_deref(), Some("cached"));
    assert_eq!(result.identity_source.as_deref(), Some("local"));
    assert_eq!(result.valid, None);
    assert!(!result.checked);
    w.await.unwrap();
}
