use super::{
    device_config::{Endpoint, Transport},
    metadata::Spec,
    InstalledPackage,
};
use ssh2::Session;
use std::{
    collections::HashSet,
    io::{self, Read},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use suppaftp::{list::File as FtpFile, FtpError, FtpStream};
pub(super) mod ssh;
pub(super) mod telnet;
#[cfg(test)]
mod tests;

const ROOT: &str = "/var/lib/amr";
const IO_TIMEOUT: Duration = Duration::from_secs(8);

fn socket(address: SocketAddr) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(stream)
}

fn dial(host: &str, port: u16) -> Result<TcpStream, String> {
    (host, port)
        .to_socket_addrs()
        .map_err(|_| "无法解析设备地址")?
        .take(8)
        .find_map(|addr| socket(addr).ok())
        .ok_or_else(|| "无法连接所选设备端口".into())
}

pub(super) fn resolve_platform(uname: &str) -> Result<&'static str, String> {
    if uname.contains("SylixOS") {
        Ok("SylixOS")
    } else if uname.contains("Linux") {
        Ok("Linux")
    } else {
        Err("不支持此设备的平台".into())
    }
}

fn platform_transport(platform: &str) -> Result<Transport, String> {
    if platform.eq_ignore_ascii_case("SylixOS") {
        Ok(Transport::Ftp)
    } else if platform.eq_ignore_ascii_case("Linux") || platform.eq_ignore_ascii_case("GNU/Linux") {
        Ok(Transport::Ssh)
    } else {
        Err(format!("不支持此设备的平台：{platform}"))
    }
}

fn ssh_command(endpoint: &Endpoint, command: &str, limit: usize) -> Result<String, String> {
    let mut session = Session::new().map_err(|_| "无法初始化 SSH")?;
    session.set_timeout(IO_TIMEOUT.as_millis() as u32);
    session.set_tcp_stream(dial(&endpoint.host, endpoint.ssh)?);
    session.handshake().map_err(|_| "设备 SSH 握手失败")?;
    session
        .userauth_password(&endpoint.user, &endpoint.password)
        .map_err(|_| "设备 SSH 登录失败")?;
    let mut channel = session
        .channel_session()
        .map_err(|_| "无法查询 SSH 设备系统信息")?;
    channel.exec(command).map_err(|_| "设备不支持系统查询")?;
    let mut text = String::new();
    (&mut channel)
        .take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "读取设备系统信息失败")?;
    if text.len() > limit {
        return Err("设备系统信息过长".into());
    }
    channel.wait_close().map_err(|_| "设备系统查询未完成")?;
    if !matches!(channel.exit_status(), Ok(0)) {
        return Err("设备未返回系统查询成功状态".into());
    }
    Ok(text)
}

fn ssh_uname(endpoint: &Endpoint) -> Result<String, String> {
    ssh_command(endpoint, "uname -a", 4096)
}

fn detect_transport(endpoint: &Endpoint) -> Result<Transport, String> {
    match telnet::detect_platform(endpoint) {
        Ok(platform) => platform_transport(platform),
        Err(telnet::DetectFailure::Unsupported(reason)) => Err(reason),
        Err(telnet::DetectFailure::Unreachable(telnet)) => {
            let uname = ssh_uname(endpoint).map_err(|ssh| {
                format!("无法通过 Telnet 或 SSH 识别设备平台（Telnet：{telnet}；SSH：{ssh}）")
            })?;
            platform_transport(&resolve_platform(&uname)?)
        }
    }
}

pub(super) fn detect_arch(endpoint: &Endpoint) -> Result<String, String> {
    match endpoint.transport {
        Transport::Ssh => Ok(ssh_command(endpoint, "uname -m", 256)?.trim().to_owned()),
        Transport::Ftp => telnet::detect_arch(endpoint),
        Transport::Detect => detect_arch(&Endpoint {
            transport: detect_transport(endpoint)?,
            ..endpoint.clone()
        }),
    }
}

