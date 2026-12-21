// SPDX-License-Identifier: GPL-3.0-or-later
//! Поиск установщиков / exe, распаковка архивов, скачивание фиксов.

use crate::catalog::Addon;
use crate::sys::command;
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tokio::io::AsyncWriteExt;
use walkdir::WalkDir;

const ARCHIVE_EXT: &[&str] = &["zip", "rar", "7z", "iso"];
/// Пароли, которые обычно ставят на архивы с фиксами.
const ARCHIVE_PASSWORDS: &[&str] = &["", "online-fix.me", "freetp.org", "freetp"];

/// Служебные exe: имя начинается с этого (или содержит «_» + это).
/// Только однозначные префиксы — короткие вроде «be_», «7z», «update» прятали
/// настоящие exe игр (Updraft.exe, 7zombies.exe…), их сравниваем целиком ниже.
const JUNK_EXE: &[&str] = &[
    "unins",
    "uninstall",
    "vcredist",
    "vc_redist",
    "dxsetup",
    "dxwebsetup",
    "dotnetfx",
    "ndp4",
    "physx",
    "crashhandler",
    "crashreport",
    "unitycrashhandler",
    "ue4prereq",
    "ue5prereq",
    "prereq",
    "easyanticheat",
    "eac_",
    "battleye",
    "beservice",
    "launcherpatcher",
    "quicksfv",
    "oalinst",
    "xnafx",
    "cefprocess",
    "crs-",
    "notification_helper",
    "winecfg",
    "regedit",
    "iexplore",
    "wmplayer",
    "winrar",
    "unrar",
];

/// Служебные exe, которые узнаём только по полному имени (без .exe).
const JUNK_EXACT: &[&str] = &[
    "7z", "7za", "7zz", "7zg", "7zfm", "update", "updater", "wine", "wine64", "rundll32",
    "explorer", "redist", "directx", "dotnet", "be_launcher", "start_protected_game",
];

fn lower_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn is_exe(p: &Path) -> bool {
    p.extension()
        .map(|e| e.eq_ignore_ascii_case("exe"))
        .unwrap_or(false)
}

fn is_junk(p: &Path) -> bool {
    let n = lower_name(p);
    let stem = n.strip_suffix(".exe").unwrap_or(&n);
    JUNK_EXACT.contains(&stem)
        || JUNK_EXE
            .iter()
            .any(|j| n.starts_with(j) || n.contains(&format!("_{j}")))
        || p.components().any(|c| {
            let s = c.as_os_str().to_string_lossy().to_lowercase();
            matches!(
                s.as_str(),
                "_commonredist"
                    | "redist"
                    | "redistributables"
                    | "directx"
                    | "__installer"
                    | "support"
                    | "_redist"
                    | "prerequisites"
            )
        })
}

/// Ищет установщик (setup.exe и т.п.) в скачанной раздаче: сначала по имени,
/// затем — любой exe, который по содержимому оказался Inno Setup / NSIS.
pub fn find_installer(dir: &Path) -> Option<PathBuf> {
    let files: Vec<(usize, PathBuf)> = WalkDir::new(dir)
        .max_depth(5)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.depth(), e.into_path()))
        .collect();
    pick_installer(files)
}

/// То же, но только среди файлов `only` (раздача после обновления: в папке
/// могут лежать файлы прошлой версии, их установщик брать нельзя).
pub fn find_installer_among(root: &Path, only: &[PathBuf]) -> Option<PathBuf> {
    let files = only
        .iter()
        .filter(|p| p.is_file())
        .filter_map(|p| {
            let depth = p.strip_prefix(root).ok()?.components().count();
            (depth <= 5).then(|| (depth, p.clone()))
        })
        .collect();
    pick_installer(files)
}

