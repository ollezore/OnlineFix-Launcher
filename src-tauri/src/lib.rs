// OnlineFix-Launcher — лаунчер игр FreeTP / Online-Fix для Linux
// Copyright (C) 2026  OnlineFix-Launcher contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

mod catalog;
mod fresh;
mod covers;
mod files;
mod library;
mod popular;
mod proton;
mod sys;

use catalog::{CatalogEntry, Fetch};
use library::{Game, Settings, Status};
use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, ListenerOptions, ManagedTorrent, Session, SessionOptions,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

type CmdResult<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

pub struct AppState {
    data_dir: PathBuf,
    settings: Mutex<Settings>,
    games: Mutex<Vec<Game>>,
    session: tokio::sync::OnceCell<Arc<Session>>,
    torrents: Mutex<HashMap<String, Arc<ManagedTorrent>>>,
    /// Торренты, для которых ещё ищутся метаданные: id игры -> время старта.
    pending: Mutex<HashMap<String, std::time::Instant>>,
    /// id игры -> pid запущенного процесса (игра или установщик).
    running: Mutex<HashMap<String, u32>>,
    /// Игры/установщики, которые пользователь остановил кнопкой «Остановить».
    stopped: Mutex<std::collections::HashSet<String>>,
    /// Кэш обложек: название игры -> URL картинки (None — не найдено в Steam).
    covers: Mutex<HashMap<String, Option<String>>>,
}

impl AppState {
    fn games_file(&self) -> PathBuf {
        self.data_dir.join("library.json")
    }
    fn settings_file(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }
    fn save_games(&self) {
        // Снимок и запись под одним замком: иначе более старый снимок
        // мог бы записаться поверх свежего.
        static ORDER: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _order = ORDER.lock();
        let games = self.games.lock().clone();
        if let Err(e) = library::save_json_with_backup(&self.games_file(), &games) {
            eprintln!("library save error: {e}");
        }
    }
    fn game(&self, id: &str) -> CmdResult<Game> {
        self.games
            .lock()
            .iter()
            .find(|g| g.id == id)
            .cloned()
            .ok_or_else(|| "Игра не найдена".to_string())
    }
    fn update<F: FnOnce(&mut Game)>(&self, id: &str, f: F) {
        if let Some(g) = self.games.lock().iter_mut().find(|g| g.id == id) {
            f(g);
        }
        self.save_games();
    }
    async fn session(&self) -> CmdResult<Arc<Session>> {
        let settings = self.settings.lock().clone();
        self.session
            .get_or_try_init(|| async move {
                std::fs::create_dir_all(&settings.games_dir).map_err(err)?;
                let mut opts = SessionOptions {
                    listen: Some(ListenerOptions {
                        enable_upnp_port_forwarding: true,
                        ..Default::default()
                    }),
                    client_name_and_version: Some("OnlineFix-Launcher/0.1".into()),
                    ..Default::default()
                };
                if settings.download_limit_mbps > 0 {
                    opts.ratelimits.download_bps =
                        NonZeroU32::new(settings.download_limit_mbps.saturating_mul(1024 * 1024));
                }
                Session::new_with_opts(settings.games_dir.clone(), opts)
                    .await
                    .map_err(err)
            })
            .await
            .cloned()
    }
    fn resolve_proton(&self, game: &Game) -> CmdResult<PathBuf> {
        if sys::IS_WINDOWS {
            return Ok(PathBuf::new()); // на Windows игры запускаются напрямую
        }
        let list = proton::list_protons();
        let want = game
            .proton
            .clone()
            .or_else(|| self.settings.lock().proton.clone());
        let chosen = want
            .and_then(|w| list.iter().find(|p| p.name == w).cloned())
            .or_else(|| list.first().cloned())
            .ok_or_else(|| {
                "Proton не найден. Установите Proton через Steam или GE-Proton в ~/.steam/root/compatibilitytools.d".to_string()
            })?;
        Ok(PathBuf::from(chosen.path))
    }
}

