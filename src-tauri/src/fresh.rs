// SPDX-License-Identifier: GPL-3.0-or-later
//! Новинки прямо с FreeTP: игры, до которых ещё не дошла база freetp-hydra-link.
//! Читаются только страницы сайта; сам .torrent скачивается при добавлении игры
//! через встроенный браузер (прямой запрос получает 403).

use crate::catalog::{Addon, CatalogEntry};
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

/// Вместо magnet у новинки: номер страницы загрузки .torrent.
pub const SCHEME: &str = "freetp-torrent:";
const BASE: &str = "https://freetp.org/po-seti/";
const MAX_PAGES: u32 = 30;
/// База пропускает и часть игр со старыми номерами — смотрим с запасом.
const ID_MARGIN: u32 = 200;
const TTL_SECS: u64 = 6 * 3600;

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    fetched: u64,
    entries: Vec<CatalogEntry>,
}

pub fn getfile_page(magnet: &str) -> Option<String> {
    let id = magnet.strip_prefix(SCHEME)?;
    Some(format!("https://freetp.org/getfile-{id}"))
}

pub fn article_id(url: &str) -> Option<u32> {
    url.split("/po-seti/").nth(1)?.split('-').next()?.parse().ok()
}

/// Игры с FreeTP, которых нет среди `known` (номера статей из базы).
pub async fn load(cache_dir: &Path, known: &HashSet<u32>, refresh: bool) -> anyhow::Result<Vec<CatalogEntry>> {
    let file = cache_dir.join("fresh.json");
    let cache: Cache = crate::library::load_json(&file);
    let missing = |e: &CatalogEntry| {
        e.article_url.as_deref().and_then(article_id).is_some_and(|id| !known.contains(&id))
    };
    let age = crate::library::now().saturating_sub(cache.fetched);
    if !refresh && !cache.entries.is_empty() && age < TTL_SECS {
        return Ok(cache.entries.into_iter().filter(missing).collect());
    }
    match fetch(known, &cache.entries, refresh).await {
        Ok(entries) => {
            let _ = std::fs::create_dir_all(cache_dir);
            let _ = crate::library::save_json(
                &file,
                &Cache { fetched: crate::library::now(), entries: entries.clone() },
            );
            Ok(entries)
        }
        Err(e) if cache.entries.is_empty() => Err(e),
        Err(_) => Ok(cache.entries.into_iter().filter(missing).collect()),
    }
}

fn client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36")
        .timeout(Duration::from_secs(20))
        .build()?)
}

/// Текущая раздача прямо со страниц игр на FreeTP (для проверки версий).
/// Возвращает пары (ключ, раздача) для тех страниц, которые удалось разобрать.
pub async fn articles<K: Send + 'static>(urls: Vec<(K, String)>) -> Vec<(K, CatalogEntry)> {
    let Ok(c) = client() else { return vec![] };
    stream::iter(urls)
        .map(|(k, url)| {
            let c = &c;
            async move {
                let html = page(c, &url).await.ok()?;
                Some((k, parse_article(&html, &url)?))
            }
        })
        .buffer_unordered(4)
        .filter_map(|x| async move { x })
        .collect()
        .await
}

async fn page(c: &reqwest::Client, url: &str) -> anyhow::Result<String> {
    Ok(c.get(url).send().await?.error_for_status()?.text().await?)
}