fn pick_installer(files: Vec<(usize, PathBuf)>) -> Option<PathBuf> {
    let mut best: Option<(u8, usize, PathBuf)> = None;
    let mut by_signature: Vec<(usize, PathBuf)> = vec![];
    for (depth, path) in files {
        let p = path.as_path();
        if !is_exe(p) {
            continue;
        }
        let n = lower_name(p);
        if n.starts_with("unins") {
            continue;
        }
        let score = if n == "setup.exe" {
            3
        } else if n.starts_with("setup") || n.starts_with("install") {
            2
        } else if n.contains("setup") || n.contains("installer") {
            1
        } else {
            if depth <= 3 && !is_junk(p) {
                by_signature.push((depth, p.to_path_buf()));
            }
            continue;
        };
        if is_junk(p) && score < 3 {
            continue;
        }
        let better = match &best {
            None => true,
            // При равенстве — по пути: результат не зависит от порядка обхода папок.
            Some((s, d, bp)) => score > *s || (score == *s && (depth < *d || (depth == *d && p < bp.as_path()))),
        };
        if better {
            best = Some((score, depth, p.to_path_buf()));
        }
    }
    if best.is_some() {
        return best.map(|b| b.2);
    }
    by_signature.sort();
    by_signature
        .into_iter()
        .take(20)
        .map(|(_, p)| p)
        .find(|p| installer_kind(p).is_some())
}

/// Удаляет из папок рабочего стола ярлыки сайтов, появившиеся после `since`:
/// интернет-ярлыки .url и ярлыки с «сайт»/FreeTP/Online-Fix в названии.
pub fn remove_site_shortcuts(desktops: &[PathBuf], since: SystemTime) -> usize {
    let mut n = 0;
    for d in desktops {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let name = lower_name(&p);
            let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
            let site_name = ["freetp", "online-fix", "onlinefix", "сайт", "site", "www"]
                .iter()
                .any(|k| name.contains(k));
            let candidate = ext == "url" || (site_name && matches!(ext.as_str(), "lnk" | "desktop"));
            if !candidate {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            let newest = [meta.created().ok(), meta.modified().ok()].into_iter().flatten().max();
            if newest.is_some_and(|t| t >= since) && std::fs::remove_file(&p).is_ok() {
                n += 1;
            }
        }
    }
    n
}

/// Похоже ли на установщик: по имени или по содержимому.
pub fn looks_like_installer(p: &Path) -> bool {
    let n = lower_name(p);
    if n.starts_with("unins") {
        return false;
    }
    n.starts_with("setup") || n.starts_with("install") || n.contains("setup") || installer_kind(p).is_some()
}

#[cfg(test)]
mod junk_tests {
    use std::path::Path;
    #[test]
    fn junk_names() {
        for j in ["unins000.exe", "vc_redist.x64.exe", "7z.exe", "UnityCrashHandler64.exe", "BEService.exe", "game/_CommonRedist/x.exe"] {
            assert!(super::is_junk(Path::new(j)), "{j}");
        }
        for g in ["Updraft.exe", "7zombies.exe", "Wineland.exe", "ExplorerOfWorlds.exe", "Bendy.exe", "NDPGame.exe"] {
            assert!(!super::is_junk(Path::new(g)), "{g}");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InstallerKind {
    /// Inno Setup: /DIR="папка" /SILENT
    Inno,
    /// NSIS: /S /D=папка (последним аргументом, без кавычек)
    Nsis,
}

/// Тип установщика по содержимому первых мегабайт exe.
pub fn installer_kind(path: &Path) -> Option<InstallerKind> {
    use std::io::Read;
    if !is_exe(path) {
        return None;
    }
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(4 * 1024 * 1024)
        .read_to_end(&mut head)
        .ok()?;
    let has = |needle: &[u8]| head.windows(needle.len()).any(|w| w == needle);
    if has(b"Inno Setup") {
        Some(InstallerKind::Inno)
    } else if has(b"Nullsoft") || has(b"NullsoftInst") {
        Some(InstallerKind::Nsis)
    } else {
        None
    }
}

/// Архивы в корне раздачи (если игра лежит в .zip/.rar/.7z/.iso).
pub fn find_archives(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = WalkDir::new(dir)
        .max_depth(2)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if !ARCHIVE_EXT.contains(&ext.as_str()) {
                return false;
            }
            // Многотомные rar: берём только первую часть.
            let n = lower_name(p);
            !(n.contains(".part")
                && !n.contains(".part1.")
                && !n.contains(".part01.")
                && !n.contains(".part001."))
        })
        .collect();
    v.sort();
    v
}

/// Кандидаты на исполняемый файл игры, самые вероятные — первыми.
/// `since` — брать только exe, созданные/изменённые после этого момента
/// (на Windows так находим, куда установщик поставил игру).
pub fn find_game_exes(
    roots: &[PathBuf],
    max_depth: usize,
    since: Option<SystemTime>,
) -> Vec<String> {
    let mut found: Vec<(u64, usize, PathBuf)> = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        let walker = WalkDir::new(root)
            .max_depth(max_depth)
            .into_iter()
            .filter_entry(|e| {
                let n = e.file_name().to_string_lossy().to_lowercase();
                // В префиксе пропускаем системные каталоги Windows.
                !matches!(
                    n.as_str(),
                    "windows"
                        | "programdata"
                        | "appdata"
                        | "temp"
                        | "internet explorer"
                        | "windows nt"
                        | "windows media player"
                        | "common files"
                        | "microsoft.net"
                )
            });
        for e in walker.flatten() {
            let p = e.path();
            if !e.file_type().is_file() || !is_exe(p) || is_junk(p) {
                continue;
            }
            let n = lower_name(p);
            if n.contains("setup") || n.contains("install") {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            let size = meta.len();
            if size < 64 * 1024 {
                continue;
            }
            if let Some(since) = since {
                let newest = [meta.created().ok(), meta.modified().ok()]
                    .into_iter()
                    .flatten()
                    .max();
                if newest.map_or(true, |t| t < since) {
                    continue;
                }
            }
            found.push((size, e.depth(), p.to_path_buf()));
        }
    }
    // Shipping-сборки UE и крупные exe — вероятнее всего сама игра.
    found.sort_by(|a, b| {
        let sa = lower_name(&a.2).contains("shipping") as u8;
        let sb = lower_name(&b.2).contains("shipping") as u8;
        sb.cmp(&sa).then(b.0.cmp(&a.0)).then(a.1.cmp(&b.1))
    });
    found.dedup_by(|a, b| a.2 == b.2);
    found
        .into_iter()
        .take(40)
        .map(|f| f.2.to_string_lossy().to_string())
        .collect()
}

/// Reject absolute paths, parent components, drive prefixes and alternate streams on every OS.
fn safe_archive_path(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['/', '\\']) && !name.contains(':')
        && !name.chars().any(char::is_control)
        && name.split(['/', '\\']).all(|part| !part.is_empty() && part != "." && part != "..")
}