/// Библиотека: битый файл не превращаем молча в пустую библиотеку (следующее
/// сохранение затёрло бы его) — откладываем копию и берём резервную.
fn load_library(path: &Path) -> Vec<Game> {
    match library::try_load_json::<Vec<Game>>(path) {
        Ok(Some(g)) => return g,
        Ok(None) => {}
        Err(e) => {
            eprintln!("library.json повреждён: {e}");
            let keep = path.with_extension(format!("json.broken-{}", library::now()));
            let _ = std::fs::copy(path, keep);
        }
    }
    library::try_load_json::<Vec<Game>>(&path.with_extension("json.bak"))
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn notify(app: &AppHandle) {
    let _ = app.emit("library-changed", ());
}

fn toast(app: &AppHandle, msg: impl Into<String>) {
    let _ = app.emit("toast", msg.into());
}

// ───────────────────────── Загрузки ─────────────────────────

async fn start_torrent(app: AppHandle, game: Game) -> CmdResult<()> {
    let state = app.state::<AppState>();
    state.update(&game.id, |g| g.last_error = None);
    let session = state.session().await?;
    std::fs::create_dir_all(game.download_dir()).map_err(err)?;
    state
        .pending
        .lock()
        .insert(game.id.clone(), std::time::Instant::now());
    notify(&app);
    let source = match fresh::getfile_page(&game.magnet) {
        Some(page) => fresh_torrent(&app, &game, &page).await.map(AddTorrent::from_bytes),
        None => Ok(AddTorrent::from_url(catalog::normalize_magnet(&game.magnet))),
    };
    let source = match source {
        Ok(s) => s,
        Err(e) => {
            state.pending.lock().remove(&game.id);
            return Err(e);
        }
    };
    let resp = session
        .add_torrent(
            source,
            Some(AddTorrentOptions {
                output_folder: Some(game.download_dir().to_string_lossy().to_string()),
                overwrite: true,
                ..Default::default()
            }),
        )
        .await;
    state.pending.lock().remove(&game.id);
    let handle = match resp.map_err(err)? {
        librqbit::AddTorrentResponse::Added(_, handle) => handle,
        librqbit::AddTorrentResponse::AlreadyManaged(_, _) => {
            return Err("Эта раздача уже загружается для другой игры. Дождитесь завершения и повторите обновление.".into());
        }
        librqbit::AddTorrentResponse::ListOnly(_) => return Err("Торрент не добавлен".into()),
    };
    // Игру могли удалить, пока искались метаданные.
    if state.game(&game.id).is_err() {
        let _ = session
            .delete(TorrentIdOrHash::Id(handle.id()), false)
            .await;
        return Ok(());
    }
    if game.magnet.starts_with(fresh::SCHEME) {
        // Настоящий хеш становится известен только после скачивания .torrent.
        let hash = handle.info_hash().as_string();
        state.update(&game.id, |g| g.info_hash = hash);
    }
    state
        .torrents
        .lock()
        .insert(game.id.clone(), handle.clone());
    notify(&app);

    let id = game.id.clone();
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let res = handle.wait_until_completed().await;
        let state = app2.state::<AppState>();
        match res {
            Ok(()) => {
                // Раздачу останавливаем: установщик/игра могут менять файлы.
                if let Ok(s) = state.session().await {
                    let _ = s.delete(TorrentIdOrHash::Id(handle.id()), false).await;
                }
                state.torrents.lock().remove(&id);
                let release_files = handle
                    .with_metadata(|meta| {
                        meta.file_infos
                            .iter()
                            .map(|f| game.download_dir().join(&f.relative_filename))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                state.update(&id, |g| g.release_files = release_files.clone());
                let updating = state.game(&id).map(|g| g.update_from.is_some()).unwrap_or(false);
                if updating {
                    let executables: Vec<PathBuf> = release_files
                        .iter()
                        .filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
                        .cloned()
                        .collect();
                    finish_update_download(&app2, &id, &executables).await;
                } else {
                    state.update(&id, |g| {
                        if g.status == Status::Downloading {
                            g.status = Status::Preparing;
                        }
                    });
                    notify(&app2);
                    prepare_game(&app2, &id).await;
                }
            }
            Err(e) => {
                state.update(&id, |g| g.last_error = Some(e.to_string()));
            }
        }
        notify(&app2);
    });
    Ok(())
}

/// Шаги после скачивания: проверка файлов → создание префикса → готово к установке.
/// Сама установка запускается отдельно (кнопка «Установить»).
async fn prepare_game(app: &AppHandle, id: &str) {
    let state = app.state::<AppState>();
    let Ok(game) = state.game(id) else { return };
    let fail = |msg: String| {
        state.update(id, |g| {
            g.status = Status::Downloaded;
            g.last_error = Some(msg.clone());
        });
        notify(app);
    };

    // 1. Проверка: файлы раздачи на месте.
    let dl = game.download_dir();
    let has_files = tokio::task::spawn_blocking(move || {
        std::fs::read_dir(&dl).map(|mut r| r.next().is_some()).unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    if !has_files {
        return fail("Скачанные файлы не найдены в папке игры".into());
    }

    // 2. Префикс (только Linux). Нет Proton — не страшно, создастся при установке.
    if !sys::IS_WINDOWS {
        match state.resolve_proton(&game) {
            Ok(proton_dir) => {
                toast(app, format!("«{}»: создаю префикс…", game.title));
                let compat = game.compat_dir();
                let use_umu = state.settings.lock().use_umu;
                let log = state.settings.lock().proton_log.then(|| game.dir.join("prefix.log"));
                let res = tokio::task::spawn_blocking(move || proton::init_prefix(&proton_dir, &compat, use_umu, log))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()));
                if let Err(e) = res {
                    return fail(e);
                }
            }
            Err(e) => toast(app, format!("Префикс создам при установке: {e}")),
        }
    }

    // 3. Готово к установке.
    state.update(id, |g| {
        if g.status == Status::Preparing {
            g.status = Status::Downloaded;
        }
    });
    notify(app);
    toast(app, format!("«{}» скачана, префикс готов — можно устанавливать", game.title));
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DownloadInfo {
    id: String,
    state: String,
    progress_bytes: u64,
    total_bytes: u64,
    speed_bps: u64,
    eta_secs: Option<u64>,
    /// Сколько секунд уже ищутся метаданные (для state = "metadata").
    waiting_secs: Option<u64>,
    error: Option<String>,
}

#[tauri::command]
fn downloads(state: State<AppState>) -> Vec<DownloadInfo> {
    let pending: Vec<DownloadInfo> = state
        .pending
        .lock()
        .iter()
        .map(|(id, t)| DownloadInfo {
            id: id.clone(),
            state: "metadata".into(),
            progress_bytes: 0,
            total_bytes: 0,
            speed_bps: 0,
            eta_secs: None,
            waiting_secs: Some(t.elapsed().as_secs()),
            error: None,
        })
        .collect();
    let mut list: Vec<DownloadInfo> = state
        .torrents
        .lock()
        .iter()
        .map(|(id, h)| {
            let s = h.stats();
            let speed = s
                .live
                .as_ref()
                .map(|l| (l.download_speed.mbps * 1024.0 * 1024.0) as u64)
                .unwrap_or(0);
            let left = s.total_bytes.saturating_sub(s.progress_bytes);
            DownloadInfo {
                id: id.clone(),
                state: if h.is_paused() {
                    "paused".into()
                } else {
                    s.state.to_string()
                },
                progress_bytes: s.progress_bytes,
                total_bytes: s.total_bytes,
                speed_bps: speed,
                eta_secs: (speed > 0).then(|| left / speed),
                waiting_secs: None,
                error: s.error,
            }
        })
        .collect();
    list.extend(pending);
    list
}

#[tauri::command]
async fn pause_download(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let h = state
        .torrents
        .lock()
        .get(&id)
        .cloned()
        .ok_or("Загрузка не найдена")?;
    state.session().await?.pause(&h).await.map_err(err)
}

#[tauri::command]
async fn resume_download(app: AppHandle, state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let h = state.torrents.lock().get(&id).cloned();
    if let Some(h) = h {
        return state.session().await?.unpause(&h).await.map_err(err);
    }
    // Торрента нет: прошлый запуск не удался — пробуем заново.
    let game = state.game(&id)?;
    if game.status != Status::Downloading || state.pending.lock().contains_key(&id) {
        return Ok(());
    }
    tauri::async_runtime::spawn(async move {
        if let Err(e) = start_torrent(app.clone(), game.clone()).await {
            app.state::<AppState>()
                .update(&game.id, |g| g.last_error = Some(e));
        }
        notify(&app);
    });
    Ok(())
}

// ───────────────────────── Каталог ─────────────────────────

#[tauri::command]
async fn get_catalog(
    app: AppHandle,
    state: State<'_, AppState>,
    refresh: bool,
    catalog: Option<String>,
) -> CmdResult<catalog::CatalogResp> {
    let cache = state.data_dir.join("cache");
    if catalog.as_deref() == Some("onlinefix") {
        return load_onlinefix(&app, &cache, Fetch::catalog(refresh)).await;
    }
    let source = state.settings.lock().source.clone();
    catalog::load(&cache, &source, Fetch::catalog(refresh)).await.map_err(err)
}

/// Новинки с самого FreeTP, которых ещё нет в базе.
#[tauri::command]
async fn fresh_catalog(state: State<'_, AppState>, refresh: bool) -> CmdResult<Vec<CatalogEntry>> {
    let cache = state.data_dir.join("cache");
    let source = state.settings.lock().source.clone();
    let base = catalog::load(&cache, &source, Fetch::Cached).await.map_err(err)?;
    let known = base
        .entries
        .iter()
        .filter_map(|e| e.article_url.as_deref().and_then(fresh::article_id))
        .collect::<std::collections::HashSet<_>>();
    // Без ссылок на статьи (запасная база) сравнивать не с чем.
    if known.is_empty() {
        return Ok(vec![]);
    }
    fresh::load(&cache, &known, refresh).await.map_err(err)
}

/// .torrent новинки: берём сохранённый или скачиваем со страницы FreeTP.
async fn fresh_torrent(app: &AppHandle, game: &Game, page: &str) -> CmdResult<Vec<u8>> {
    let name = game.magnet.trim_start_matches(fresh::SCHEME);
    let saved = game.dir.join(format!("freetp-{name}.torrent"));
    if let Ok(b) = std::fs::read(&saved) {
        return Ok(b);
    }
    let file = download_in_webview(app, page, &game.dir.join("torrent")).await?;
    let bytes = std::fs::read(&file).map_err(err)?;
    if bytes.first() != Some(&b'd') {
        return Err("Сайт отдал не торрент-файл".into());
    }
    // Не rename: на Linux WebKit может положить файл на другой раздел, чем папка
    // игры (os error 18). Содержимое уже прочитано — просто записываем копию.
    std::fs::write(&saved, &bytes).map_err(err)?;
    let _ = std::fs::remove_file(&file);
    Ok(bytes)
}

/// База Online-Fix: оригинал (через WebView) → зеркала GitHub → кэш.
async fn load_onlinefix(
    app: &AppHandle,
    cache: &Path,
    mode: Fetch,
) -> CmdResult<catalog::CatalogResp> {
    #[derive(Serialize, Deserialize, Default)]
    struct Meta {
        origin: String,
    }
    let file = cache.join("catalog-onlinefix.json");
    let meta_file = cache.join("catalog-onlinefix.meta.json");
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().map(|e| e.as_secs() < 6 * 3600).unwrap_or(false))
        .unwrap_or(false);
    let parse = |bytes: &[u8], origin: String| -> CmdResult<catalog::CatalogResp> {
        let entries = catalog::parse(bytes, "onlinefix").map_err(err)?;
        if entries.is_empty() {
            return Err("база пустая".into());
        }
        Ok(catalog::CatalogResp {
            newest: catalog::newest(&entries),
            origin,
            entries,
        })
    };
    let from_cache = || -> CmdResult<catalog::CatalogResp> {
        let bytes = std::fs::read(&file).map_err(err)?;
        let meta: Meta = library::load_json(&meta_file);
        parse(
            &bytes,
            if meta.origin.is_empty() {
                "кэш".into()
            } else {
                meta.origin
            },
        )
    };
    if mode == Fetch::Cached && fresh {
        if let Ok(r) = from_cache() {
            return Ok(r);
        }
    }

    let _ = std::fs::create_dir_all(cache);
    let mut errors = vec![];
    let mut candidates: Vec<(Vec<u8>, String)> = vec![];
    match fetch_json_via_webview(app, catalog::ONLINEFIX_ORIGINAL, &cache.join("wv")).await {
        Ok(b) => candidates.push((b, "hydralinks.cloud (оригинал)".into())),
        Err(e) => errors.push(format!("hydralinks.cloud: {e}")),
    }
    if candidates.is_empty() {
        for m in catalog::ONLINEFIX_MIRRORS {
            match catalog::download(m).await {
                Ok(b) => {
                    let name = m.split('/').skip(3).take(2).collect::<Vec<_>>().join("/");
                    candidates.push((b, format!("зеркало GitHub · {name}")));
                }
                Err(e) => errors.push(format!("{m}: {e}")),
            }
        }
    }
    // Из доступных берём самую свежую базу.
    let best = candidates
        .into_iter()
        .filter_map(|(b, origin)| parse(&b, origin.clone()).ok().map(|r| (b, r)))
        .max_by(|a, b| a.1.newest.cmp(&b.1.newest));
    match best {
        Some((bytes, resp)) => {
            let _ = std::fs::write(&file, &bytes);
            let _ = library::save_json(
                &meta_file,
                &Meta {
                    origin: resp.origin.clone(),
                },
            );
            Ok(resp)
        }
        None if mode == Fetch::Live => Err(format!("База Online-Fix недоступна: {}", errors.join("; "))),
        None => from_cache().map_err(|_| {
            format!(
                "Не удалось загрузить базу Online-Fix: {}",
                errors.join("; ")
            )
        }),
    }
}

#[tauri::command]
async fn add_game(
    app: AppHandle,
    state: State<'_, AppState>,
    entry: CatalogEntry,
    dir: Option<String>,
    prefix_dir: Option<String>,
) -> CmdResult<Game> {
    // dir — папка, выбранная пользователем в диалоге; внутри неё создаётся папка игры.
    let games_dir = match dir.map(|d| d.trim().to_string()).filter(|d| !d.is_empty()) {
        Some(d) => {
            let p = expand_home(PathBuf::from(d));
            if !p.is_absolute() {
                return Err("Укажите полный путь к папке".into());
            }
            std::fs::create_dir_all(&p).map_err(|e| format!("Не удалось создать папку: {e}"))?;
            p
        }
        None => state.settings.lock().games_dir.clone(),
    };
    let mut game = Game::from_entry(&entry, &games_dir);
    // Папка для префиксов, выбранная отдельно (только Linux). Внутри — папка игры.
    let prefixes = prefix_dir
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty() && !sys::IS_WINDOWS)
        .map(|d| expand_home(PathBuf::from(d)));
    if let Some(p) = prefixes {
        if !p.is_absolute() {
            return Err("Укажите полный путь к папке префиксов".into());
        }
        if let Some(fs) = sys::fs_type(&p).filter(|f| sys::fs_unsuitable_for_prefix(f)) {
            return Err(format!(
                "Папка префиксов на {fs}: там Proton не работает (нужны симлинки). Выберите папку на разделе Linux (ext4, btrfs…)"
            ));
        }
        std::fs::create_dir_all(&p).map_err(|e| format!("Не удалось создать папку префиксов: {e}"))?;
        game.prefix_dir = Some(p.join(&game.id));
    } else if let Some(fs) = sys::fs_type(&games_dir).filter(|f| sys::fs_unsuitable_for_prefix(f)) {
        // Папка игр на разделе Windows (NTFS/exFAT/FAT): игра может лежать там,
        // а префикс Proton — нет. Переносим префикс в домашнюю папку.
        game.prefix_dir = Some(state.data_dir.join("prefixes").join(&game.id));
        toast(
            &app,
            format!("Диск с играми — {fs}: префикс Proton будет в домашней папке, игра — на выбранном диске"),
        );
    }
    if state
        .games
        .lock()
        .iter()
        .any(|g| g.info_hash == game.info_hash || g.magnet == game.magnet)
    {
        return Err("Эта раздача уже в библиотеке".into());
    }
    state.games.lock().push(game.clone());
    state.save_games();
    notify(&app);
    // Метаданные по magnet могут искаться долго — не блокируем интерфейс.
    let (app2, g2) = (app.clone(), game.clone());
    tauri::async_runtime::spawn(async move {
        if let Err(e) = start_torrent(app2.clone(), g2.clone()).await {
            app2.state::<AppState>()
                .update(&g2.id, |g| g.last_error = Some(e));
            notify(&app2);
        }
    });
    Ok(game)
}

// ───────────────────────── Библиотека ─────────────────────────

// ───────────────────────── Обновление самого лаунчера ─────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppUpdate {
    version: String,
    current: String,
    notes: Option<String>,
    date: Option<String>,
    manual_install_reason: Option<&'static str>,
}

#[cfg(target_os = "linux")]
const APPIMAGE_UPDATE_ACCESS: &str = "Переместите AppImage в папку, куда у вас есть право записи, запустите его оттуда и повторите обновление.";

