// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::fs;
use tauri_plugin_dialog::DialogExt;

fn archive(source: &Path, destination: &Path) -> anyhow::Result<()> {
    let src = source.canonicalize()?;
    let parent = destination
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Нет папки назначения"))?;
    anyhow::ensure!(
        src.is_dir() && !parent.canonicalize()?.starts_with(&src),
        "Выберите папку вне сохраняемых данных"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut tar = tar::Builder::new(tmp.as_file_mut());
        // Wine prefixes contain links to host disks. Archive links themselves, never their targets.
        tar.follow_symlinks(false);
        tar.append_dir_all("backup", &src)?;
        tar.finish()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(destination)?;
    Ok(())
}

pub(super) async fn export(
    app: AppHandle,
    id: Option<String>,
    prefix: bool,
) -> CmdResult<Option<String>> {
    let state = app.state::<AppState>();
    let game = id.as_deref().map(|i| state.game(i)).transpose()?;
    if let Some(g) = &game {
        if state.running.lock().contains_key(&g.id)
            || matches!(g.status, Status::Preparing | Status::Installing)
        {
            return Err("Сначала закройте игру".into());
        }
    }
    let games = game.is_none().then(|| state.games.lock().clone());
    tokio::task::spawn_blocking(move || -> anyhow::Result<Option<String>> {
        let source = match &game {
            Some(g) if prefix && !sys::IS_WINDOWS => Some(g.compat_dir()),
            Some(_) => {
                let Some(dir) = app.dialog().file().blocking_pick_folder() else {
                    return Ok(None);
                };
                Some(dir.into_path()?)
            }
            None => None,
        };
        let filename = match &game {
            Some(g) => format!("{}-{}.tar", files::sanitize(&g.title), library::now()),
            None => format!("library-{}.json", library::now()),
        };
        let Some(dest) = app
            .dialog()
            .file()
            .set_file_name(filename)
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let dest = dest.into_path()?;
        if let Some(g) = &game {
            if let (Ok(root), Some(folder)) = (g.dir.canonicalize(), dest.parent()) {
                anyhow::ensure!(
                    !folder.canonicalize()?.starts_with(root),
                    "Выберите папку вне сохраняемых данных"
                );
            }
        }
        if let Some(dir) = source {
            archive(&dir, &dest)?;
        } else if let Some(games) = games {
            library::save_json(&dest, &games)?;
        }
        Ok(Some(dest.to_string_lossy().into_owned()))
    })
    .await
    .map_err(err)?
    .map_err(err)
}

pub(super) fn delete_payload(g: &Game, keep_prefix: bool) -> anyhow::Result<()> {
    let prefix = g.compat_dir();
    if !keep_prefix || !prefix.starts_with(&g.dir) {
        fs::remove_dir_all(&g.dir)?;
    } else {
        // Keep the existing prefix in place so re-adding the game finds it again.
        for entry in fs::read_dir(&g.dir)? {
            let entry = entry?;
            if prefix.starts_with(entry.path()) {
                continue;
            }
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(root: &Path) -> Game {
        let entry = serde_json::from_value(serde_json::json!({
            "title":"Sample","release":"v1","infoHash":"12345678","magnet":"sample",
            "fileSize":"","uploadDate":"","installKind":0,"addons":[]
        }))
        .unwrap();
        Game::from_entry(&entry, root)
    }

    #[test]
    fn archive_and_keep_prefix() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let g = sample(tmp.path());
        fs::create_dir_all(g.compat_dir())?;
        fs::create_dir_all(g.download_dir())?;
        fs::write(g.compat_dir().join("save.bin"), b"save")?;
        let target = tmp.path().join("backup.tar");
        assert!(archive(&g.compat_dir(), &g.compat_dir().join("bad.tar")).is_err());
        archive(&g.compat_dir(), &target)?;
        tar::Archive::new(fs::File::open(target)?).unpack(tmp.path().join("restore"))?;
        assert_eq!(
            fs::read(tmp.path().join("restore/backup/save.bin"))?,
            b"save"
        );
        delete_payload(&g, true)?;
        assert_eq!(fs::read(g.compat_dir().join("save.bin"))?, b"save");
        assert!(!g.download_dir().exists());
        Ok(())
    }
    #[test]
    fn restart_then_rollback_retains_previous_files_and_preferences() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut g = sample(tmp.path());
        let old = g.download_dir().join("demo.exe");
        fs::create_dir_all(g.download_dir())?;
        fs::write(&old, b"v1")?;
        g.exe = Some(old.clone());
        g.release_files.push(old.clone());
        g.status = Status::Installed;
        g.begin_update(serde_json::from_value(serde_json::json!({
            "title":"Sample","release":"v2","infoHash":"87654321","magnet":"new",
            "fileSize":"","uploadDate":"","installKind":0,"addons":[]
        }))?);
        g.paused = true;
        g.favorite = true;
        let (_tx, rx) = tokio::sync::watch::channel(false);
        transfers::seed_update(&g, &rx)?;
        assert_eq!(fs::read(g.download_dir().join("demo.exe"))?, b"v1");
        fs::write(g.download_dir().join("demo.exe"), b"v2")?;
        let mut g: Game = serde_json::from_slice(&serde_json::to_vec(&g)?)?;
        assert!(g.paused && g.exe.is_none());
        g.rollback().unwrap();
        assert_eq!(g.exe.as_ref(), Some(&old));
        assert_eq!(fs::read(old)?, b"v1");
        assert_eq!(g.release, "v1");
        assert_eq!(g.skipped_update.as_deref(), Some("new"));
        assert!(g.favorite && !g.paused && g.previous.is_none());
        Ok(())
    }
}