fn validate_7z_listing(list: &str) -> anyhow::Result<()> {
    let mut paths = 0usize;
    for line in list.lines() {
        if let Some(path) = line.strip_prefix("Path = ") {
            paths += 1;
            if !safe_archive_path(path) { anyhow::bail!("Небезопасный путь в архиве: {path:?}"); }
        } else if let Some((key, value)) = line.split_once(" = ") {
            if matches!(key, "Symbolic Link" | "Hard Link" | "Copy Link") && !value.trim().is_empty() {
                anyhow::bail!("Ссылки в архиве не поддерживаются");
            }
            if key == "Alternate Stream" && value.trim() == "+" {
                anyhow::bail!("Альтернативные потоки в архиве не поддерживаются");
            }
            if key == "Attributes" && value.split_whitespace().any(|s| s.len() >= 10 && matches!(s.as_bytes()[0], b'l' | b'b' | b'c' | b'p' | b's')) {
                anyhow::bail!("Ссылки и специальные файлы в архиве не поддерживаются");
            }
        } else if !line.is_empty() && !line.contains(" = ") {
            anyhow::bail!("Не удалось безопасно прочитать список файлов архива");
        }
    }
    if paths == 0 { anyhow::bail!("Архив пуст или его содержимое нельзя проверить"); }
    Ok(())
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() { return true; }
    #[cfg(windows)]
    { use std::os::windows::fs::MetadataExt; if meta.file_attributes() & 0x400 != 0 { return true; } }
    false
}