fn launcher_manual_update_reason(app: &AppHandle) -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        use tauri::utils::{config::BundleType, platform::bundle_type};

        if Path::new("/.flatpak-info").is_file() {
            return Some(
                "Обновите установленный Flatpak или скачайте новый пакет со страницы релизов.",
            );
        }
        let env = app.env();
        if let Some(appimage) = env.appimage.as_deref() {
            // Tauri replaces the AppImage by renaming it. This needs write
            // access to the directory, even if the AppImage itself is writable.
            let writable = Path::new(appimage)
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .is_some_and(|dir| tempfile::tempdir_in(dir).is_ok());
            return (!writable).then_some(APPIMAGE_UPDATE_ACCESS);
        }
        if !matches!(bundle_type(), Some(BundleType::Deb | BundleType::Rpm)) {
            // For .pacman and other unbundled builds the updater would try
            // to replace the installed executable with an AppImage.
            return Some(
                "Для этой установки Linux скачайте пакет вашего дистрибутива со страницы релизов.",
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = app;

    // A standalone Windows exe would fall back to an MSI and install a separate copy.
    (cfg!(windows) && tauri::utils::platform::bundle_type().is_none())
        .then_some("Для этой сборки скачайте установщик со страницы релизов.")
}

#[cfg(windows)]
fn msi_install_dir_arg(directory: &Path) -> std::ffi::OsString {
    let mut arg = std::ffi::OsString::from("INSTALLDIR=\"");
    arg.push(directory);
    // Preserve the trailing backslash when the executable lives at a drive root.
    if directory.as_os_str().as_encoded_bytes().ends_with(b"\\") {
        arg.push("\\");
    }
    arg.push("\"");
    arg
}

#[cfg(all(windows, test))]
#[test]
fn msi_update_keeps_the_current_install_directory() {
    for (dir, arg) in [
        (
            r"D:\ProgramsAI\OnlineFix-Launcher",
            r#"INSTALLDIR="D:\ProgramsAI\OnlineFix-Launcher""#,
        ),
        (
            r"C:\Program Files\OnlineFix-Launcher",
            r#"INSTALLDIR="C:\Program Files\OnlineFix-Launcher""#,
        ),
        (r"D:\", r#"INSTALLDIR="D:\\""#),
    ] {
        assert_eq!(msi_install_dir_arg(Path::new(dir)), arg);
    }
}

/// Найденное обновление ждёт, пока пользователь нажмёт «Обновить».
static PENDING_APP_UPDATE: std::sync::Mutex<Option<tauri_plugin_updater::Update>> =
    std::sync::Mutex::new(None);

#[tauri::command]
fn sync_titlebar(window: tauri::WebviewWindow, background: u32, foreground: u32, dark: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Dwm::*;
        let Ok(hwnd) = window.hwnd() else { return };
        // CSS #RRGGBB → COLORREF 0x00BBGGRR.
        let color = |rgb: u32| rgb.swap_bytes() >> 8;
        for (attribute, value) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark)),
            (DWMWA_CAPTION_COLOR, color(background)),
            (DWMWA_TEXT_COLOR, color(foreground)),
            (DWMWA_BORDER_COLOR, color(background)),
        ] {
            // SAFETY: HWND получен у текущего окна, DWM синхронно читает DWORD.
            // Старые версии Windows могут не поддерживать отдельные атрибуты.
            unsafe {
                DwmSetWindowAttribute(
                    hwnd.0,
                    attribute as u32,
                    std::ptr::from_ref(&value).cast(),
                    std::mem::size_of_val(&value) as u32,
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (window, background, foreground, dark);
}

#[tauri::command]
fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

/// Проверяет GitHub Releases (latest.json, подписанный ключом обновлений).
#[tauri::command]
async fn check_app_update(app: AppHandle) -> CmdResult<Option<AppUpdate>> {
    use tauri_plugin_updater::UpdaterExt;
    let updater = app.updater_builder();
    #[cfg(windows)]
    let updater =
        if tauri::utils::platform::bundle_type() == Some(tauri::utils::config::BundleType::Msi) {
            // The MSI also searches the registry for a previous installation.
            // Pass the running installation's folder explicitly for in-app updates.
            let exe = std::env::current_exe().map_err(err)?;
            let directory = exe.parent().ok_or("Не удалось определить папку лаунчера")?;
            updater.installer_arg(msi_install_dir_arg(directory))
        } else {
            updater
        };
    let upd = updater.build().map_err(err)?.check().await.map_err(err)?;
    let info = upd.as_ref().map(|u| AppUpdate {
        version: u.version.clone(),
        current: u.current_version.clone(),
        notes: u.body.clone(),
        date: u.date.map(|d| d.date().to_string()),
        manual_install_reason: launcher_manual_update_reason(&app),
    });
    *PENDING_APP_UPDATE.lock().unwrap() = upd.filter(|_| {
        info.as_ref()
            .is_some_and(|info| info.manual_install_reason.is_none())
    });
    Ok(info)
}

/// Скачивает, проверяет подпись, ставит обновление и перезапускает лаунчер.
#[tauri::command]
async fn install_app_update(app: AppHandle) -> CmdResult<()> {
    if let Some(reason) = launcher_manual_update_reason(&app) {
        return Err(reason.into());
    }
    let u = PENDING_APP_UPDATE
        .lock()
        .unwrap()
        .take()
        .ok_or("Сначала проверьте обновления")?;
    #[derive(Clone, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Progress {
        stage: &'static str,
        progress_bytes: u64,
        total_bytes: Option<u64>,
    }
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
    let got = AtomicU64::new(0);
    let verifying = AtomicBool::new(false);
    let mut last_progress: Option<std::time::Instant> = None;
    let downloaded = u
        .download(
            |chunk, total| {
                let progress_bytes = got.fetch_add(chunk as u64, Relaxed) + chunk as u64;
                let now = std::time::Instant::now();
                if last_progress.is_none_or(|last| (now - last).as_millis() >= 150) {
                    last_progress = Some(now);
                    let _ = app.emit(
                        "app-update-progress",
                        Progress {
                            stage: "downloading",
                            progress_bytes,
                            total_bytes: total,
                        },
                    );
                }
            },
            || {
                verifying.store(true, Relaxed);
                let progress_bytes = got.load(Relaxed);
                let _ = app.emit(
                    "app-update-progress",
                    Progress {
                        stage: "verifying",
                        progress_bytes,
                        total_bytes: Some(progress_bytes),
                    },
                );
            },
        )
        .await;
    let bytes = match downloaded {
        Ok(bytes) => bytes,
        Err(e) => {
            *PENDING_APP_UPDATE.lock().unwrap() = Some(u);
            return Err(if verifying.load(Relaxed) {
                format!("Не удалось проверить обновление: {e}")
            } else {
                format!("Не удалось скачать обновление: {e}")
            });
        }
    };
    let _ = app.emit(
        "app-update-progress",
        Progress {
            stage: "installing",
            progress_bytes: bytes.len() as u64,
            total_bytes: Some(bytes.len() as u64),
        },
    );
    if let Err(e) = u.install(&bytes) {
        *PENDING_APP_UPDATE.lock().unwrap() = Some(u);
        #[cfg(target_os = "linux")]
        if app.env().appimage.is_some()
            && matches!(
                &e,
                tauri_plugin_updater::Error::Io(io)
                    if matches!(io.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem)
            )
        {
            return Err(APPIMAGE_UPDATE_ACCESS.into());
        }
        return Err(format!("Не удалось установить обновление: {e}"));
    }
    app.restart()
}

// ───────────────────────── Обновления ─────────────────────────

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateInfo {
    id: String,
    /// "game" — вышла новая раздача, "fix" — новый фикс.
    kind: String,
    /// Новая раздача (для kind = game).
    entry: Option<CatalogEntry>,
    /// Название нового фикса (для kind = fix).
    fix_title: Option<String>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct UpdateCheck {
    total: usize,
    updates: Vec<UpdateInfo>,
    /// Игры, у которых стоит самая свежая раздача из базы.
    current: Vec<String>,
    /// Игры, которых в базе нет: версию сравнить не с чем.
    missing: Vec<String>,
}

/// Сравнивает библиотеку с базами. Заодно подтягивает свежий список фиксов
/// к играм и дату раздачи к старым записям.
#[tauri::command]
async fn check_updates(app: AppHandle, state: State<'_, AppState>, manual: bool) -> CmdResult<UpdateCheck> {
    let mode = if manual { Fetch::Live } else { Fetch::Cached };
    let games = state.games.lock().clone();
    if games.is_empty() {
        return Ok(UpdateCheck::default());
    }
    let cache = state.data_dir.join("cache");
    let source = state.settings.lock().source.clone();
    let mut entries: Vec<CatalogEntry> = vec![];
    if games.iter().any(|g| g.source != "onlinefix") {
        if let Ok(r) = catalog::load(&cache, &source, mode).await {
            entries.extend(r.entries);
        }
    }
    if games.iter().any(|g| g.source == "onlinefix") {
        if let Ok(r) = load_onlinefix(&app, &cache, mode).await {
            entries.extend(r.entries);
        }
    }
    let skip = |g: &Game| matches!(g.status, Status::Downloading | Status::Preparing | Status::Installing) || g.update_from.is_some();
    // Страницы игр на самом FreeTP: база отстаёт на недели, а новинок в ней нет вовсе.
    let site: HashMap<String, CatalogEntry> = fresh::articles(
        games
            .iter()
            .filter(|g| g.source != "onlinefix" && !skip(g))
            .filter_map(|g| Some((g.id.clone(), g.article_url.clone()?)))
            .collect(),
    )
    .await
    .into_iter()
    .collect();
    if entries.is_empty() && site.is_empty() {
        return Err("Базы недоступны — проверить обновления не получилось".into());
    }
    let src = |s: &str| if s == "onlinefix" { "onlinefix" } else { "freetp" };
    let rel = fresh::release_key;
    let day = |d: &str| d.get(..10).unwrap_or(d).to_string();

    let mut out = vec![];
    let mut current = vec![];
    let mut missing = vec![];
    let mut patches: Vec<(String, String, Option<String>, Option<Vec<catalog::Addon>>)> = vec![];
    for g in &games {
        if skip(g) {
            continue;
        }
        let key = library::norm_title(if g.catalog_title.is_empty() { &g.title } else { &g.catalog_title });
        let same: Vec<&CatalogEntry> = entries
            .iter()
            .filter(|e| src(&e.source) == src(&g.source) && library::norm_title(&e.title) == key)
            .collect();
        let on_site = site.get(&g.id);
        if same.is_empty() && on_site.is_none() {
            missing.push(g.id.clone());
            continue;
        }
        let installed = rel(&g.release);
        let same_release = |e: &CatalogEntry| {
            e.info_hash == g.info_hash || (!g.magnet.is_empty() && e.magnet == g.magnet)
        };
        let same_version = |e: &CatalogEntry| {
            same_release(e)
                || (!installed.is_empty() && rel(&e.release) == installed)
                || fresh::compare_versions(&e.release, &g.release) == Some(std::cmp::Ordering::Equal)
        };
        let own = same
            .iter()
            .find(|e| same_release(e))
            .copied()
            .or_else(|| on_site.filter(|s| same_release(s)));
        let my_date = if !g.upload_date.is_empty() {
            g.upload_date.clone()
        } else {
            own.map(|e| e.upload_date.clone()).unwrap_or_default()
        };
        // Сайт главнее базы: что выложено на странице игры, то и последняя версия.
        let mut site_checked = false;
        if let Some(s) = on_site {
            if same_version(s) {
                site_checked = true;
            } else if fresh::compare_versions(&s.release, &g.release) != Some(std::cmp::Ordering::Less)
                && (my_date.is_empty() || day(&s.upload_date) >= day(&my_date)) {
                // Если эта раздача уже есть в базе — берём её: там настоящий magnet.
                let n = same.iter().find(|e| rel(&e.release) == rel(&s.release)).copied().unwrap_or(s);
                out.push(UpdateInfo { id: g.id.clone(), kind: "game".into(), entry: Some(n.clone()), fix_title: None });
                continue;
            }
        }
        let newest = same.iter().max_by(|a, b| a.upload_date.cmp(&b.upload_date)).copied();
        if let (false, Some(n)) = (site_checked, newest) {
            let newer = if my_date.is_empty() { own.is_none() } else { n.upload_date > my_date };
            if !same_version(n) && newer
                && fresh::compare_versions(&n.release, &g.release) != Some(std::cmp::Ordering::Less) {
                out.push(UpdateInfo { id: g.id.clone(), kind: "game".into(), entry: Some(n.clone()), fix_title: None });
                continue;
            }
        }
        if site_checked || newest.is_some_and(same_version) {
            current.push(g.id.clone());
        } else {
            missing.push(g.id.clone());
        }
        // Свежий список вариантов фикса для нашей раздачи.
        let addons = own.map(|e| e.addons.clone()).filter(|a| !a.is_empty() || !g.addons_applied);
        patches.push((
            g.id.clone(),
            g.magnet.clone(),
            g.upload_date.is_empty().then(|| my_date.clone()).filter(|d| !d.is_empty()),
            addons.clone(),
        ));
        let list = addons.unwrap_or_else(|| g.addons.clone());
        if let (true, Some(t)) = (g.install_kind != 2 && g.addons_applied, &g.addon_applied) {
            let fixes: Vec<&catalog::Addon> = list.iter().filter(|a| a.is_fix()).collect();
            if !fixes.is_empty() && !fixes.iter().any(|a| &a.title == t) {
                out.push(UpdateInfo {
                    id: g.id.clone(),
                    kind: "fix".into(),
                    entry: None,
                    fix_title: Some(fixes[0].title.clone()),
                });
            }
        }
    }
    if !patches.is_empty() {
        let mut list = state.games.lock();
        for (id, magnet, date, addons) in patches {
            if let Some(g) = list.iter_mut().find(|g| g.id == id && g.magnet == magnet && !skip(g)) {
                if let Some(d) = date {
                    g.upload_date = d;
                }
                if let Some(a) = addons {
                    g.addons = a;
                }
            }
        }
        drop(list);
        state.save_games();
    }
    Ok(UpdateCheck { total: games.len(), updates: out, current, missing })
}

/// Обновляет игру до новой раздачи. Качаем в ту же папку: librqbit проверит
/// уже лежащие файлы и докачает только изменившиеся. Префикс (сохранения,
/// настройки) не трогаем.
#[tauri::command]
async fn start_game_update(app: AppHandle, state: State<'_, AppState>, id: String, entry: CatalogEntry) -> CmdResult<()> {
    if state.running.lock().contains_key(&id) {
        return Err("Сначала закройте игру".into());
    }
    {
        let mut games = state.games.lock();
        if games.iter().any(|x| x.id != id && x.info_hash == entry.info_hash) {
            return Err("Эта раздача уже есть в библиотеке отдельной игрой".into());
        }
        let g = games.iter_mut().find(|g| g.id == id).ok_or("Игра не найдена")?;
        if matches!(g.status, Status::Downloading | Status::Preparing | Status::Installing)
            || g.update_from.is_some()
        {
            return Err("Дождитесь завершения текущей операции с игрой".into());
        }
        let old = g.release.clone();
        g.magnet = entry.magnet.clone();
        g.info_hash = entry.info_hash.clone();
        g.release = entry.release.clone();
        g.file_size = entry.file_size.clone();
        g.upload_date = entry.upload_date.clone();
        if entry.article_url.is_some() {
            g.article_url = entry.article_url.clone();
        }
        g.install_kind = entry.install_kind;
        g.addons = entry.addons.clone();
        g.addons_applied = false; // addon_applied оставляем — поставим тот же вариант
        g.update_from = Some(old);
        g.update_exes.clear();
        g.status = Status::Downloading;
        g.last_error = None;
    }
    state.save_games();
    notify(&app);
    let game = state.game(&id)?;
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = start_torrent(app2.clone(), game.clone()).await {
            app2.state::<AppState>().update(&game.id, |g| g.last_error = Some(e));
            notify(&app2);
        }
    });
    Ok(())
}