pub(super) struct Entry {
    pub name: String,
    pub directory: bool,
    pub leaf: bool,
    pub regular: bool,
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub link_target: Option<String>,
    modified: SystemTime,
}

pub(super) fn ftp_read_error(command: &str, path: &str, error: FtpError) -> String {
    let reason = match error {
        FtpError::UnexpectedResponse(reply) => format!("服务器返回 {}", reply.status.code()),
        FtpError::ConnectionError(ref err)
            if matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            "连接超时".into()
        }
        FtpError::ConnectionError(err) => err.to_string(),
        _ => "响应格式无效".into(),
    };
    format!("设备 FTP {command} {path} 失败：{reason}")
}

fn ftp_mode(word: &str) -> Option<u32> {
    let [_, bits @ ..] = word.as_bytes() else {
        return None;
    };
    if bits.len() != 9 {
        return None;
    }
    let mut mode = 0;
    for (index, bit) in bits.iter().copied().enumerate() {
        let shift = 8 - index;
        mode |= match (index % 3, bit) {
            (_, b'-') => 0,
            (0, b'r') | (1, b'w') | (2, b'x') => 1 << shift,
            (2, b's' | b'S') if index != 8 => {
                (if index == 2 { 0o4000 } else { 0o2000 }) | (u32::from(bit == b's') << shift)
            }
            (2, b't' | b'T') if index == 8 => 0o1000 | u32::from(bit == b't'),
            _ => return None,
        };
    }
    Some(mode)
}

pub(super) enum Connection {
    Sylix(FtpStream),
    Linux(Session, ssh::files::LinuxFiles),
}

impl Connection {
    fn connect_ftp(endpoint: &Endpoint) -> Result<FtpStream, String> {
        let socket_control = dial(&endpoint.host, endpoint.ftp)?;
        let peer = socket_control
            .peer_addr()
            .map_err(|_| "无法确认 FTP 对端")?
            .ip();
        let ftp = FtpStream::connect_with_stream(socket_control)
            .map_err(|_| "设备 FTP 握手失败")?
            .passive_stream_builder(move |addr| {
                socket(SocketAddr::new(peer, addr.port())).map_err(FtpError::ConnectionError)
            });
        Ok(ftp)
    }

    fn ssh(endpoint: &Endpoint, stream: TcpStream) -> Result<Self, String> {
        let mut session = Session::new().map_err(|_| "无法初始化 SSH")?;
        session.set_timeout(IO_TIMEOUT.as_millis() as u32);
        session.set_tcp_stream(stream);
        session.handshake().map_err(|_| "设备 SSH 握手失败")?;
        session
            .userauth_password(&endpoint.user, &endpoint.password)
            .map_err(|_| "设备 SSH 登录失败")?;
        let sftp = session.sftp().map_err(|_| "设备不支持 SFTP")?;
        Ok(Self::Linux(session, ssh::files::LinuxFiles::new(sftp)))
    }

    pub(super) fn open(endpoint: &Endpoint) -> Result<Self, String> {
        let mut ftp = match endpoint.transport {
            Transport::Ftp => Self::connect_ftp(endpoint)?,
            Transport::Ssh => return Self::ssh(endpoint, dial(&endpoint.host, endpoint.ssh)?),
            Transport::Detect => match detect_transport(endpoint)? {
                Transport::Ssh => return Self::ssh(endpoint, dial(&endpoint.host, endpoint.ssh)?),
                Transport::Ftp => Self::connect_ftp(endpoint)?,
                Transport::Detect => unreachable!(),
            },
        };
        ftp.login(&endpoint.user, &endpoint.password)
            .map_err(|_| "设备 FTP 登录失败")?;
        Ok(Self::Sylix(ftp))
    }

    pub(super) fn open_for_packages(endpoint: &Endpoint) -> Result<Self, String> {
        let mut connection = Self::open(endpoint)?;
        if let Self::Linux(ssh, files) = &mut connection {
            files.select_sudo(ssh, &endpoint.password)?;
        }
        Ok(connection)
    }

