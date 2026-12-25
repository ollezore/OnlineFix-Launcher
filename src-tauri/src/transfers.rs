// SPDX-License-Identifier: GPL-3.0-or-later
//! One worker per active transfer. Only the worker may release its torrent or finish a game.
use super::*;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct Queue {
    waiting: VecDeque<String>,
    active: HashMap<String, Job>,
}

struct Job {
    stop: watch::Sender<bool>,
    started: Instant,
    handle: Option<Arc<ManagedTorrent>>,
    retry: Option<(Instant, String)>,
    copying: bool,
}

impl Queue {
    fn push(&mut self, id: String) {
        if !self.active.contains_key(&id) && !self.waiting.contains(&id) {
            self.waiting.push_back(id);
        }
    }
    fn next(&mut self, limit: usize) -> Option<(String, watch::Receiver<bool>)> {
        if self.active.len() >= limit {
            return None;
        }
        let id = self.waiting.pop_front()?;
        let (stop, rx) = watch::channel(false);
        self.active.insert(
            id.clone(),
            Job {
                stop,
                started: Instant::now(),
                handle: None,
                retry: None,
                copying: false,
            },
        );
        Some((id, rx))
    }
}

pub(super) fn enqueue(app: &AppHandle, id: String) {
    app.state::<AppState>().queue.lock().push(id);
    pump(app);
}

pub(super) fn pump(app: &AppHandle) {
    let state = app.state::<AppState>();
    let limit = state.settings.lock().parallel_downloads.clamp(1, 6);
    loop {
        let job = state.queue.lock().next(limit);
        let Some((id, mut cancel)) = job else { break };
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let state = app.state::<AppState>();
            if let Ok(game) = state.game(&id) {
                if game.status == Status::Downloading && !game.paused && !*cancel.borrow() {
                    let result = transfer(&app, &game, &mut cancel).await;
                    if let Err(e) = result {
                        if !*cancel.borrow() {
                            state.update(&id, |g| g.last_error = Some(e));
                        }
                    }
                }
            }
            state.queue.lock().active.remove(&id);
            drop(cancel);
            notify(&app);
            pump(&app);
        });
    }
}

pub(super) async fn stop(state: &AppState, id: &str) {
    let sender = {
        let mut q = state.queue.lock();
        q.waiting.retain(|v| v != id);
        q.active.get(id).map(|job| job.stop.clone())
    };
    if let Some(stop) = sender {
        stop.send_replace(true);
        // Wait for file handles to close before deleting or reusing a directory.
        stop.closed().await;
    }
}

fn transient(reason: &str) -> bool {
    let lower = reason.to_lowercase();
    [
        "timeout",
        "timed out",
        "network",
        "connection",
        "dns",
        "offline",
        "unreachable",
        "ошибка сети",
        "нет соединения",
        "таймаут",
        "превышено время",
        "нет прогресса",
        "файл не скачался за",
        "соединени",
        "502",
        "503",
        "504",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

// Re-use torrent pieces without hard-linking the new release to rollback files.
// Only seed files recorded for that torrent. A partial copy never becomes a live download.
pub(super) fn seed_update(game: &Game, stop: &watch::Receiver<bool>) -> anyhow::Result<()> {
    let Some(old) = &game.previous else {
        return Ok(());
    };
    if game.download_dir().exists() || old.release_files.is_empty() {
        return Ok(());
    }
    let source = old.download_dir();
    if !source.is_dir() {
        return Ok(());
    }
    let root = source.canonicalize()?;
    std::fs::create_dir_all(game.payload_dir())?;
    let tmp = tempfile::tempdir_in(game.payload_dir())?;
    for path in &old.release_files {
        if *stop.borrow() {
            return Ok(());
        }
        let Ok(rel) = path.strip_prefix(&source) else {
            continue;
        };
        if !rel
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            continue;
        }
        if !path.is_file() || !path.canonicalize()?.starts_with(&root) {
            continue;
        }
        let target = tmp.path().join(rel);
        std::fs::create_dir_all(target.parent().unwrap())?;
        let mut input = std::fs::File::open(path)?;
        let mut out = std::fs::File::create(target)?;
        loop {
            use std::io::Read;
            if *stop.borrow() {
                return Ok(());
            }
            if std::io::copy(&mut input.by_ref().take(8 * 1024 * 1024), &mut out)? == 0 {
                break;
            }
        }
    }
    std::fs::rename(tmp.path(), game.download_dir())?;
    Ok(())
}

async fn transfer(
    app: &AppHandle,
    game: &Game,
    cancel: &mut watch::Receiver<bool>,
) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let id = &game.id;
    state.update(id, |g| g.last_error = None);
    notify(app);
    if game.previous.is_some() && !game.download_dir().exists() {
        if let Some(job) = state.queue.lock().active.get_mut(id) {
            job.copying = true;
        }
        let (copy, stop) = (game.clone(), cancel.clone());
        tokio::task::spawn_blocking(move || seed_update(&copy, &stop))
            .await
            .map_err(err)?
            .map_err(err)?;
        if let Some(job) = state.queue.lock().active.get_mut(id) {
            job.copying = false;
            job.started = Instant::now();
        }
        if *cancel.borrow() {
            return Ok(());
        }
    }
    let mut delays = [5, 15, 45].into_iter();
    loop {
        let result = attempt(app, game, cancel).await;
        if *cancel.borrow() {
            return Ok(());
        }
        match result {
            Ok(()) => return Ok(()),
            Err(e) => {
                let Some(delay) = delays.next().filter(|_| transient(&e)) else {
                    return Err(e);
                };
                let wait = Duration::from_secs(delay);
                if let Some(job) = state.queue.lock().active.get_mut(id) {
                    job.retry = Some((Instant::now() + wait, e));
                }
                tokio::select! {
                    _ = cancel.changed() => return Ok(()),
                    _ = tokio::time::sleep(wait) => {}
                }
                if let Some(job) = state.queue.lock().active.get_mut(id) {
                    job.retry = None;
                    job.started = Instant::now();
                }
            }
        }
    }
}