fn updated_exe<'a>(old: &Path, files: &'a [PathBuf]) -> Option<&'a Path> {
    if let Some(exact) = files.iter().find(|p| p.as_path() == old) {
        return Some(exact);
    }
    let name = old.file_name()?;
    let mut matches = files.iter().filter(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)));
    let candidate = matches.next()?;
    matches.next().is_none().then_some(candidate.as_path())
}

#[test]
fn update_uses_only_new_torrent_executables() {
    let old = Path::new("old/game.exe");
    let mut files = vec![PathBuf::from("new/Game.exe")];
    assert_eq!(updated_exe(old, &files), Some(files[0].as_path()));
    files.push("second/game.exe".into());
    assert_eq!(updated_exe(old, &files), None);
    files.push(old.to_owned());
    assert_eq!(updated_exe(old, &files), Some(old));
    assert_eq!(updated_exe(old, &[]), None);
}

/// Обновление скачано. Портативная игра (exe прямо в раздаче) сразу готова —
/// переставляем фикс; игре с установщиком нужно запустить установку снова.
async fn finish_update_download(app: &AppHandle, id: &str, executables: &[PathBuf]) {
    let state = app.state::<AppState>();
    let Ok(g) = state.game(id) else { return };
    let previous = g.exe.as_deref().filter(|e| e.starts_with(g.download_dir()));
    let selected = previous.and_then(|old| updated_exe(old, executables)).filter(|p| p.is_file());
    if let Some(exe) = selected {
        state.update(id, |g| {
            g.exe = Some(exe.to_owned());
            g.status = Status::Installed;
            g.update_from = None;
        });
        notify(app);
        if g.install_kind == 2 {
            toast(app, format!("«{}» обновлена", g.title));
            return;
        }
        let fix = g
            .addon_applied
            .as_ref()
            .and_then(|t| g.addons.iter().position(|a| a.is_fix() && &a.title == t))
            .or_else(|| g.addons.iter().position(|a| a.is_fix()));
        match fix {
            Some(i) => match apply_addons(app.clone(), state.clone(), id.to_string(), Some(i)).await {
                Ok(_) => toast(app, format!("«{}» обновлена, фикс поставлен заново", g.title)),
                Err(e) => toast(app, format!("«{}» обновлена, но фикс не поставился: {e}", g.title)),
            },
            None => toast(app, format!("«{}» обновлена", g.title)),
        }
    } else if previous.is_some() && executables.iter().any(|p| !files::looks_like_installer(p)) {
        state.update(id, |g| {
            g.exe = None;
            g.update_exes = executables.to_vec();
            g.status = Status::NeedsExe;
        });
        toast(app, format!("Обновление «{}» скачано — выберите EXE новой версии", g.title));
    } else {
        state.update(id, |g| {
            if previous.is_some() {
                g.exe = None;
            }
            g.status = Status::Downloaded;
        });
        toast(app, format!("Обновление «{}» скачано — нажмите «Установить»", g.title));
    }
    notify(app);
}

/// Страница игры в Steam (для кнопки в окне раздачи).
#[tauri::command]
async fn steam_page(title: String) -> CmdResult<String> {
    covers::steam_store_url(&title).await.map_err(err)
}

/// id статей FreeTP по популярности (посещаемости), самые популярные первыми.
#[tauri::command]
async fn popular(state: State<'_, AppState>, refresh: bool) -> CmdResult<Vec<u32>> {
    popular::ranking(&state.data_dir.join("cache"), refresh)
        .await
        .map_err(err)
}

/// Async + spawn_blocking: проверка файлов фикса обходит папки игр, а синхронные
/// команды Tauri выполняются в главном потоке и подвешивали бы интерфейс.
#[tauri::command]
async fn library(state: State<'_, AppState>) -> CmdResult<Vec<Game>> {
    let mut games = state.games.lock().clone();
    tokio::task::spawn_blocking(move || {
        for g in games.iter_mut() {
            g.fix_detected = g
                .exe
                .as_deref()
                .is_some_and(|exe| files::fix_present(&game_root_for_fix(exe)));
        }
        games
    })
    .await
    .map_err(err)
}