    pub(super) fn transport(&self, _endpoint: &Endpoint) -> Transport {
        match self {
            Self::Linux(_, _) => Transport::Ssh,
            Self::Sylix(_) => Transport::Ftp,
        }
    }

    pub(super) fn entries(&mut self, path: &str) -> Result<Vec<Entry>, String> {
        let entries: Vec<Entry> = match self {
            Self::Sylix(ftp) => ftp
                .list(Some(path))
                .map_err(|error| ftp_read_error("LIST", path, error))?
                .into_iter()
                .filter(|s| !s.trim().is_empty() && !s.starts_with("total "))
                .map(|line| {
                    let f = FtpFile::try_from(line.as_str())
                        .map_err(|_| "无法解释设备 FTP 目录条目")?;
                    let mode = line.split_whitespace().next().and_then(ftp_mode);
                    let link_target = f
                        .is_symlink()
                        .then(|| line.split_once(" -> ").map(|(_, target)| target.to_owned()))
                        .flatten();
                    Ok::<_, String>(Entry {
                        name: f.name().into(),
                        directory: f.is_directory() && !f.is_symlink(),
                        leaf: f.is_file() || f.is_symlink(),
                        regular: f.is_file() && !f.is_symlink(),
                        size: Some(f.size() as u64),
                        mode,
                        link_target,
                        modified: f.modified(),
                    })
                })
                .collect::<Result<_, _>>()?,
            Self::Linux(ssh, files) => {
                let listed = match files.readdir(Path::new(path)) {
                    Ok(entries) => entries,
                    Err(error) if error.code() == ssh2::ErrorCode::SFTP(3) => {
                        if let Some(sudo) = &files.sudo {
                            return sudo.list(ssh, path);
                        }
                        return Err("登录账号无权读取设备 SFTP 目录".into());
                    }
                    Err(_) => return Err("无法读取设备 SFTP 目录".into()),
                };
                listed
                    .into_iter()
                    .map(|(p, stat)| Entry {
                        name: p.file_name().and_then(|s| s.to_str()).unwrap_or("").into(),
                        directory: stat.is_dir(),
                        leaf: stat.is_file() || stat.file_type().is_symlink(),
                        regular: stat.is_file(),
                        size: stat.size,
                        mode: stat.perm.map(|bits| bits & 0o7777),
                        link_target: None,
                        modified: stat
                            .mtime
                            .and_then(|n| UNIX_EPOCH.checked_add(Duration::from_secs(n)))
                            .unwrap_or(UNIX_EPOCH),
                    })
                    .collect()
            }
        };
        if entries.len() > 100_000 {
            return Err("设备目录条目超过限制".into());
        }
        Ok(entries)
    }

    pub(super) fn inventory(&mut self) -> Result<Vec<InstalledPackage>, String> {
        self.list_inventory(true, false)
    }

    pub(super) fn inventory_in_registry_order(&mut self) -> Result<Vec<InstalledPackage>, String> {
        self.list_inventory(false, false)
    }

    pub(super) fn inventory_for_install(&mut self) -> Result<Vec<InstalledPackage>, String> {
        self.list_inventory(true, true)
    }