/// Copy only ordinary files into a destination without traversing existing links.
fn merge_checked(src: &Path, dst: &Path) -> anyhow::Result<usize> {
    std::fs::create_dir_all(dst)?;
    if is_link(&std::fs::symlink_metadata(dst)?) { anyhow::bail!("Папка назначения является ссылкой"); }
    let mut count = 0;
    for item in WalkDir::new(src).min_depth(1).follow_links(false) {
        let item = item?;
        let meta = std::fs::symlink_metadata(item.path())?;
        if is_link(&meta) || !(meta.is_dir() || meta.is_file()) { anyhow::bail!("Архив содержит ссылку или специальный файл"); }
        let rel = item.path().strip_prefix(src)?;
        let name = rel.to_str().ok_or_else(|| anyhow::anyhow!("Имя файла не является UTF-8"))?;
        if !safe_archive_path(name) { anyhow::bail!("Небезопасное имя файла: {name:?}"); }
        let mut target = dst.to_path_buf();
        for component in rel.components() {
            target.push(component);
            if let Ok(existing) = std::fs::symlink_metadata(&target) {
                if is_link(&existing) { anyhow::bail!("Путь назначения содержит ссылку: {}", target.display()); }
            }
        }
        if meta.is_dir() { std::fs::create_dir_all(&target)?; }
        else {
            if let Some(parent) = target.parent() { std::fs::create_dir_all(parent)?; }
            std::fs::copy(item.path(), &target)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Inspect 7-Zip technical metadata before extracting into an isolated temporary directory.
pub fn extract(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    let bin = crate::sys::seven_zip().ok_or_else(|| anyhow::anyhow!("Для безопасной распаковки установите 7-Zip (7z или 7zz)"))?;
    let mut last_err = String::new();
    for pw in ARCHIVE_PASSWORDS {
        let listing = command(&bin).args(["l", "-slt", "-ba", "-sccUTF-8"])
            .arg(format!("-p{pw}")).arg("--").arg(archive).stdin(std::process::Stdio::null()).output()?;
        if !listing.status.success() { last_err = String::from_utf8_lossy(&listing.stderr).trim().to_string(); continue; }
        let listing = std::str::from_utf8(&listing.stdout)?;
        validate_7z_listing(listing)?;
        let work = tempfile::Builder::new().prefix("ofl-extract-").tempdir()?;
        let out = command(&bin).args(["x", "-y", "-sccUTF-8"])
            .arg(format!("-p{pw}")).arg(format!("-o{}", work.path().display()))
            .arg("--").arg(archive).stdin(std::process::Stdio::null()).output()?;
        if !out.status.success() { last_err = String::from_utf8_lossy(&out.stderr).trim().to_string(); continue; }
        merge_checked(work.path(), dest)?;
        return Ok(());
    }
    anyhow::bail!("Не удалось распаковать {}: {last_err}", archive.display())
}

/// Скачивает файл фикса по прямой ссылке. Возвращает путь к файлу.
pub async fn download_addon(addon: &Addon, dest_dir: &Path) -> anyhow::Result<PathBuf> {
    let url = addon
        .uris
        .first()
        .ok_or_else(|| anyhow::anyhow!("У фикса нет ссылки"))?;
    tokio::fs::create_dir_all(dest_dir).await?;

    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) OnlineFix-Launcher/0.1")
        .cookie_store(true)
        .connect_timeout(std::time::Duration::from_secs(15))
        // Общего лимита нет (файл может быть большим), но зависшее соединение обрываем.
        .read_timeout(std::time::Duration::from_secs(60))
        .build()?;

    // Сайт иногда требует сначала открыть страницу getfile (ставит cookie).
    if let Some(gf) = &addon.getfile_url {
        let _ = client.get(gf).send().await;
    }
    let mut req = client.get(url);
    if let Some(r) = &addon.referer {
        req = req.header(reqwest::header::REFERER, r);
    }
    let resp = req.send().await?.error_for_status()?;

    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    if ctype.contains("text/html") {
        anyhow::bail!("Сайт вернул страницу вместо файла (возможно, защита от ботов). Скачайте фикс вручную со страницы игры.");
    }

    let filename = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(|cd| {
            let re = regex::Regex::new(r#"filename\*?=(?:UTF-8'')?"?([^";]+)"?"#).ok()?;
            re.captures(cd).map(|c| {
                urlencoding::decode(&c[1])
                    .map(|s| s.into_owned())
                    .unwrap_or_else(|_| c[1].to_string())
            })
        })
        .map(|n| n.replace(['/', '\\'], "_"))
        .unwrap_or_else(|| format!("{}.zip", sanitize(&addon.title)));

    let path = dest_dir.join(filename);
    let mut file = tokio::fs::File::create(&path).await?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        file.write_all(&chunk?).await?;
    }
    file.flush().await?;
    Ok(path)
}

/// Копирует содержимое `src` поверх `dst` (для установки фикса в папку игры).
pub fn copy_over(src: &Path, dst: &Path) -> anyhow::Result<usize> {
    // Если архив содержит единственную папку — заходим внутрь.
    let mut root = src.to_path_buf();
    loop {
        let entries: Vec<_> = std::fs::read_dir(&root)?.flatten().collect();
        if entries.len() == 1
            && entries[0].file_type()?.is_dir()
            && !dst.join(entries[0].file_name()).exists()
        {
            root = entries[0].path();
        } else {
            break;
        }
    }
    merge_checked(&root, dst)
}

pub fn sanitize(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    out.trim_matches('_').chars().take(60).collect()
}

/// Фикс в виде установщика Inno Setup (так часто раздаёт freetp.org) —
/// его не распаковать архиватором, нужно запускать.
pub fn is_inno_installer(path: &Path) -> bool {
    installer_kind(path) == Some(InstallerKind::Inno)
}

/// Есть ли в папке игры файлы фикса: Online-Fix (OnlineFix64.dll, OnlineFix.ini),
/// FreeTP (SteamFix64.dll, SteamFix.ini) или эмулятор Steam, которым FreeTP
/// делает онлайн во многих раздачах (Goldberg: steam_settings/ или
/// settings/user_steam_id.txt; SmartSteamEmu; steam_emu.ini).
pub fn fix_present(dir: &Path) -> bool {
    walkdir::WalkDir::new(dir)
        .max_depth(3)
        .into_iter()
        .flatten()
        .any(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if e.file_type().is_dir() {
                return n == "steam_settings" || n == "smartsteamemu";
            }
            ((n.starts_with("onlinefix") || n.starts_with("steamfix"))
                && (n.ends_with(".dll") || n.ends_with(".ini")))
                || matches!(
                    n.as_str(),
                    "user_steam_id.txt" | "steam_emu.ini" | "smartsteamemu.ini" | "steam_interfaces.txt"
                )
        })
}

#[cfg(test)]
mod archive_security_tests {
    use super::*;
    #[test]
    fn rejects_unsafe_archive_names_and_links() {
        for name in ["../outside", "/absolute", "C:\\temp\\file", "dir/../../escape", "file:stream", "dir\\..\\escape"] {
            assert!(!safe_archive_path(name), "{name}");
        }
        assert!(safe_archive_path("game/data/file.dll"));
        assert!(validate_7z_listing("Path = game/file.dll\nSize = 5\nAttributes = A -rw-r--r--\nSymbolic Link = \nHard Link = \nCopy Link = \n").is_ok());
        assert!(validate_7z_listing("Path = ../escape\nSize = 5\n").is_err());
        assert!(validate_7z_listing("Path = link\nSymbolic Link = ../../outside\n").is_err());
        assert!(validate_7z_listing("Path = link\nAttributes = A lrwxrwxrwx\n").is_err());
    }
    #[test]
    fn merges_regular_files() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("source");
        let dst = work.path().join("destination");
        std::fs::create_dir_all(src.join("data")).unwrap();
        std::fs::write(src.join("data/game.txt"), b"safe").unwrap();
        assert_eq!(merge_checked(&src, &dst).unwrap(), 1);
        assert_eq!(std::fs::read(dst.join("data/game.txt")).unwrap(), b"safe");
    }
    #[cfg(windows)]
    #[test]
    fn winrar_archive_unpacks_with_bundled_archiver() {
        let Some(rar) = crate::sys::winrar().and_then(|p| p.parent().map(|p| p.join("Rar.exe"))).filter(|p| p.is_file()) else { return };
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("sample.txt");
        std::fs::write(&source, b"rar-ok").unwrap();
        let archive = work.path().join("sample.rar");
        let status = command(rar).args(["a", "-idq", "-ep"]).arg(&archive).arg(&source).status().unwrap();
        assert!(status.success());
        let dest = work.path().join("out");
        extract(&archive, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("sample.txt")).unwrap(), b"rar-ok");
    }
    #[test]
    fn real_7z_roundtrip_when_available() {
        let Some(bin) = crate::sys::seven_zip() else { return };
        let work = tempfile::tempdir().unwrap();
        let file = work.path().join("hello.txt");
        std::fs::write(&file, b"hello").unwrap();
        let archive = work.path().join("test.7z");
        let status = command(bin).arg("a").arg(&archive).arg(&file).status().unwrap();
        assert!(status.success());
        let dest = work.path().join("out");
        extract(&archive, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("hello.txt")).unwrap(), b"hello");
    }
}