#[tauri::command]
fn running_games(state: State<AppState>) -> Vec<String> {
    state.running.lock().keys().cloned().collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GamePatch {
    launch_args: Option<String>,
    env: Option<String>,
    dll_overrides: Option<String>,
    spacewar: Option<bool>,
    proton: Option<Option<String>>,
    title: Option<String>,
}

#[tauri::command]
fn update_game(
    app: AppHandle,
    state: State<AppState>,
    id: String,
    patch: GamePatch,
) -> CmdResult<()> {
    state.game(&id)?;
    state.update(&id, |g| {
        if let Some(v) = patch.launch_args {
            g.launch_args = v;
        }
        if let Some(v) = patch.env {
            g.env = v;
        }
        if let Some(v) = patch.dll_overrides {
            g.dll_overrides = v;
        }
        if let Some(v) = patch.spacewar {
            g.spacewar = v;
        }
        if let Some(v) = patch.proton {
            g.proton = v.filter(|s| !s.is_empty());
        }
        if let Some(v) = patch.title.filter(|s| !s.trim().is_empty()) {
            g.title = v;
        }
    });
    notify(&app);
    Ok(())
}

#[tauri::command]
async fn remove_game(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    delete_files: bool,
) -> CmdResult<()> {
    let game = state.game(&id)?;
    state.pending.lock().remove(&id);
    let handle = state.torrents.lock().remove(&id);
    if let Some(h) = handle {
        if let Ok(s) = state.session().await {
            let _ = s.delete(TorrentIdOrHash::Id(h.id()), false).await;
        }
    }
    let pid = state.running.lock().get(&id).copied();
    state.stopped.lock().insert(id.clone());
    if let Ok(p) = state.resolve_proton(&game) {
        proton::kill(&p, &game.compat_dir(), pid);
    }
    if pid.is_some() {
        kill_game_processes(&game);
    }
    let games_dir = state.settings.lock().games_dir.clone();
    // Удаляем только папку, созданную лаунчером: внутри папки игр или названную по id игры.
    let ours = game.dir.starts_with(&games_dir)
        || game
            .dir
            .file_name()
            .is_some_and(|n| n.to_string_lossy() == game.id);
    if delete_files && game.dir.exists() {
        if !ours { return Err("Папка игры находится вне управляемой области; удалите её вручную".into()); }
        tokio::fs::remove_dir_all(&game.dir).await.map_err(|e| format!("Не удалось удалить папку игры {}: {e}", game.dir.display()))?;
    }
    // Префикс, вынесенный из папки игры (см. add_game): удаляем только папку этой игры.
    if let Some(p) = game.prefix_dir.as_ref().filter(|p| {
        p.starts_with(state.data_dir.join("prefixes"))
            || p.file_name().is_some_and(|n| n.to_string_lossy() == game.id)
    }) {
        if delete_files && p.exists() {
            tokio::fs::remove_dir_all(p).await.map_err(|e| format!("Не удалось удалить префикс {}: {e}", p.display()))?;
        }
    }
    state.games.lock().retain(|g| g.id != id);
    state.save_games();
    notify(&app);
    Ok(())
}

// ───────────────────────── Установка ─────────────────────────

/// Распаковывает архивы (если есть) и запускает установщик (на Linux — через Proton
/// в префиксе игры). Если установщика нет — игра портативная.
/// `installer` — установщик, который пользователь указал сам.
#[tauri::command]
async fn install_game(
    app: AppHandle,
    id: String,
    installer: Option<String>,
) -> CmdResult<String> {
    install_game_impl(&app, &id, installer.map(PathBuf::from)).await
}

async fn install_game_impl(app: &AppHandle, id: &str, chosen: Option<PathBuf>) -> CmdResult<String> {
    let state = app.state::<AppState>();
    let id = id.to_string();
    let game = state.game(&id)?;
    if matches!(game.status, Status::Downloading | Status::Preparing | Status::Installing)
        || state.running.lock().contains_key(&id)
    {
        return Err("Дождитесь завершения текущей операции с игрой".into());
    }
    state.update(&id, |g| {
        g.status = Status::Installing;
        g.install_started = Some(library::now());
        g.last_error = None;
    });
    notify(app);

    let mut installer = chosen.filter(|p| p.is_file());
    if installer.is_none() {
        let dl = game.download_dir();
        let ex = game.extracted_dir();
        // Известны файлы раздачи — ищем только среди них (в папке могут остаться
        // установщик и архивы прошлой версии).
        let only = game.release_files.clone();
        let found = tokio::task::spawn_blocking({
            let (dl, only) = (dl.clone(), only.clone());
            move || {
                let installer = if only.is_empty() {
                    files::find_installer(&dl)
                } else {
                    files::find_installer_among(&dl, &only)
                };
                let archives = files::find_archives(&dl)
                    .into_iter()
                    .filter(|a| only.is_empty() || only.contains(a))
                    .collect::<Vec<_>>();
                (installer, archives)
            }
        })
        .await;
        let (found_installer, archives) = match found {
            Ok(x) => x,
            Err(e) => {
                state.update(&id, |g| g.status = Status::Downloaded);
                notify(app);
                return Err(e.to_string());
            }
        };
        installer = found_installer;
        if installer.is_none() {
            // Распаковываем и при повторной установке (например, после обновления) — 7z -y перезапишет.
            if !archives.is_empty() {
                toast(app, "Распаковка архивов…");
                let ex2 = ex.clone();
                let res = tokio::task::spawn_blocking(move || {
                    for a in archives {
                        files::extract(&a, &ex2)?;
                    }
                    anyhow::Ok(())
                })
                .await
                .map_err(err)
                .and_then(|r| r.map_err(err));
                if let Err(e) = res {
                    state.update(&id, |g| {
                        g.status = Status::Downloaded;
                        g.last_error = Some(e.to_string());
                    });
                    notify(app);
                    return Err(e.to_string());
                }
            }
            installer = tokio::task::spawn_blocking(move || files::find_installer(&ex))
                .await
                .unwrap_or(None);
        }
    }

    let Some(installer) = installer else {
        state.update(&id, |g| g.status = Status::NeedsExe);
        notify(app);
        return Ok("portable".into());
    };

    let proton_dir = match state.resolve_proton(&game) {
        Ok(p) => p,
        Err(e) => {
            state.update(&id, |g| g.status = Status::Downloaded);
            notify(app);
            return Err(e);
        }
    };
    let log = state
        .settings
        .lock()
        .proton_log
        .then(|| game.dir.join("installer.log"));
    let use_umu = state.settings.lock().use_umu;

    // Ставим игру сами в <папка игры>/game: тихо, если установщик это умеет
    // (Inno Setup, NSIS), иначе — обычным мастером, а куда он поставил игру,
    // узнаём по реестру (Windows) или по папке (Linux).
    let target = game.target_install_dir();
    let _ = std::fs::create_dir_all(&target);
    let kind = files::installer_kind(&installer);
    let win_target = windows_path(&game, &target);
    let attempts: Vec<(bool, Vec<String>)> = match kind {
        Some(files::InstallerKind::Inno) => {
            let dir = if sys::IS_WINDOWS {
                format!("/DIR=\"{win_target}\"")
            } else {
                format!("/DIR={win_target}")
            };
            // /TASKS= с пустым списком снимает все галочки доп. задач:
            // ярлык на рабочем столе, ярлык сайта и т.п.
            let tasks = if sys::IS_WINDOWS { "/TASKS=\"\"" } else { "/TASKS=" }.to_string();
            vec![
                (
                    true,
                    ["/SILENT", "/SP-", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOICONS"]
                        .into_iter()
                        .map(String::from)
                        .chain([tasks.clone(), dir.clone()])
                        .collect(),
                ),
                (false, vec!["/SP-".into(), "/NORESTART".into(), "/NOICONS".into(), tasks, dir]),
            ]
        }
        Some(files::InstallerKind::Nsis) => vec![
            (true, vec!["/S".into(), format!("/D={win_target}")]),
            (false, vec![format!("/D={win_target}")]),
        ],
        None => vec![(false, vec![])],
    };
    if attempts[0].0 {
        toast(app, format!("Устанавливаю автоматически в {}", target.display()));
    }
    let before = if sys::IS_WINDOWS {
        tokio::task::spawn_blocking(sys::uninstall_locations)
            .await
            .unwrap_or_default()
    } else {
        Default::default()
    };

    let compat = game.compat_dir();
    // Префикс должен существовать до установщика (если шаг после скачивания пропущен).
    if !proton::prefix_ready(&compat) {
        toast(app, "Создаю префикс…");
        let (pd, cd, lg) = (proton_dir.clone(), compat.clone(), log.clone());
        let res = tokio::task::spawn_blocking(move || proton::init_prefix(&pd, &cd, use_umu, lg))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        if let Err(e) = res {
            state.update(&id, |g| {
                g.status = Status::Downloaded;
                g.last_error = Some(e.clone());
            });
            notify(app);
            return Err(e);
        }
    }
    let mut first = match proton::spawn(proton::RunSpec {
        proton_dir: &proton_dir,
        compat_dir: &compat,
        exe: &installer,
        args: attempts[0].1.clone(),
        use_umu,
        online_fix: false,
        dll_overrides: None,
        extra_env: proton::installer_env(),
        log_file: log.clone(),
        steam_overlay: false,
    }) {
        Ok(c) => c,
        Err(e) => {
            state.update(&id, |g| g.status = Status::Downloaded);
            notify(app);
            return Err(e.to_string());
        }
    };
    state.stopped.lock().remove(&id);
    state.running.lock().insert(id.clone(), first.id());
    notify(app);

    let app2 = app.clone();
    let silent = attempts[0].0;
    let started = std::time::SystemTime::now() - std::time::Duration::from_secs(5);
    std::thread::spawn(move || {
        let state = app2.state::<AppState>();
        let has_exes = |dir: &Path| !files::find_game_exes(&[dir.to_path_buf()], 7, None).is_empty();
        let mut status = first.wait().ok();
        for (i, (_, args)) in attempts.iter().enumerate().skip(1) {
            if has_exes(&target) {
                break;
            }
            // Пользователь сам остановил установщик — второй раз не открываем.
            if state.stopped.lock().contains(&id) {
                break;
            }
            // Inno: 2 — отменили до начала, 5 — во время установки. Не навязываемся.
            let code = status.and_then(|s| s.code());
            if matches!(code, Some(2) | Some(5)) && kind == Some(files::InstallerKind::Inno) {
                break;
            }
            if i == 1 {
                toast(&app2, "Автоматическая установка не удалась — открываю обычный установщик (папка уже подставлена)");
            }
            match proton::spawn(proton::RunSpec {
                proton_dir: &proton_dir,
                compat_dir: &compat,
                exe: &installer,
                args: args.clone(),
                use_umu,
                online_fix: false,
                dll_overrides: None,
                extra_env: proton::installer_env(),
                log_file: log.clone(),
                steam_overlay: false,
            }) {
                Ok(mut c) => {
                    state.running.lock().insert(id.clone(), c.id());
                    status = c.wait().ok();
                }
                Err(e) => {
                    toast(&app2, format!("Не удалось запустить установщик: {e}"));
                    break;
                }
            }
        }
        // Куда встала игра: наша папка → новая запись в реестре (пользователь выбрал свою).
        let mut found = has_exes(&target).then(|| target.clone());
        if found.is_none() && sys::IS_WINDOWS {
            let after = sys::uninstall_locations();
            found = after
                .iter()
                .filter(|(k, v)| before.get(*k) != Some(*v))
                .map(|(_, v)| v.clone())
                .find(|v| v.is_dir());
        }
        if found.is_none() {
            let _ = std::fs::remove_dir(&target); // пустую папку убираем
        }
        let removed = remove_site_shortcuts(&state, &id, started);
        if removed > 0 {
            toast(&app2, "Убрал ярлык сайта, который создал установщик");
        }
        state.running.lock().remove(&id);
        state.update(&id, |g| {
            g.status = Status::NeedsExe;
            if found.is_some() {
                g.install_dir = found.clone();
            }
        });
        if silent && found.as_deref() == Some(target.as_path()) {
            toast(&app2, "Игра установлена — выберите exe");
        }
        notify(&app2);
        let _ = app2.emit("installer-exited", id);
    });
    Ok("installer".into())
}

#[tauri::command]
async fn find_executables(state: State<'_, AppState>, id: String) -> CmdResult<Vec<String>> {
    let g = state.game(&id)?;
    tokio::task::spawn_blocking(move || find_executables_blocking(&g))
        .await
        .map_err(err)
}

fn find_executables_blocking(g: &Game) -> Vec<String> {
    if g.status == Status::NeedsExe && !g.update_exes.is_empty() {
        return g.update_exes.iter().filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned()).collect();
    }
    let mut out = vec![];
    // Папка, куда установщик поставил игру (наша или найденная в реестре).
    let mut known = vec![g.target_install_dir()];
    if let Some(d) = &g.install_dir {
        if !known.contains(d) {
            known.insert(0, d.clone());
        }
    }
    out.extend(files::find_game_exes(&known, 7, None));
    // Игра на месте — не обшариваем диски: это долго и приносит чужие программы.
    if !out.is_empty() {
        return out;
    }
    if sys::IS_WINDOWS {
        // Установщик ставит игру куда выбрал пользователь — ищем exe,
        // появившиеся после запуска установщика, в типичных папках всех дисков.
        if let Some(started) = g.install_started {
            let since =
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(started.saturating_sub(120));
            let mut roots = vec![];
            for letter in b'C'..=b'Z' {
                let drive = PathBuf::from(format!("{}:\\", letter as char));
                if !drive.exists() {
                    continue;
                }
                for sub in ["Games", "Program Files", "Program Files (x86)", "Игры"] {
                    roots.push(drive.join(sub));
                }
            }
            for p in files::find_game_exes(&roots, 5, Some(since)) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    } else {
        // Установщики обычно ставят в Games / Program Files внутри префикса.
        let mut roots = vec![];
        if let Ok(rd) = std::fs::read_dir(g.drive_c()) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if e.path().is_dir() && !matches!(n.as_str(), "windows" | "programdata" | "users") {
                    roots.push(e.path());
                }
            }
        }
        for p in files::find_game_exes(&roots, 7, None) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    // Портативные игры — прямо в раздаче.
    for p in files::find_game_exes(&[g.extracted_dir(), g.download_dir()], 7, None) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

#[tauri::command]
async fn set_executable(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    path: String,
) -> CmdResult<String> {
    let p = PathBuf::from(&path);
    if !p.is_file() {
        return Err("Файл не найден".into());
    }
    // Выбрали установщик из раздачи — это не игра, его надо запустить как установку.
    let g0 = state.game(&id)?;
    if matches!(g0.status, Status::Downloading | Status::Preparing | Status::Installing) {
        return Err("Дождитесь завершения текущей операции с игрой".into());
    }
    if is_release_installer(&g0, &p) {
        install_game_impl(&app, &id, Some(p)).await?;
        return Ok("Это установщик — запускаю установку игры".into());
    }
    state.update(&id, |g| {
        g.exe = Some(p);
        g.update_exes.clear();
        g.status = Status::Installed;
    });
    notify(&app);
    let g = state.game(&id)?;
    // installKind 2 — фикс уже вшит в раздачу: отдельный не ставим, чтобы не откатить версию.
    // Если вариантов фикса несколько — пусть выберет пользователь (кнопка «Установить фикс»).
    if g.update_from.is_some() {
        state.update(&id, |g| g.update_from = None);
        notify(&app);
    }
    if g.install_kind == 2 {
        return Ok("Готово к запуску".into());
    }
    let fixes = g.addons.iter().filter(|a| a.is_fix()).count();
    // Тот же вариант фикса, что стоял раньше (после обновления игры) — ставим без вопросов.
    let same = g
        .addon_applied
        .as_ref()
        .and_then(|t| g.addons.iter().position(|a| a.is_fix() && &a.title == t));
    if let (Some(i), false) = (same, g.addons_applied) {
        return match apply_addons(app.clone(), state, id, Some(i)).await {
            Ok(_) => Ok("Готово. Фикс поставлен заново".into()),
            Err(e) => Ok(format!("Игра готова, но фикс не поставился: {e}")),
        };
    }
    if fixes > 1 && !g.addons_applied {
        return Ok(format!("Готово к запуску. Для игры есть {fixes} варианта фикса — выберите в меню «Установить фикс»"));
    }
    if fixes == 1 && !g.addons_applied {
        return match apply_addons(app.clone(), state, id, None).await {
            Ok(n) => Ok(format!("Готово. Фикс установлен ({n} файлов)")),
            Err(e) => Ok(format!("Игра готова, но фикс не поставился: {e}")),
        };
    }
    Ok("Готово к запуску".into())
}

/// Файл — установщик из скачанной раздачи (а не exe игры).
fn is_release_installer(g: &Game, p: &Path) -> bool {
    (p.starts_with(g.download_dir()) || p.starts_with(g.extracted_dir()))
        && files::looks_like_installer(p)
}

/// Скачивает выбранный фикс (`index` в списке addons из базы; по умолчанию — первый
/// подходящий) и ставит его в папку игры. Варианты фикса не суммируются: ставится один.
#[tauri::command]
async fn apply_addons(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    index: Option<usize>,
) -> CmdResult<usize> {
    let g = state.game(&id)?;
    let exe = g.exe.clone().ok_or("Сначала выберите exe игры")?;
    let target = game_root_for_fix(&exe);
    let addon = match index {
        Some(i) => g.addons.get(i).ok_or("Нет такого фикса")?,
        None => g
            .addons
            .iter()
            .find(|a| a.is_fix())
            .ok_or("Для игры нет фикса с прямой ссылкой")?,
    };
    if matches!(addon.delivery.as_deref(), Some("magnet"))
        || addon.uris.first().is_some_and(|u| u.starts_with("magnet:"))
    {
        return Err("Это дополнение раздаётся торрентом — скачайте его со страницы игры".into());
    }
    let mut total = 0;
    {
        toast(&app, format!("Скачиваю фикс: {}", addon.title));
        let addons_dir = g.dir.join("addons");
        let file = match files::download_addon(addon, &addons_dir).await {
            Ok(f) => f,
            // freetp.org закрыт Cloudflare и таймером — прямой запрос получает 403.
            // Тогда качаем через встроенный браузер, как это сделал бы человек.
            Err(e) => match addon.getfile_url.as_deref().or(addon.referer.as_deref()) {
                Some(page) => {
                    toast(
                        &app,
                        "Сайт не отдал фикс напрямую — открываю страницу загрузки…",
                    );
                    download_in_webview(&app, page, &addons_dir).await?
                }
                None => return Err(e.to_string()),
            },
        };
        if files::is_inno_installer(&file) {
            toast(&app, "Фикс — это установщик, запускаю его с папкой игры…");
            if !run_fix_installer(&state, &g, &file, &target).await? {
                return Err(format!(
                    "Установщик фикса закрылся с ошибкой, и файлов фикса (OnlineFix / SteamFix) в {} не видно. \
                     Если в установщике была выбрана другая папка — поставьте фикс снова и укажите папку игры.",
                    target.display()
                ));
            }
            total += 1;
        } else {
            let unpack = g
                .dir
                .join("addons")
                .join(format!("unpacked-{}", files::sanitize(&addon.title)));
            let _ = std::fs::remove_dir_all(&unpack);
            let target2 = target.clone();
            total += tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
                files::extract(&file, &unpack)?;
                files::copy_over(&unpack, &target2)
            })
            .await
            .map_err(err)?
            .map_err(err)?;
        }
    }
    let title = addon.title.clone();
    state.update(&id, |g| {
        g.addons_applied = true;
        g.addon_applied = Some(title);
    });
    notify(&app);
    Ok(total)
}