    fn list_inventory(
        &mut self,
        sort_by_time: bool,
        require_unique: bool,
    ) -> Result<Vec<InstalledPackage>, String> {
        fn unique(entries: &[Entry]) -> Result<(), String> {
            let mut names = HashSet::new();
            if entries.iter().any(|entry| !names.insert(&entry.name)) {
                return Err("设备目录条目不唯一".into());
            }
            Ok(())
        }
        let namespaces = match self.entries(ROOT) {
            Ok(entries) => entries,
            Err(e) => {
                // A listing failure is not evidence of an empty registry.
                if self.entries("/var/lib")?.iter().any(|v| v.name == "amr") {
                    return Err(e);
                }
                return Ok(vec![]);
            }
        };
        if require_unique {
            unique(&namespaces)?;
        }
        let mut packages = Vec::new();
        for ns in namespaces
            .into_iter()
            .filter(|v| v.directory && v.name.starts_with('@'))
        {
            let probe = format!("{}/p", ns.name);
            if Spec::parse(&probe).is_err() {
                continue;
            }
            let records = self.entries(&format!("{ROOT}/{}", ns.name))?;
            if require_unique {
                unique(&records)?;
            }
            for record in records.into_iter().filter(|v| v.directory) {
                if record.name.ends_with(".installing") || record.name.ends_with(".upgrading") {
                    continue;
                }
                let id = format!("{}/{}", ns.name, record.name);
                let Ok(spec) = Spec::parse(&id) else { continue };
                let Some(version) = spec.version.filter(|v| semver::Version::parse(v).is_ok())
                else {
                    continue;
                };
                packages.push((
                    record.modified,
                    InstalledPackage {
                        namespace: spec.namespace.into(),
                        name: spec.name.into(),
                        version: version.into(),
                        description: None,
                    },
                ));
            }
        }
        if sort_by_time {
            packages.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.spec().cmp(&b.1.spec())));
        }
        Ok(packages.into_iter().map(|(_, pkg)| pkg).collect())
    }

    pub(super) fn profile(&self, endpoint: &Endpoint) -> Result<(String, String, String), String> {
        let (platform, arch, release) = match self {
            Self::Sylix(_) => {
                let (arch, release) = telnet::identity(endpoint)?;
                ("SylixOS", arch, release)
            }
            Self::Linux(session, _) => {
                let mut channel = session
                    .channel_session()
                    .map_err(|_| "无法查询 SSH 设备系统信息")?;
                channel
                    .exec("uname -s; uname -m; uname -r")
                    .map_err(|_| "设备不支持系统查询")?;
                let mut text = String::new();
                (&mut channel)
                    .take(2049)
                    .read_to_string(&mut text)
                    .map_err(|_| "读取设备系统信息失败")?;
                if text.len() > 2048 {
                    return Err("设备系统信息过长".into());
                }
                channel.wait_close().map_err(|_| "设备系统查询未完成")?;
                let lines: Vec<_> = text.lines().map(str::trim).collect();
                match lines.as_slice() {
                    ["Linux", arch, release] if matches!(channel.exit_status(), Ok(0)) => {
                        ("Linux", arch.to_string(), release.to_string())
                    }
                    _ => return Err("SSH 设备未报告有效的 Linux 系统信息".into()),
                }
            }
        };
        if arch.is_empty()
            || arch.len() > 64
            || !arch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            || release.is_empty()
            || release.len() > 128
            || release.chars().any(char::is_control)
        {
            return Err("设备报告的架构或系统版本无效".into());
        }
        Ok((platform.into(), arch, release))
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub platform: String,
    pub arch: String,
    pub release: String,
    pub installed: Vec<InstalledPackage>,
}

impl Snapshot {
    pub(super) fn read(endpoint: &Endpoint) -> Result<Self, String> {
        Self::from_connection(&mut Connection::open_for_packages(endpoint)?, endpoint)
    }

    pub(super) fn from_connection(
        connection: &mut Connection,
        endpoint: &Endpoint,
    ) -> Result<Self, String> {
        let (platform, arch, release) = connection.profile(endpoint)?;
        let installed = connection.inventory()?;
        Ok(Self {
            platform,
            arch,
            release,
            installed,
        })
    }
}

pub(super) async fn snapshot(alias: &str) -> Result<Snapshot, String> {
    let endpoint = super::device_config::endpoint(&crate::config::load().await?, alias)?;
    tokio::task::spawn_blocking(move || Snapshot::read(&endpoint))
        .await
        .map_err(|_| "读取设备状态任务中断")?
}
