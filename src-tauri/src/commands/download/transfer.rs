use super::{archive::MAX_BYTES, layout::Blob};
use crate::approval::Request;
use crate::commands::{catalog, ConfiguredRepo};
use reqwest::{header, StatusCode};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
};

const MAX_REDIRECTS: u32 = 21;

#[derive(Clone)]
pub(super) struct Cache {
    root: PathBuf,
    read: bool,
}

impl Cache {
    pub(super) fn read_write(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            read: true,
        }
    }

    pub(super) fn write_only(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            read: false,
        }
    }

    fn path(&self, digest: &str) -> PathBuf {
        self.root.join(&digest[..2]).join(digest)
    }
}

fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut block = vec![0; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut block)?;
        if n == 0 {
            break;
        }
        hash.update(&block[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

async fn cached(root: &Path, blob: &Blob, dest: &mut File) -> Result<bool, String> {
    let path = root.join(&blob.digest[..2]).join(&blob.digest);
    let mut source = match File::open(&path).await {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("无法打开缓存制品".into()),
    };
    let mut hash = Sha256::new();
    let mut block = vec![0; 64 * 1024];
    let mut total = 0;
    loop {
        let n = source
            .read(&mut block)
            .await
            .map_err(|_| "无法读取缓存制品")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_BYTES {
            return Err("单个制品超过下载大小限制".into());
        }
        dest.write_all(&block[..n])
            .await
            .map_err(|_| "无法写入下载临时文件")?;
        hash.update(&block[..n]);
    }
    if format!("{:x}", hash.finalize()) != blob.digest {
        drop(source);
        tokio::fs::remove_file(&path)
            .await
            .map_err(|_| "无法删除损坏的缓存制品")?;
        return Ok(false);
    }
    Ok(true)
}

fn remember(cache: &Cache, digest: &str, source: &Path, size: u64) -> std::io::Result<()> {
    let target = cache.path(digest);
    if std::fs::metadata(&target).is_ok_and(|m| m.len() == size)
        && file_sha256(&target).is_ok_and(|hash| hash == digest)
    {
        return Ok(());
    }
    let dir = cache.root.join(&digest[..2]);
    std::fs::create_dir_all(&dir)?;
    match std::fs::remove_file(&target) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if fs2::available_space(&dir)? < (4 << 30) {
        return Ok(());
    }
    let mut temp = NamedTempFile::new_in(&dir)?;
    std::io::copy(&mut std::fs::File::open(source)?, temp.as_file_mut())?;
    temp.persist(target)?;
    Ok(())
}

async fn open_blob(
    repo: &ConfiguredRepo,
    blob: &Blob,
    approval: Option<Request<'_>>,
) -> Result<reqwest::Response, String> {
    let mut query = vec![("signedCode", blob.ticket.as_str())];
    if let Some(name) = blob.name.as_deref() {
        query.push(("name", name));
    }
    let request = catalog::get(repo, "blob/download", &query).await?;
    let base = catalog::api_base(&repo.url)?;
    let mut client = request.client;
    let initial = request
        .request
        .build()
        .map_err(|_| "无法构造制品下载请求")?;
    let mut url = initial.url().clone();
    let mut headers = initial.headers().clone();
    let mut redirects = 0;
    loop {
        let response = client
            .request(initial.method().clone(), url.clone())
            .headers(headers.clone())
            .send()
            .await
            .map_err(|_| "无法连接制品下载服务")?;
        let status = response.status();
        if status == StatusCode::OK && !response.headers().contains_key("download_err_msg") {
            return Ok(response);
        }
        let Some(location) = response.headers().get(header::LOCATION) else {
            return Err(format!("制品下载失败（HTTP {}）", status.as_u16()));
        };
        if !(300..400).contains(&status.as_u16()) {
            return Err(format!("制品下载失败（HTTP {}）", status.as_u16()));
        }
        redirects += 1;
        if redirects > MAX_REDIRECTS {
            return Err("制品下载跳转过多".into());
        }
        let location = location.to_str().map_err(|_| "下载跳转地址无效")?;
        if location.is_empty() {
            return Err(format!("制品下载失败（HTTP {}）", status.as_u16()));
        }
        let next = url.join(location).map_err(|_| "下载跳转地址无效")?;
        if next.host().is_none()
            || next.password().is_some()
            || !next.username().is_empty()
            || next.fragment().is_some()
            || !matches!(next.scheme(), "http" | "https")
            || catalog::is_https_downgrade(&url, &next)
        {
            return Err("不安全的制品下载跳转".into());
        }
        if next.scheme() == "http" && base.host() != next.host() {
            let (source, destination) = (base.origin(), next.origin());
            let Some(approval) = approval else {
                return Err(format!(
                    "镜像将制品转到另一台 HTTP 服务器（{} → {}），未向目标发送请求",
                    source.ascii_serialization(),
                    destination.ascii_serialization(),
                ));
            };
            drop(response);
            approval.confirm(&repo.url, &next).await?;
        } else {
            drop(response);
        }
        if url.origin() != next.origin() {
            client = catalog::client()?.clone();
        }
        catalog::strip_sensitive_headers(&mut headers, &url, &next);
        headers.remove(header::HOST);
        url = next;
    }
}

pub(super) async fn verified(
    repo: &ConfiguredRepo,
    blob: &Blob,
    cache: Option<Cache>,
    approval: Option<Request<'_>>,
) -> Result<NamedTempFile, String> {
    let temp = NamedTempFile::new().map_err(|_| "无法创建下载临时文件")?;
    if let Some(cache) = &cache {
        if cache.read {
            let mut dest = File::create(temp.path())
                .await
                .map_err(|_| "无法打开下载临时文件")?;
            if cached(&cache.root, blob, &mut dest).await? {
                dest.flush().await.map_err(|_| "无法完成缓存读取")?;
                return Ok(temp);
            }
        }
    }
    let mut dest = File::create(temp.path())
        .await
        .map_err(|_| "无法打开下载临时文件")?;
    let mut response = open_blob(repo, blob, approval).await?;
    let length = response.content_length();
    if length.is_some_and(|n| n > MAX_BYTES) {
        return Err("单个制品超过下载大小限制".into());
    }
    let mut total: u64 = 0;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取制品数据失败")? {
        total = total
            .checked_add(chunk.len() as u64)
            .filter(|n| *n <= MAX_BYTES)
            .ok_or("制品下载超过大小限制")?;
        dest.write_all(&chunk)
            .await
            .map_err(|_| "无法写入下载数据")?;
        hash.update(&chunk);
    }
    dest.flush().await.map_err(|_| "无法完成制品写入")?;
    drop(dest);
    if length.is_some_and(|n| n != total) || format!("{:x}", hash.finalize()) != blob.digest {
        return Err("制品内容未通过 SHA-256 或长度校验".into());
    }
    if let Some(cache) = cache {
        let path = temp.path().to_owned();
        let digest = blob.digest.clone();
        // The verified delivery does not depend on writable cache storage.
        let _ = tokio::task::spawn_blocking(move || remember(&cache, &digest, &path, total)).await;
    }
    Ok(temp)
}