/// Убирает ярлыки сайтов, которые установщик положил на рабочий стол
/// (FreeTP.Org.url и т.п.). Ярлык самой игры (.lnk) не трогаем.
fn remove_site_shortcuts(state: &AppState, id: &str, since: std::time::SystemTime) -> usize {
    let mut dirs_list: Vec<PathBuf> = dirs::desktop_dir().into_iter().collect();
    if let Some(p) = std::env::var_os("PUBLIC") {
        dirs_list.push(PathBuf::from(p).join("Desktop"));
    }
    if let Ok(g) = state.game(id) {
        if let Ok(rd) = std::fs::read_dir(g.drive_c().join("users")) {
            for e in rd.flatten() {
                dirs_list.push(e.path().join("Desktop"));
            }
        }
    }
    files::remove_site_shortcuts(&dirs_list, since)
}

/// Путь в том виде, в каком его видит Windows-программа (под Wine — C:\ или Z:\).
fn windows_path(g: &Game, p: &Path) -> String {
    if sys::IS_WINDOWS {
        return p.to_string_lossy().into_owned();
    }
    match p.strip_prefix(g.drive_c()) {
        Ok(rest) => format!("C:\\{}", rest.to_string_lossy().replace('/', "\\")),
        Err(_) => format!("Z:{}", p.to_string_lossy().replace('/', "\\")),
    }
}

/// Запускает установщик фикса (Inno Setup) с папкой игры: сначала тихо,
/// а если не вышло — обычным мастером, где папка уже подставлена.
/// Возвращает true, если фикс встал: установщик завершился успешно или файлы фикса на месте.
async fn run_fix_installer(
    state: &AppState,
    g: &Game,
    installer: &Path,
    target: &Path,
) -> CmdResult<bool> {
    let proton_dir = if sys::IS_WINDOWS {
        PathBuf::new()
    } else {
        state.resolve_proton(g)?
    };
    let use_umu = state.settings.lock().use_umu;
    let dir_arg = format!("/DIR={}", windows_path(g, target));
    let attempts: [&[&str]; 2] = [
        &[
            "/SILENT",
            "/SP-",
            "/NORESTART",
            "/NOICONS",
            "/PASSWORD=online-fix.me",
        ],
        &["/SP-", "/NORESTART", "/NOICONS"],
    ];
    for flags in attempts {
        let mut args: Vec<String> = flags.iter().map(|s| s.to_string()).collect();
        args.push(dir_arg.clone());
        let mut child = proton::spawn(proton::RunSpec {
            proton_dir: &proton_dir,
            compat_dir: &g.compat_dir(),
            exe: installer,
            args,
            use_umu,
            online_fix: false,
            dll_overrides: None,
            extra_env: proton::installer_env(),
            log_file: None,
            steam_overlay: false,
        })
        .map_err(err)?;
        let started = std::time::SystemTime::now() - std::time::Duration::from_secs(5);
        let status = tokio::task::spawn_blocking(move || child.wait())
            .await
            .map_err(err)?
            .map_err(err)?;
        remove_site_shortcuts(state, &g.id, started);
        if status.success() || files::fix_present(target) {
            return Ok(true);
        }
    }
    Ok(files::fix_present(target))
}

/// Скрипт для страницы getfile: ждёт окончания таймера и жмёт «Скачать».
const AUTOCLICK_JS: &str = r#"
(function () {
  if (window.__linfix) return; window.__linfix = true;
  var clicked = false;
  setInterval(function () {
    if (clicked) return;
    var b = document.querySelector('.dl-button, .ftp-dl-button');
    if (!b) return;
    var st = getComputedStyle(b);
    if (st.display === 'none' || st.visibility === 'hidden' || !b.offsetParent) return;
    clicked = true;
    b.removeAttribute('target');
    var href = b.getAttribute('href') || '';
    var dl = document.getElementById('dlink');
    var link = href && href !== '#' ? href : (dl && dl.value && dl.value !== '#' ? dl.value : '');
    b.click();
    // Если обработчик сайта ничего не сделал — переходим по ссылке сами.
    if (link) setTimeout(function () { location.href = link; }, 3000);
  }, 700);
})();
"#;

/// Скрипт для страницы с JSON (база Online-Fix за Cloudflare): когда вместо
/// проверки появится JSON — «скачивает» текст страницы, и лаунчер его перехватывает.
const GRAB_JSON_JS: &str = r#"
(function () {
  if (window.__linfix) return; window.__linfix = true;
  var iv = setInterval(function () {
    if (!document.body) return;
    var el = document.querySelector('pre') || document.body;
    var t = (el.textContent || '').trim();
    if (t[0] !== '{' && t[0] !== '[') return;
    clearInterval(iv);
    var a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([t], { type: 'application/json' }));
    a.download = 'linfix-data.json';
    document.body.appendChild(a);
    a.click();
  }, 500);
})();
"#;

struct WebviewDownload<'a> {
    page: &'a str,
    dest_dir: &'a Path,
    script: &'a str,
    title: &'a str,
    visible: bool,
    timeout_secs: u64,
}

/// Фикс со страницы freetp: окно видно пользователю — если Cloudflare
/// попросит подтвердить, что вы не робот, это можно сделать вручную.
async fn download_in_webview(app: &AppHandle, page: &str, dest_dir: &Path) -> CmdResult<PathBuf> {
    webview_download(
        app,
        WebviewDownload {
            page,
            dest_dir,
            script: AUTOCLICK_JS,
            title: "OnlineFix-Launcher — скачивание с FreeTP (подождите ~30 с, кнопка нажмётся сама)",
            visible: true,
            timeout_secs: 600,
        },
    )
    .await
}

/// Скачивает JSON со страницы за Cloudflare через скрытое окно WebView.
pub(crate) async fn fetch_json_via_webview(
    app: &AppHandle,
    url: &str,
    dest_dir: &Path,
) -> CmdResult<Vec<u8>> {
    let path = webview_download(
        app,
        WebviewDownload {
            page: url,
            dest_dir,
            script: GRAB_JSON_JS,
            title: "OnlineFix-Launcher — загрузка базы",
            visible: false,
            timeout_secs: 40,
        },
    )
    .await?;
    let bytes = std::fs::read(&path).map_err(err)?;
    let _ = std::fs::remove_file(&path);
    Ok(bytes)
}

/// Открывает страницу во встроенном окне, перехватывает скачанный файл
/// и кладёт его в `dest_dir`.
async fn webview_download(app: &AppHandle, opts: WebviewDownload<'_>) -> CmdResult<PathBuf> {
    // На Linux WebKit может доставлять события загрузки всем окнам общего
    // контекста. Одновременно держим только одно окно-получатель.
    static WEBVIEW_DOWNLOAD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = WEBVIEW_DOWNLOAD_LOCK.lock().await;
    let WebviewDownload {
        page,
        dest_dir,
        script,
        title,
        visible,
        timeout_secs,
    } = opts;
    use tauri::webview::{DownloadEvent, WebviewWindowBuilder};
    use tauri::{WebviewUrl, WindowEvent};

    std::fs::create_dir_all(dest_dir).map_err(err)?;
    let url: tauri::Url = page.parse().map_err(err)?;
    let (tx, rx) = tokio::sync::oneshot::channel::<CmdResult<PathBuf>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let send = {
        let tx = tx.clone();
        move |r: CmdResult<PathBuf>| {
            if let Some(tx) = tx.lock().take() {
                let _ = tx.send(r);
            }
        }
    };

    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let label = format!(
        "wv-{}-{}",
        library::now(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let dest = dest_dir.to_path_buf();
    let send_dl = send.clone();
    // Куда WebView пишет файл — на случай, если событие «готово» не придёт.
    let target: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let target_dl = target.clone();
    let win = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
        .title(title)
        .inner_size(900.0, 700.0)
        .visible(visible)
        .initialization_script(script)
        .on_download(move |_webview, event| {
            match event {
                DownloadEvent::Requested { destination, .. } => {
                    let name = destination
                        .file_name()
                        .map(|n| n.to_os_string())
                        .unwrap_or_else(|| "download.bin".into());
                    *destination = dest.join(name);
                    // Файл с тем же именем от прошлой загрузки: иначе сторож ниже
                    // принял бы старый файл за только что скачанный.
                    let _ = std::fs::remove_file(&*destination);
                    *target_dl.lock() = Some(destination.clone());
                }
                DownloadEvent::Finished { path, success, .. } => match (success, path) {
                    (true, Some(p)) => send_dl(Ok(p)),
                    (true, None) => {
                        let p = target_dl.lock().clone();
                        send_dl(p.ok_or_else(|| "Файл скачан, но путь неизвестен".to_string()))
                    }
                    _ => send_dl(Err("Скачивание прервалось".into())),
                },
                _ => {}
            }
            true
        })
        .build()
        .map_err(err)?;

    let send_close = send.clone();
    win.on_window_event(move |e| {
        if matches!(e, WindowEvent::Destroyed) {
            send_close(Err("Окно загрузки закрыто — файл не скачан".into()));
        }
    });

    // Ждём событие от WebView, а параллельно следим за самим файлом:
    // если он появился и его размер перестал меняться — считаем, что скачан.
    let started = std::time::SystemTime::now() - std::time::Duration::from_secs(2);
    let watch = {
        let target = target.clone();
        async move {
            let mut last = 0u64;
            let mut stable = 0;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                let Some(p) = target.lock().clone() else {
                    continue;
                };
                let meta = std::fs::metadata(&p).ok();
                // Только файл, записанный этой загрузкой.
                let fresh = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .is_some_and(|t| t >= started);
                let size = meta.filter(|_| fresh).map(|m| m.len()).unwrap_or(0);
                if size > 0 && size == last {
                    stable += 1;
                    // Запасной путь, если событие «готово» не пришло: ждём дольше,
                    // чтобы короткая пауза в загрузке не отдала недокачанный файл.
                    if stable >= 10 {
                        return Ok(p);
                    }
                } else {
                    stable = 0;
                }
                last = size;
            }
        }
    };
    let res = tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), async {
        tokio::select! {
            r = rx => r.unwrap_or_else(|_| Err("Окно загрузки закрыто — файл не скачан".into())),
            r = watch => r,
        }
    })
    .await;
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.destroy();
    }
    res.unwrap_or_else(|_| Err(format!("Файл не скачался за {timeout_secs} с")))
}

