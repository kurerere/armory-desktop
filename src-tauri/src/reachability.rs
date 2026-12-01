use serde::Serialize;
use std::time::Duration;
use tokio::{
    net::{lookup_host, TcpStream},
    sync::Semaphore,
    time::timeout,
};

static PROBE_SLOTS: Semaphore = Semaphore::const_new(4);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TelnetProbeResult {
    Reachable,
    Unreachable,
    Unavailable,
}

#[tauri::command]
pub async fn probe_telnet_port(host: String, port: u16) -> TelnetProbeResult {
    use TelnetProbeResult::{Reachable, Unavailable, Unreachable};

    let Ok(host) = url::Host::parse(host.trim()) else {
        return Unavailable;
    };
    if port == 0 {
        return Unavailable;
    }
    let Ok(_permit) = PROBE_SLOTS.acquire().await else {
        return Unavailable;
    };
    let host = match host {
        url::Host::Domain(domain) => domain,
        url::Host::Ipv4(ip) => ip.to_string(),
        url::Host::Ipv6(ip) => ip.to_string(),
    };
    let Ok(Ok(addresses)) = timeout(PROBE_TIMEOUT, lookup_host((host.as_str(), port))).await else {
        return Unavailable;
    };
    let addresses = addresses.collect::<Vec<_>>();
    if addresses.is_empty() {
        return Unavailable;
    }
    match timeout(PROBE_TIMEOUT, TcpStream::connect(addresses.as_slice())).await {
        Ok(Ok(_stream)) => Reachable,
        Ok(Err(_)) | Err(_) => Unreachable,
    }
}

#[cfg(test)]
mod tests {
    use super::{probe_telnet_port, TelnetProbeResult};
    use tokio::net::TcpListener;

    #[test]
    fn probes_the_requested_tcp_port_without_requiring_telnet_login() {
        tauri::async_runtime::block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .expect("bind loopback");
            let port = listener.local_addr().expect("loopback address").port();
            assert_eq!(
                probe_telnet_port("127.0.0.1".into(), port).await,
                TelnetProbeResult::Reachable
            );
            drop(listener);
            assert_eq!(
                probe_telnet_port("127.0.0.1".into(), port).await,
                TelnetProbeResult::Unreachable
            );
        });
    }

    #[test]
    fn invalid_probe_target_is_unavailable_not_unreachable() {
        tauri::async_runtime::block_on(async {
            assert_eq!(
                probe_telnet_port("https://127.0.0.1".into(), 23).await,
                TelnetProbeResult::Unavailable
            );
            assert_eq!(
                probe_telnet_port("127.0.0.1".into(), 0).await,
                TelnetProbeResult::Unavailable
            );
        });
    }
}