async fn fetch(known: &HashSet<u32>, old: &[CatalogEntry], refresh: bool) -> anyhow::Result<Vec<CatalogEntry>> {
    let c = client()?;
    let min_id = known.iter().max().copied().unwrap_or(0).saturating_sub(ID_MARGIN);

    let mut wanted: Vec<(u32, String)> = vec![];
    let mut empty_pages = 0;
    for n in 1..=MAX_PAGES {
        let url = if n == 1 { BASE.to_string() } else { format!("{BASE}page/{n}/") };
        let html = match page(&c, &url).await {
            Ok(h) => h,
            Err(e) if n == 1 => return Err(e),
            Err(_) => break,
        };
        let mut found = false;
        for (id, link) in parse_listing(&html) {
            if id >= min_id && !known.contains(&id) {
                found = true;
                if !wanted.iter().any(|w| w.0 == id) {
                    wanted.push((id, link));
                }
            }
        }
        empty_pages = if found { 0 } else { empty_pages + 1 };
        if empty_pages >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    // Разобранные раньше статьи заново не открываем (кроме ручного обновления).
    let old: HashMap<&str, &CatalogEntry> =
        old.iter().filter_map(|e| Some((e.article_url.as_deref()?, e))).collect();
    let results: Vec<Option<CatalogEntry>> = stream::iter(wanted)
        .map(|(_, link)| {
            let (c, prev) = (&c, old.get(link.as_str()).map(|e| (*e).clone()));
            async move {
                if !refresh && prev.is_some() {
                    return prev;
                }
                match page(c, &link).await {
                    Ok(html) => parse_article(&html, &link),
                    Err(_) => prev,
                }
            }
        })
        .buffered(4)
        .collect()
        .await;
    Ok(results.into_iter().flatten().collect())
}

fn parse_listing(html: &str) -> Vec<(u32, String)> {
    let re = regex::Regex::new(r#"class="game-card__media-link"\s+href="(https://freetp\.org/po-seti/(\d+)-[^"]+)""#)
        .unwrap();
    re.captures_iter(html)
        .filter_map(|m| Some((m[2].parse().ok()?, m[1].to_string())))
        .collect()
}

fn plain(s: &str) -> String {
    let tags = regex::Regex::new(r"<[^>]*>").unwrap();
    tags.replace_all(s, " ")
        .replace("&amp;", "&")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// Сохраняем границы числовых компонентов, даже если разделитель — пробел.
pub fn release_key(name: &str) -> String {
    let mut key = String::new();
    let mut separator = false;
    for c in name.to_lowercase().chars() {
        if c.is_alphanumeric() {
            if separator && c.is_ascii_digit() && key.ends_with(|p: char| p.is_ascii_digit()) {
                key.push('.');
            }
            key.push(c);
            separator = false;
        } else {
            separator = true;
        }
    }
    key
}

fn version(name: &str) -> Option<(bool, Vec<u64>)> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:^|[\s(_-])(?:(v(?:er\.?)?|build)\s*(\d+(?:\.\d+)*)|(\d+(?:\.\d+)+))(?:$|[\s)_-])").unwrap()
    });
    let m = RE.captures(name)?;
    let build = m.get(1).is_some_and(|p| p.as_str().eq_ignore_ascii_case("build"));
    let mut parts = m.get(2).or_else(|| m.get(3))?.as_str().split('.')
        .map(str::parse).collect::<Result<Vec<_>, _>>().ok()?;
    while parts.len() > 1 && parts.last() == Some(&0) {
        parts.pop();
    }
    Some((build, parts))
}

pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let (ka, va) = version(a)?;
    let (kb, vb) = version(b)?;
    if ka != kb { return None; }
    let order = va.cmp(&vb);
    if order.is_eq() && !ka {
        static BUILD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
            regex::Regex::new(r"(?i)\bbuild[ ._-]*(\d+)\b").unwrap());
        let build = |s: &str| BUILD.captures(s)?.get(1)?.as_str().parse::<u64>().ok();
        match (build(a), build(b)) {
            (Some(x), Some(y)) => return Some(x.cmp(&y)),
            (None, None) => (),
            _ => return None,
        }
    }
    Some(order)
}