/// Для UE-игр exe лежит в <Game>/Binaries/Win64 — фикс кладём в корень игры.
fn game_root_for_fix(exe: &Path) -> PathBuf {
    let dir = exe.parent().unwrap_or(exe).to_path_buf();
    let s = dir.to_string_lossy().to_lowercase();
    if s.ends_with("binaries/win64") || s.ends_with("binaries/win32") {
        // <Root>/<Project>/Binaries/Win64 -> <Root>
        if let Some(root) = dir
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            return root.to_path_buf();
        }
    }
    dir
}

// ───────────────────────── Запуск ─────────────────────────

#[tauri::command]
fn launch_game(app: AppHandle, state: State<AppState>, id: String) -> CmdResult<()> {
    let g = state.game(&id)?;
    if state.running.lock().contains_key(&id) {
        return Err("Игра уже запущена".into());
    }
    if g.status != Status::Installed {
        return Err("Дождитесь завершения установки игры".into());
    }
    let exe = g.exe.clone().ok_or("Не выбран exe игры")?;
    if !exe.is_file() {
        state.update(&id, |g| g.status = Status::NeedsExe);
        notify(&app);
        return Err(format!("Файл игры не найден: {}. Выберите exe заново", exe.display()));
    }
    // Раньше вместо игры можно было выбрать setup.exe — тогда запускаем установку.
    if is_release_installer(&g, &exe) {
        state.update(&id, |g| {
            g.exe = None;
            g.status = Status::Downloaded;
        });
        let app2 = app.clone();
        let id2 = id.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = install_game_impl(&app2, &id2, Some(exe)).await {
                toast(&app2, e);
            }
        });
        return Err("Выбран установщик, а не игра — запускаю установку. После неё выберите exe игры".into());
    }
    let proton_dir = state.resolve_proton(&g)?;
    let (use_umu, log, steam_overlay, wayland) = {
        let s = state.settings.lock();
        (s.use_umu, s.proton_log.then(|| g.dir.join("proton.log")), s.steam_overlay, s.wayland)
    };
    // Нативный Wayland-драйвер Wine (GE, CachyOS, EM, DW). Свои переменные игры идут после
    // и могут это переопределить.
    let mut extra_env = Vec::new();
    if wayland {
        extra_env.push(("PROTON_ENABLE_WAYLAND".to_string(), "1".to_string()));
    }
    extra_env.extend(proton::parse_env(&g.env));
    let mut child = proton::spawn(proton::RunSpec {
        proton_dir: &proton_dir,
        compat_dir: &g.compat_dir(),
        exe: &exe,
        args: proton::split_quoted(&g.launch_args),
        use_umu,
        online_fix: g.spacewar,
        dll_overrides: Some(g.dll_overrides.clone()),
        extra_env,
        log_file: log,
        steam_overlay,
    })
    .map_err(err)?;
    state.stopped.lock().remove(&id);
    state.running.lock().insert(id.clone(), child.id());
    let started = library::now();
    state.update(&id, |g| g.last_played = Some(started));
    notify(&app);

    let app2 = app.clone();
    let log_on = log_enabled(&state);
    let proc_root = process_root(&g, &exe);
    std::thread::spawn(move || {
        let status = child.wait();
        let state = app2.state::<AppState>();
        // Windows: многие игры перезапускают себя (лаунчер → настоящий exe) и сразу
        // выходят. Пока в папке игры живут её процессы — считаем игру запущенной.
        let mut relaunched = false;
        while sys::IS_WINDOWS && !state.stopped.lock().contains(&id) {
            let Some(&pid) = sys::processes_under(&proc_root).first() else { break };
            relaunched = true;
            state.running.lock().insert(id.clone(), pid);
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        state.running.lock().remove(&id);
        let played = library::now().saturating_sub(started);
        // Игра закрылась почти сразу с ошибкой — скорее всего, не запустилась.
        if played < 8 && !relaunched {
            if let Ok(st) = &status {
                if !st.success() {
                    let hint = if sys::IS_WINDOWS {
                        "Проверьте, что выбран правильный exe".to_string()
                    } else if log_on {
                        "Подробности — в proton.log в папке игры".to_string()
                    } else {
                        "Включите «Логи Proton» в настройках и запустите снова — появится proton.log".to_string()
                    };
                    toast(&app2, format!("Игра закрылась сразу (код {}). {hint}", st.code().unwrap_or(-1)));
                }
            }
        }
        state.update(&id, |g| g.playtime_secs += played);
        notify(&app2);
        let _ = app2.emit("game-exited", id);
    });
    Ok(())
}

/// Папка, процессы из которой относятся к игре (для отслеживания и остановки на Windows).
fn process_root(g: &Game, exe: &Path) -> PathBuf {
    if exe.starts_with(&g.dir) {
        return g.dir.clone();
    }
    if let Some(d) = g.install_dir.as_ref().filter(|d| exe.starts_with(d)) {
        return d.clone();
    }
    let root = game_root_for_fix(exe);
    // Не корень диска: там лежат чужие программы.
    if root.parent().is_some() && root.components().count() > 2 {
        root
    } else {
        exe.parent().map(Path::to_path_buf).unwrap_or_else(|| exe.to_path_buf())
    }
}

/// Windows: добить процессы игры, перезапустившей саму себя (pid в `running` мог устареть).
fn kill_game_processes(g: &Game) {
    if !sys::IS_WINDOWS {
        return;
    }
    let Some(exe) = g.exe.as_deref() else { return };
    for pid in sys::processes_under(&process_root(g, exe)) {
        proton::kill(Path::new(""), Path::new(""), Some(pid));
    }
}

fn log_enabled(state: &AppState) -> bool {
    state.settings.lock().proton_log
}

#[tauri::command]
fn stop_game(app: AppHandle, state: State<AppState>, id: String) -> CmdResult<()> {
    let g = state.game(&id)?;
    let proton_dir = state.resolve_proton(&g)?;
    let pid = state.running.lock().get(&id).copied();
    state.stopped.lock().insert(id.clone());
    proton::kill(&proton_dir, &g.compat_dir(), pid);
    kill_game_processes(&g);
    notify(&app);
    Ok(())
}

#[tauri::command]
fn open_dir(state: State<AppState>, id: String, which: String) -> CmdResult<()> {
    let g = state.game(&id)?;
    let path = match which.as_str() {
        "prefix" => g.drive_c(),
        "exe" => g
            .exe
            .as_ref()
            .and_then(|e| e.parent().map(Path::to_path_buf))
            .unwrap_or(g.dir.clone()),
        _ => g.dir.clone(),
    };
    open_external(path.as_os_str())
}

#[tauri::command]
fn open_url(url: String) -> CmdResult<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Неверная ссылка".into());
    }
    open_external(std::ffi::OsStr::new(&url))
}

/// Открывает ссылку или папку системным приложением.
fn open_external(target: &std::ffi::OsStr) -> CmdResult<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = std::process::Command::new("explorer");
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(target)
        .spawn()
        .map_err(|e| format!("Не удалось открыть {}: {e}", target.to_string_lossy()))?;
    Ok(())
}

// ───────────────────────── Обложки ─────────────────────────

/// Ищет игру в магазине Steam и возвращает URL горизонтальной обложки.
#[tauri::command]
async fn cover(
    state: State<'_, AppState>,
    title: String,
    article: Option<String>,
) -> CmdResult<Option<String>> {
    if let Some(c) = state.covers.lock().get(&title) {
        return Ok(c.clone());
    }
    let found = covers::lookup(&title, article.as_deref())
        .await
        .map_err(err)?;
    let file = state.data_dir.join("cache/covers-v2.json");
    let snapshot = {
        let mut map = state.covers.lock();
        map.insert(title, found.clone());
        map.clone()
    };
    tokio::task::spawn_blocking(move || {
        // Порядок записей не важен: каждый снимок содержит все обложки на момент вставки,
        // а save_json атомарен — файл не бьётся.
        let _ = library::save_json(&file, &snapshot);
    });
    Ok(found)
}

// ───────────────────────── Настройки / система ─────────────────────────

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.settings.lock().clone()
}

#[tauri::command]
fn save_settings(state: State<AppState>, mut settings: Settings) -> CmdResult<()> {
    settings.games_dir = expand_home(settings.games_dir);
    if !settings.games_dir.is_absolute() {
        return Err("Укажите полный путь к папке игр".into());
    }
    settings.prefixes_dir = settings
        .prefixes_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(expand_home);
    if let Some(p) = &settings.prefixes_dir {
        if let Some(fs) = sys::fs_type(p).filter(|f| sys::fs_unsuitable_for_prefix(f)) {
            return Err(format!("Папка префиксов на {fs}: там Proton не работает. Выберите раздел Linux (ext4, btrfs…)"));
        }
    }
    library::save_json(&state.settings_file(), &settings).map_err(err)?;
    // Лимит скорости — сразу, без перезапуска (сессия торрентов создаётся один раз).
    if let Some(s) = state.session.get() {
        let bps = (settings.download_limit_mbps > 0)
            .then(|| NonZeroU32::new(settings.download_limit_mbps.saturating_mul(1024 * 1024)))
            .flatten();
        s.ratelimits.set_download_bps(bps);
    }
    *state.settings.lock() = settings;
    Ok(())
}

/// `~/x` → `/home/user/x`.
fn expand_home(p: PathBuf) -> PathBuf {
    match (p.strip_prefix("~"), dirs::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => p,
    }
}