async fn attempt(
    app: &AppHandle,
    game: &Game,
    cancel: &mut watch::Receiver<bool>,
) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let id = &game.id;
    let session = state.session().await?;
    std::fs::create_dir_all(game.download_dir()).map_err(err)?;
    if *cancel.borrow() {
        return Ok(());
    }
    let source = match fresh::getfile_page(&game.magnet) {
        Some(page) => tokio::select! {
            _ = cancel.changed() => return Ok(()),
            data = fresh_torrent(app, game, &page) => AddTorrent::from_bytes(data?),
        },
        None => AddTorrent::from_url(catalog::normalize_magnet(&game.magnet)),
    };
    if *cancel.borrow() {
        return Ok(());
    }
    let add = session.add_torrent(
        source,
        Some(AddTorrentOptions {
            output_folder: Some(game.download_dir().to_string_lossy().to_string()),
            overwrite: true,
            ..Default::default()
        }),
    );
    let response = tokio::select! {
        _ = cancel.changed() => return Ok(()),
        r = tokio::time::timeout(Duration::from_secs(180), add) =>
            r.map_err(|_| "Превышено время ожидания метаданных".to_string())?.map_err(|e| format!("{e:#}"))?,
    };
    let handle = match response {
        librqbit::AddTorrentResponse::Added(_, handle) => handle,
        librqbit::AddTorrentResponse::AlreadyManaged(_, _) => return Err("Эта раздача уже загружается для другой игры. Дождитесь завершения и повторите обновление.".into()),
        librqbit::AddTorrentResponse::ListOnly(_) => return Err("Торрент не добавлен".into()),
    };
    if game.magnet.starts_with(fresh::SCHEME) {
        state.update(id, |g| g.info_hash = handle.info_hash().as_string());
    }
    if let Some(job) = state.queue.lock().active.get_mut(id) {
        job.handle = Some(handle.clone());
    }
    let result = watch_completion(&handle, cancel).await;
    let release_files = handle
        .with_metadata(|m| {
            m.file_infos
                .iter()
                .map(|f| game.download_dir().join(&f.relative_filename))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    session
        .delete(TorrentIdOrHash::Id(handle.id()), false)
        .await
        .map_err(err)?;
    if let Some(job) = state.queue.lock().active.get_mut(id) {
        job.handle = None;
    }
    if !result? || *cancel.borrow() {
        return Ok(());
    }
    if !claim_preparation(&mut state.games.lock(), game, &release_files) {
        return Ok(());
    }
    state.save_games();
    notify(app);
    if game.update_from.is_some() {
        let exes: Vec<_> = release_files
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
            .collect();
        finish_update_download(app, id, &exes).await;
    } else {
        prepare_game(app, id).await;
    }
    Ok(())
}

// The status check and transition share the library lock. A late completion
// must not prepare a paused, rolled-back or already processed revision.
fn claim_preparation(games: &mut [Game], transfer: &Game, files: &[PathBuf]) -> bool {
    let Some(g) = games.iter_mut().find(|g| {
        g.id == transfer.id
            && g.revision == transfer.revision
            && g.magnet == transfer.magnet
            && !g.paused
            && g.status == Status::Downloading
    }) else {
        return false;
    };
    g.release_files = files.to_vec();
    g.status = Status::Preparing;
    true
}

// librqbit 9.1 binds wait_until_completed to a live instance that is replaced on resume.
async fn watch_completion(
    handle: &ManagedTorrent,
    stop: &mut watch::Receiver<bool>,
) -> CmdResult<bool> {
    let mut last = (0, Instant::now());
    loop {
        if *stop.borrow() {
            return Ok(false);
        }
        let s = handle.stats();
        if let Some(error) = s.error {
            return Err(error);
        }
        if s.finished && !handle.is_paused() {
            return Ok(true);
        }
        if last.0 != s.progress_bytes || s.state.to_string() != "live" {
            last = (s.progress_bytes, Instant::now());
        } else if last.1.elapsed() > Duration::from_secs(180) {
            return Err("Нет прогресса загрузки в течение трёх минут".into());
        }
        tokio::select! {
            _ = stop.changed() => return Ok(false),
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
}

pub(super) fn snapshot(state: &AppState) -> Vec<DownloadInfo> {
    let games = state.games.lock();
    let q = state.queue.lock();
    games
        .iter()
        .filter(|g| g.status == Status::Downloading)
        .map(|g| {
            let job = q.active.get(&g.id);
            let stats = job.and_then(|j| j.handle.as_ref()).map(|h| h.stats());
            let mut info = DownloadInfo {
                id: g.id.clone(),
                state: "queued".into(),
                progress_bytes: 0,
                total_bytes: 0,
                speed_bps: 0,
                eta_secs: None,
                waiting_secs: None,
                error: None,
            };
            if g.paused {
                info.state = "paused".into();
                if let Some((progress, total)) = g.paused_bytes {
                    info.progress_bytes = progress;
                    info.total_bytes = total;
                }
            } else if let Some(e) = &g.last_error {
                info.state = "error".into();
                info.error = Some(e.clone());
            } else if let Some(s) = stats {
                info.state = s.state.to_string();
                info.progress_bytes = s.progress_bytes;
                info.total_bytes = s.total_bytes;
                info.speed_bps = s
                    .live
                    .as_ref()
                    .map(|l| (l.download_speed.mbps * 1048576.0) as u64)
                    .unwrap_or(0);
                info.error = s.error;
            } else if let Some(job) = job {
                if job.copying {
                    info.state = "copying".into();
                } else if let Some((deadline, reason)) = &job.retry {
                    info.state = "retry".into();
                    info.waiting_secs =
                        Some(deadline.saturating_duration_since(Instant::now()).as_secs());
                    info.error = Some(reason.clone());
                } else {
                    info.state = "metadata".into();
                    info.waiting_secs = Some(job.started.elapsed().as_secs());
                }
            }
            info
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fifo_respects_limit_and_deduplicates() {
        let mut queue = Queue::default();
        for name in ["a", "b", "a", "c"] {
            queue.push(name.into());
        }
        assert_eq!(queue.next(1).unwrap().0, "a");
        queue.push("a".into());
        assert!(queue.next(1).is_none());
        queue.active.remove("a");
        assert_eq!(queue.next(2).unwrap().0, "b");
        assert_eq!(queue.next(2).unwrap().0, "c");
        assert!(queue.waiting.is_empty());
        assert!(transient("connection reset"));
        assert!(!transient("disk full"));
    }
}

#[cfg(test)]
mod local_transfer {
    use super::{claim_preparation, watch_completion, Game, Status};
    use librqbit::{
        create_torrent, spawn_utils::BlockingSpawner, AddTorrent, AddTorrentOptions,
        ListenerOptions, Session, SessionOptions,
    };
    use std::{fs, net::Ipv4Addr, time::Duration};
    use tokio::time::timeout;

    fn local_options() -> SessionOptions {
        SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            persistence: None,
            ..Default::default()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn follows_current_transfer_after_three_pauses() -> anyhow::Result<()> {
        timeout(Duration::from_secs(25), check(false)).await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn update_prepares_once_after_three_pauses() -> anyhow::Result<()> {
        timeout(Duration::from_secs(25), check(true)).await?
    }

    async fn check(update: bool) -> anyhow::Result<()> {
        let src = tempfile::tempdir()?;
        let dst = tempfile::tempdir()?;
        let entry = |release: &str| {
            serde_json::from_value(serde_json::json!({
                "title":"Sample","release":release,"infoHash":release,"magnet":release,
                "fileSize":"","uploadDate":"","installKind":0,"addons":[]
            }))
        };
        let mut game = Game::from_entry(&entry("a1234567")?, dst.path());
        if update {
            game.status = Status::Installed;
            game.begin_update(entry("b1234567")?);
        }
        let mut library = [game.clone()];
        let sample = vec![42u8; 1024 * 1024];
        fs::write(src.path().join("sample.bin"), &sample)?;
        let torrent =
            create_torrent(src.path(), Default::default(), &BlockingSpawner::new(1)).await?;
        let sender = Session::new_with_opts(
            src.path().to_owned(),
            SessionOptions {
                listen: Some(ListenerOptions {
                    listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
                    enable_upnp_port_forwarding: false,
                    ..Default::default()
                }),
                ..local_options()
            },
        )
        .await?;
        let peer = sender.listen_addr().unwrap();
        assert!(peer.ip().is_loopback());
        let receiver = Session::new_with_opts(dst.path().to_owned(), local_options()).await?;
        // The launcher frees a queue slot by detaching the handle. Verify that
        // cancellation interrupts the observer and the same output can be reused.
        let first = receiver
            .add_torrent(
                AddTorrent::from_bytes(torrent.as_bytes()?),
                Some(AddTorrentOptions {
                    output_folder: Some(dst.path().to_string_lossy().into_owned()),
                    overwrite: true,
                    ..Default::default()
                }),
            )
            .await?
            .into_handle()
            .unwrap();
        first.wait_until_initialized().await?;
        let (pause, mut paused) = tokio::sync::watch::channel(false);
        let observer = watch_completion(&first, &mut paused);
        tokio::pin!(observer);
        assert!(timeout(Duration::from_millis(50), &mut observer)
            .await
            .is_err());
        pause.send_replace(true);
        assert!(!observer.await.unwrap());
        library[0].paused = true;
        assert!(!claim_preparation(&mut library, &game, &[]));
        library[0].paused = false;
        receiver
            .delete(librqbit::api::TorrentIdOrHash::Id(first.id()), false)
            .await?;
        let handle = receiver
            .add_torrent(
                AddTorrent::from_bytes(torrent.as_bytes()?),
                Some(AddTorrentOptions {
                    initial_peers: Some(vec![peer]),
                    output_folder: Some(dst.path().to_string_lossy().into_owned()),
                    overwrite: true,
                    ..Default::default()
                }),
            )
            .await?
            .into_handle()
            .unwrap();
        handle.wait_until_initialized().await?;

        let (_tx, mut rx) = tokio::sync::watch::channel(false);
        let watching = watch_completion(&handle, &mut rx);
        tokio::pin!(watching);
        for attempt in 0..3 {
            assert!(timeout(Duration::from_millis(150), &mut watching)
                .await
                .is_err());
            receiver.pause(&handle).await?;
            assert!(handle.is_paused());
            if attempt < 2 {
                receiver.unpause(&handle).await?;
            }
        }
        let seed = sender
            .add_torrent(
                AddTorrent::from_bytes(torrent.as_bytes()?),
                Some(AddTorrentOptions {
                    output_folder: Some(src.path().to_string_lossy().into_owned()),
                    overwrite: true,
                    ..Default::default()
                }),
            )
            .await?
            .into_handle()
            .unwrap();
        seed.wait_until_completed().await?;
        receiver.unpause(&handle).await?;

        assert!(watching.await.unwrap());
        let files = [dst.path().join("sample.bin")];
        assert_eq!(fs::read(&files[0])?, sample);
        let mut stale = game.clone();
        stale.revision += 1;
        assert!(!claim_preparation(&mut library, &stale, &files));
        assert!(claim_preparation(&mut library, &game, &files));
        assert!(!claim_preparation(&mut library, &game, &[]));
        assert_eq!(library[0].status, Status::Preparing);
        assert_eq!(library[0].update_from.is_some(), update);
        assert_eq!(library[0].release_files, files);
        Ok(())
    }
}