fn parse_article(html: &str, url: &str) -> Option<CatalogEntry> {
    let re = |p: &str| regex::Regex::new(p).unwrap();
    let heading = plain(&re(r#"(?s)<h[12] class="title game-page__title">(.*?)</h[12]>"#).captures(html)?[1]);
    let title = re(r"(?i)\s+(играть\s+)?по\s+сети.*$").replace(&heading, "").trim().to_string();
    let date = re(r"Дата:\s*<b>(\d{2})\.(\d{2})\.(\d{4})</b>")
        .captures(html)
        .map(|m| format!("{}-{}-{}T00:00:00", &m[3], &m[2], &m[1]))
        .unwrap_or_default();

    let links = re(r#"(?s)<a\s[^>]*href="[^"]*/getfile-(\d+)"[^>]*>(.*?)</a>"#);
    let size_re = re(r"(?i)\[\s*([\d.,]+)\s*([GMГМ])[bб]\s*\]");
    let mut torrent: Option<(String, String, String, bool)> = None;
    let mut addons = vec![];
    for m in links.captures_iter(html) {
        let id = m[1].to_string();
        let label = plain(&m[2]);
        let name = label.strip_prefix("Скачать ").unwrap_or(&label).to_string();
        let lower = name.to_lowercase();
        if lower.ends_with(".torrent") {
            let release = &name[..name.len() - ".torrent".len()];
            if torrent.as_ref().is_some_and(|(_, old, _, _)| {
                match compare_versions(release, old) {
                    Some(order) => !order.is_gt(),
                    None => version(release).is_none() || version(old).is_some(),
                }
            }) {
                continue;
            }
            // Размер и пометка про встроенный фикс стоят сразу после ссылки.
            let tail: String = html[m.get(0)?.end()..].chars().take(200).collect();
            let tail = plain(tail.split("</p>").next().unwrap_or(""));
            let size = size_re
                .captures(&tail)
                .map(|s| {
                    let unit = if matches!(&s[2], "M" | "m" | "М" | "м") { "MB" } else { "GB" };
                    format!("{} {unit}", &s[1])
                })
                .unwrap_or_default();
            let built_in = tail.to_lowercase().contains("встроен") || lower.contains("by pioneer");
            torrent = Some((id, release.to_string(), size, built_in));
        } else if lower.contains("fix") && [".exe", ".zip", ".rar", ".7z"].iter().any(|x| lower.ends_with(x)) {
            addons.push(Addon {
                title: name,
                kind: "fix".into(),
                uris: vec![format!("https://freetp.org/engine/download.php?id={id}&area=")],
                referer: Some(url.to_string()),
                getfile_url: Some(format!("https://freetp.org/getfile-{id}")),
                delivery: None,
                optional: None,
                file_size: None,
            });
        }
    }
    let (id, release, file_size, built_in) = torrent?;
    Some(CatalogEntry {
        title,
        release,
        magnet: format!("{SCHEME}{id}"),
        info_hash: format!("ftp{id}"),
        file_size,
        upload_date: date,
        article_url: Some(url.to_string()),
        install_kind: if built_in { 2 } else if addons.is_empty() { 0 } else { 1 },
        addons,
        source: "freetp".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_breaks_version_tie() {
        assert_eq!(compare_versions("Sample v1.2 Build 111", "Sample v1.2 Build 112"), Some(std::cmp::Ordering::Less));
        let html = r#"<h2 class="title game-page__title">Sample</h2>
            <a href="/getfile-1">Sample v1.2 Build 111.torrent</a></p>
            <a href="/getfile-2">Sample v1.2 Build 112.torrent</a></p>"#;
        assert_eq!(parse_article(html, "test").unwrap().info_hash, "ftp2");
    }

    #[test]
    fn versions_and_multiple_links() {
        assert_eq!(compare_versions("Game v1.0", "Game v1.0.0"), Some(std::cmp::Ordering::Equal));
        assert_eq!(compare_versions("Game v1.0.1", "Game v1.0"), Some(std::cmp::Ordering::Greater));
        assert_ne!(release_key("Game v1.10"), release_key("Game v11.0"));
        assert_eq!(release_key("GAME-v1.10"), release_key("Game v1.10"));
        assert_eq!(compare_versions("Game build 20", "Game v2"), None);
        let html = r#"<h2 class="title game-page__title">Game</h2>
            <a href="/getfile-0">Game.torrent</a></p>
            <a href="/getfile-1">Game v1.9.torrent</a></p>
            <a href="/getfile-2">Game v1.10.TORRENT</a> [2 GB]</p>
            <a href="/getfile-3">Game v1.2.torrent</a></p>"#;
        let entry = parse_article(html, "test").unwrap();
        assert_eq!(entry.release, "Game v1.10");
        assert_eq!(entry.info_hash, "ftp2");
        assert_eq!(entry.file_size, "2 GB");
    }

    #[test]
    fn article() {
        let html = r#"<h2 class="title game-page__title">Mayday Airways играть по сети и интернету Онлайн</h2>
            <span>Дата: <b>02.12.2026</b></span>
            <p><a href="//freetp.org/getfile-21097" target="_blank">Скачать Mayday Airways v1.0 by Pioneer.torrent</a> <br>[0.1 Gb] + Встроен Стим фикс.</p>
            <p><a href="//freetp.org/getfile-21098" target="_blank">Скачать Mayday Airways Multiplayer Fix Online.exe</a> <br>[Устанавливаем в папку с игрой]</p>"#;
        let e = parse_article(html, "https://freetp.org/po-seti/7438-mayday-airways-igra-po-seti-besplatno.html").unwrap();
        assert_eq!(e.title, "Mayday Airways");
        assert_eq!(e.release, "Mayday Airways v1.0 by Pioneer");
        assert_eq!(e.magnet, "freetp-torrent:21097");
        assert_eq!(e.file_size, "0.1 GB");
        assert_eq!(e.upload_date, "2026-12-02T00:00:00");
        assert_eq!(e.install_kind, 2);
        assert_eq!(e.addons.len(), 1);
        assert!(e.addons[0].is_fix());
        assert_eq!(article_id(e.article_url.as_deref().unwrap()), Some(7438));
    }

    /// cargo test --lib fresh -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live() {
        let known: HashSet<u32> = [7361].into();
        let list = fetch(&known, &[], false).await.unwrap();
        println!("{} новинок", list.len());
        for e in list.iter().filter(|e| e.title.contains("Mayday")) {
            println!("{} | {} | {} | {}", e.release, e.file_size, e.upload_date, e.magnet);
        }
        assert!(list.iter().any(|e| e.title == "Mayday Airways"));
    }

    /// Версия со страницы игры: cargo test --lib fresh::tests::live_article -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_article() {
        let url = "https://freetp.org/po-seti/7438-mayday-airways-igra-po-seti-besplatno.html".to_string();
        let got = articles(vec![(1, url)]).await;
        let (_, e) = got.first().expect("страница не разобралась");
        println!("{} | {} | {} | {}", e.release, e.file_size, e.upload_date, e.info_hash);
    }
}