#[tauri::command]
fn list_protons() -> Vec<proton::ProtonInfo> {
    proton::list_protons()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemStatus {
    /// "windows" | "linux" | "macos"
    platform: &'static str,
    steam_root: Option<String>,
    steam_running: bool,
    umu: bool,
    protons: usize,
    /// Есть ли GE-Proton (он работает без контейнера Steam Runtime — надёжнее всего).
    ge_proton: bool,
    /// Процессор умеет x86-64-v3 (для Proton-CachyOS v3).
    cpu_v3: bool,
    /// Найденный архиватор: путь к 7z или WinRAR.
    archiver: Option<String>,
    /// Есть ли чем распаковать RAR на Linux (unrar).
    unrar: bool,
    /// Steam из Flatpak (у него своя песочница — онлайн может не видеть клиента).
    steam_flatpak: bool,
    /// ID дистрибутива из /etc/os-release (ubuntu, arch, fedora…) — для подсказок.
    distro: Option<String>,
    /// Похожие дистрибутивы (ID_LIKE) — для подсказок.
    distro_like: Option<String>,
}

fn os_release(key: &str) -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")))
        .map(|v| v.trim_matches('"').to_lowercase())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirInfo {
    /// Файловая система (Linux).
    fs: Option<String>,
    /// Префикс Proton на ней работать не будет (NTFS/exFAT/FAT).
    unsuitable: bool,
    /// Свободно байт.
    free_bytes: Option<u64>,
}

/// Сведения о папке для игр: файловая система и свободное место.
#[tauri::command]
fn dir_info(path: String) -> DirInfo {
    let p = PathBuf::from(path.trim());
    let mut existing = p.as_path();
    while !existing.exists() {
        match existing.parent() {
            Some(x) => existing = x,
            None => break,
        }
    }
    let fs = sys::fs_type(&p);
    DirInfo {
        unsuitable: fs.as_deref().is_some_and(sys::fs_unsuitable_for_prefix),
        fs,
        free_bytes: fs4::available_space(existing).ok(),
    }
}

#[tauri::command]
async fn system_status() -> SystemStatus {
    // Проверки запускают внешние программы — не держим главный поток.
    tokio::task::spawn_blocking(|| SystemStatus {
        platform: std::env::consts::OS,
        steam_root: proton::steam_root().map(|p| p.to_string_lossy().to_string()),
        steam_running: proton::is_steam_running(),
        umu: proton::umu_available(),
        protons: proton::list_protons().len(),
        ge_proton: proton::list_protons().iter().any(|p| p.name.to_lowercase().contains("ge-proton")),
        cpu_v3: proton::cpu_x86_64_v3(),
        archiver: sys::seven_zip()
            .map(|p| p.to_string_lossy().to_string()),
        unrar: sys::which("unrar").is_some(),
        steam_flatpak: proton::steam_root()
            .is_some_and(|p| p.to_string_lossy().contains("com.valvesoftware.Steam")),
        distro: os_release("ID"),
        distro_like: os_release("ID_LIKE"),
    })
    .await
    .expect("system_status task")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GeResult {
    tag: String,
    /// Последняя версия уже была установлена.
    already: bool,
}

/// Скачивает GE-Proton (только Linux) для мастера первого запуска и кнопки
/// в «Системе»: ставится как «GE-Proton Latest», который потом обновляется сам.
#[tauri::command]
async fn install_ge_proton(app: AppHandle) -> CmdResult<GeResult> {
    install_proton(app, proton::ProtonKind::Ge, None, true).await
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ProtonProgress {
    kind: proton::ProtonKind,
    /// Тег версии или "latest".
    id: String,
    pct: u8,
}

/// Флаги отмены идущих загрузок Proton: ключ «kind:id».
static PROTON_CANCEL: parking_lot::Mutex<Option<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>> =
    parking_lot::Mutex::new(None);

fn proton_job_key(kind: proton::ProtonKind, tag: &Option<String>, latest: bool) -> (String, String) {
    let id = if latest { "latest".to_string() } else { tag.clone().unwrap_or_else(|| "latest".into()) };
    (format!("{kind:?}:{id}"), id)
}

/// Список версий сборки Proton для менеджера (только Linux).
#[tauri::command]
async fn proton_releases(kind: proton::ProtonKind, refresh: bool) -> CmdResult<proton::ReleaseList> {
    proton::releases(kind, refresh).await.map_err(err)
}

/// Скачивает сборку Proton: конкретную версию (`tag`) или «… Latest» (`latest`).
/// Проценты загрузки идут событием `proton-progress`.
#[tauri::command]
async fn install_proton(
    app: AppHandle,
    kind: proton::ProtonKind,
    tag: Option<String>,
    latest: bool,
) -> CmdResult<GeResult> {
    let (key, id) = proton_job_key(kind, &tag, latest);
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut m = PROTON_CANCEL.lock();
        let m = m.get_or_insert_with(HashMap::new);
        if m.contains_key(&key) {
            return Err("Эта версия уже скачивается".into());
        }
        m.insert(key.clone(), flag.clone());
    }
    let (a1, a2, a3) = (app.clone(), app.clone(), app.clone());
    let res = proton::install_proton(
        kind,
        tag.as_deref(),
        latest,
        move |pct| {
            let _ = a1.emit("proton-progress", ProtonProgress { kind, id: id.clone(), pct });
        },
        move |msg| toast(&a2, msg),
        &flag,
        move || a3.state::<AppState>().running.lock().is_empty(),
    )
    .await;
    if let Some(m) = PROTON_CANCEL.lock().as_mut() {
        m.remove(&key);
    }
    res.map(|(tag, already)| GeResult { tag, already }).map_err(err)
}

/// Отменяет загрузку версии Proton.
#[tauri::command]
fn cancel_proton(kind: proton::ProtonKind, tag: Option<String>, latest: bool) {
    let (key, _) = proton_job_key(kind, &tag, latest);
    if let Some(f) = PROTON_CANCEL.lock().as_ref().and_then(|m| m.get(&key)) {
        f.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Удаляет версию Proton из compatibilitytools.d (не во время игры).
#[tauri::command]
fn remove_proton(state: State<AppState>, path: String) -> CmdResult<()> {
    if !state.running.lock().is_empty() {
        return Err("Закройте игру перед удалением Proton".into());
    }
    proton::remove_proton(&path).map_err(err)
}

#[tauri::command]
fn start_steam() -> CmdResult<()> {
    proton::start_steam().map_err(err)
}

// ───────────────────────── Точка входа ─────────────────────────

fn trusted_command_origin(label: &str, url: &tauri::Url) -> bool {
    label == "main" && url.port().is_none() && url.username().is_empty() && url.password().is_none()
        && ((url.scheme() == "tauri" && url.host_str() == Some("localhost"))
            || (matches!(url.scheme(), "http" | "https") && url.host_str() == Some("tauri.localhost")))
}

#[cfg(test)]
#[test]
fn command_origin_requires_local_main_window() {
    let check = |label: &str, url: &str| trusted_command_origin(label, &url.parse().unwrap());
    assert!(check("main", "http://tauri.localhost/"));
    assert!(check("main", "tauri://localhost/index.html"));
    assert!(!check("wv-1", "http://tauri.localhost/"));
    assert!(!check("main", "https://tauri.localhost.evil.example/"));
    assert!(!check("main", "http://tauri.localhost:8080/"));
    assert!(!check("main", "https://example.com/"));
}

fn restrict_commands<F>(handler: F) -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static
where F: Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let webview = invoke.message.webview_ref();
        let trusted = webview.url().ok().is_some_and(|url| trusted_command_origin(webview.label(), &url));
        if !trusted {
            invoke.resolver.reject("Команды доступны только главному окну приложения");
            return true;
        }
        handler(invoke)
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let mut settings: Settings = library::load_json(&data_dir.join("settings.json"));
            if settings.source.is_empty() {
                settings = Settings::default();
            }
            // Выбор базы Hydra убран: это урезанная копия arachnel (без фиксов),
            // она осталась только запасным источником.
            if settings.source == "hydra" {
                settings.source = "arachnel".into();
            }
            if settings.rev < library::SETTINGS_REV {
                settings.migrate();
                let _ = library::save_json(&data_dir.join("settings.json"), &settings);
            }
            let mut games = load_library(&data_dir.join("library.json"));
            // Прерванные установки откатываем в «скачано».
            for g in games.iter_mut() {
                if matches!(g.status, Status::Installing | Status::Preparing) {
                    g.status = Status::Downloaded;
                }
            }
            let resume: Vec<Game> = games
                .iter()
                .filter(|g| g.status == Status::Downloading)
                .cloned()
                .collect();
            let covers_cache: HashMap<String, Option<String>> =
                library::load_json(&data_dir.join("cache/covers-v2.json"));
            app.manage(AppState {
                data_dir,
                settings: Mutex::new(settings),
                games: Mutex::new(games),
                session: tokio::sync::OnceCell::new(),
                torrents: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                running: Mutex::new(HashMap::new()),
                stopped: Mutex::new(Default::default()),
                covers: Mutex::new(covers_cache),
            });
            // «… Latest» версии Proton обновляются сами при запуске (Linux).
            {
                let h = app.handle().clone();
                let h2 = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let latest_key = |kind| proton_job_key(kind, &None, true).0;
                    proton::update_latest_all(
                        move |msg| toast(&h, msg),
                        move |kind| {
                            let mut m = PROTON_CANCEL.lock();
                            let m = m.get_or_insert_with(HashMap::new);
                            let key = latest_key(kind);
                            if m.contains_key(&key) {
                                return None;
                            }
                            let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                            m.insert(key, flag.clone());
                            Some(flag)
                        },
                        move |kind| {
                            if let Some(m) = PROTON_CANCEL.lock().as_mut() {
                                m.remove(&latest_key(kind));
                            }
                        },
                        move || h2.state::<AppState>().running.lock().is_empty(),
                    )
                    .await;
                });
            }
            // Самопроверка загрузки базы Online-Fix: LINFIX_SELFTEST=onlinefix linfix.exe
            if std::env::var("LINFIX_SELFTEST").as_deref() == Ok("onlinefix") {
                let h = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let cache = h.state::<AppState>().data_dir.join("cache");
                    match load_onlinefix(&h, &cache, Fetch::Refresh).await {
                        Ok(r) => println!(
                            "SELFTEST ok: {} игр, {}, свежая {}",
                            r.entries.len(),
                            r.origin,
                            r.newest
                        ),
                        Err(e) => println!("SELFTEST err: {e}"),
                    }
                    h.exit(0);
                });
            }
            // Самопроверка скачивания .torrent с FreeTP: LINFIX_SELFTEST=torrent:21097
            if let Some(id) = std::env::var("LINFIX_SELFTEST").ok().and_then(|v| v.strip_prefix("torrent:").map(str::to_string)) {
                let h = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let dir = std::env::temp_dir().join("ofl-selftest");
                    match download_in_webview(&h, &format!("https://freetp.org/getfile-{id}"), &dir).await {
                        Ok(p) => {
                            let b = std::fs::read(&p).unwrap_or_default();
                            println!("SELFTEST ok: {} ({} байт, torrent: {})", p.display(), b.len(), b.first() == Some(&b'd'));
                        }
                        Err(e) => println!("SELFTEST err: {e}"),
                    }
                    h.exit(0);
                });
            }
            // Докачиваем незавершённые загрузки (librqbit проверит уже скачанные куски).
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                for g in resume {
                    if let Err(e) = start_torrent(handle.clone(), g.clone()).await {
                        handle
                            .state::<AppState>()
                            .update(&g.id, |x| x.last_error = Some(e));
                    }
                }
                notify(&handle);
            });
            Ok(())
        })
        .invoke_handler(restrict_commands(tauri::generate_handler![
            get_catalog,
            fresh_catalog,
            popular,
            check_updates,
            start_game_update,
            app_version,
            sync_titlebar,
            steam_page,
            check_app_update,
            install_app_update,
            dir_info,
            add_game,
            library,
            running_games,
            downloads,
            pause_download,
            resume_download,
            install_game,
            find_executables,
            set_executable,
            apply_addons,
            launch_game,
            stop_game,
            update_game,
            remove_game,
            open_dir,
            open_url,
            get_settings,
            save_settings,
            list_protons,
            system_status,
            start_steam,
            cover,
            install_ge_proton,
            install_proton,
            proton_releases,
            cancel_proton,
            remove_proton,
        ]))
        .run(tauri::generate_context!())
        .expect("error while running OnlineFix-Launcher");
}
