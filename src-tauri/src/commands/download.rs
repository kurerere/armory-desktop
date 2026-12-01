mod archive;
mod layout;
pub(super) mod payload;
#[cfg(test)]
mod tests;
mod transfer;

use super::{metadata::Spec, ConfiguredRepo};
use crate::approval::Approval;
use layout::Layout;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempDir;

fn cache_root(value: &Value, home: &Path) -> Option<PathBuf> {
    let raw = value.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw == "~" {
        return Some(home.to_path_buf());
    }
    Some(
        raw.strip_prefix("~/")
            .or_else(|| raw.strip_prefix("~\\"))
            .map_or_else(|| PathBuf::from(raw), |rest| home.join(rest)),
    )
}

fn write_json(root: &Path, name: &str, doc: &Value) -> Result<(), String> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .map_err(|_| "无法创建制品清单")?;
    let mut serializer = serde_json::Serializer::with_formatter(
        &mut file,
        serde_json::ser::PrettyFormatter::with_indent(b"    "),
    );
    serde::Serialize::serialize(doc, &mut serializer).map_err(|_| "无法写入制品清单")?;
    file.flush().map_err(|_| "无法完成制品清单写入".into())
}

pub(super) async fn materialize(
    repo: ConfiguredRepo,
    raw_spec: &str,
    downloads: &Path,
    cache: Option<PathBuf>,
    approval: Option<Approval>,
) -> Result<PathBuf, String> {
    let spec = Spec::parse(raw_spec)?;
    let pkg = spec.release(&repo, true).await?;
    let layout = Layout::from_package(&pkg, spec.exact(&pkg)?)?;
    tokio::fs::create_dir_all(downloads)
        .await
        .map_err(|_| "无法创建下载目录")?;
    let stem: String = spec.name.chars().take(48).collect();
    let mut folder = tempfile::Builder::new()
        .prefix(&format!("armory-{stem}-"))
        .tempdir_in(downloads)
        .map_err(|_| "无法创建独立的制品目录")?;
    write_json(folder.path(), "armory.json", &layout.manifest)?;
    write_json(folder.path(), "checksum.json", &layout.checksums)?;
    let repo = Arc::new(repo);
    let cache = cache.map(transfer::Cache::read_write);
    let approval = approval.map(|approval| Arc::new((approval, raw_spec.to_owned())));
    let mut tree = archive::Tree::default();
    let mut iter = layout.blobs.into_iter();
    loop {
        let mut group = tokio::task::JoinSet::new();
        for (index, blob) in iter.by_ref().take(4).enumerate() {
            let repo = Arc::clone(&repo);
            let cache = cache.clone();
            let approval = approval.clone();
            group.spawn(async move {
                let request = approval
                    .as_deref()
                    .map(|(approval, spec)| approval.for_package(spec, None));
                let data = transfer::verified(&repo, &blob, cache.clone(), request).await?;
                Ok::<_, String>((index, blob.kind, blob.path, data))
            });
        }
        if group.is_empty() {
            break;
        }
        let mut batch = Vec::new();
        while let Some(result) = group.join_next().await {
            batch.push(result.map_err(|_| "制品下载任务中断")??);
        }
        batch.sort_by_key(|v| v.0);
        (tree, folder) = tokio::task::spawn_blocking(move || {
            for (_, kind, local, data) in batch {
                tree.write_blob(kind, data.path(), &folder.path().join(local))
                    .map_err(|e| format!("制品文件展开失败：{e}"))?;
            }
            Ok::<_, String>((tree, folder))
        })
        .await
        .map_err(|_| "制品展开任务中断")??;
    }
    tokio::task::spawn_blocking(move || {
        tree.finish()
            .map_err(|e| format!("制品链接无法安全还原：{e}"))?;
        Ok(TempDir::keep(folder))
    })
    .await
    .map_err(|_| "制品收尾任务中断")?
}

pub(super) async fn configured_cache() -> Result<Option<PathBuf>, String> {
    let doc = crate::config::load().await?;
    Ok(cache_root(
        &doc["localRepoCachePath"],
        &crate::config::home_dir()?,
    ))
}
