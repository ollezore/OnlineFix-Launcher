// SPDX-License-Identifier: GPL-3.0-or-later
//! Библиотека установленных игр и настройки (JSON на диске).

use crate::catalog::{Addon, CatalogEntry};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// Торрент качается.
    Downloading,
    /// Скачано: проверяем файлы и создаём префикс Wine (Linux).
    Preparing,
    /// Скачано, нужно установить (запустить установщик / выбрать exe).
    Downloaded,
    /// Распаковка архивов / работа установщика.
    Installing,
    /// Установщик закрылся, нужно выбрать exe игры.
    NeedsExe,
    /// Готово к запуску.
    Installed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub id: String,
    pub title: String,
    pub release: String,
    pub magnet: String,
    pub info_hash: String,
    pub file_size: String,
    pub article_url: Option<String>,
    pub install_kind: u8,
    #[serde(default)]
    pub addons: Vec<Addon>,
    #[serde(default)]
    pub addons_applied: bool,
    /// Какой из вариантов фикса поставлен (название из базы).
    #[serde(default)]
    pub addon_applied: Option<String>,
    pub status: Status,
    /// Откуда раздача: "freetp" (пусто в старых записях) или "onlinefix".
    #[serde(default)]
    pub source: String,
    /// Найдены ли файлы Online-Fix в папке игры (вычисляется при каждом запросе).
    #[serde(default, skip_deserializing)]
    pub fix_detected: bool,
    /// Корень игры: <games_dir>/<id>. Внутри: download/, prefix/, extracted/.
    pub dir: PathBuf,
    pub exe: Option<PathBuf>,
    #[serde(default)]
    pub launch_args: String,
    /// Дополнительные переменные окружения `KEY=VAL KEY2=VAL2`.
    #[serde(default)]
    pub env: String,
    /// Свои DLL overrides (пусто — стандартные для Online-Fix).
    #[serde(default)]
    pub dll_overrides: String,
    /// Запуск с окружением Spacewar (480) — для онлайна через Steam.
    #[serde(default = "yes")]
    pub spacewar: bool,
    /// Имя версии Proton; None — из общих настроек.
    #[serde(default)]
    pub proton: Option<String>,
    #[serde(default)]
    pub playtime_secs: u64,
    #[serde(default)]
    pub last_played: Option<u64>,
    pub added_at: u64,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Когда запускали установщик (unix-время) — чтобы найти, куда он поставил игру.
    #[serde(default)]
    pub install_started: Option<u64>,
    /// Дата раздачи из базы — чтобы понять, что вышла версия новее.
    #[serde(default)]
    pub upload_date: String,
    /// Название в базе (пользователь может переименовать игру — сравниваем по нему).
    #[serde(default)]
    pub catalog_title: String,
    /// Идёт обновление: имя прошлой раздачи (для подписи «v1 → v2»).
    #[serde(default)]
    pub update_from: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub paused_bytes: Option<(u64, u64)>,
    #[serde(default)]
    pub skipped_update: Option<String>,
    #[serde(default)]
    pub download_only: bool,
    // Изолированные файлы обновления. Ноль — исходная структура 0.4.2.
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<Game>>,
    /// Только EXE новой раздачи, пока пользователь выбирает файл запуска.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub update_exes: Vec<PathBuf>,
    /// Файлы текущей раздачи (после скачивания). Установщик и архивы ищем только
    /// среди них: после обновления в папке остаются файлы прошлой версии.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_files: Vec<PathBuf>,
    /// Префикс Proton не в папке игры (выбран отдельно или папка игры на NTFS/exFAT).
    #[serde(default)]
    pub prefix_dir: Option<PathBuf>,
    /// Куда установщик поставил игру (папка, которую мы ему передали, или найденная
    /// в реестре Windows, если пользователь выбрал свою).
    #[serde(default)]
    pub install_dir: Option<PathBuf>,
}

/// Название для сравнения: только буквы и цифры в нижнем регистре.
pub fn norm_title(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn default_parallel() -> usize { 2 }

fn yes() -> bool {
    true
}

impl Game {
    pub fn from_entry(e: &CatalogEntry, games_dir: &Path) -> Self {
        let id = format!(
            "{}-{}",
            crate::files::sanitize(&e.title).to_lowercase(),
            &e.info_hash[..8.min(e.info_hash.len())]
        );
        Game {
            dir: games_dir.join(&id),
            id,
            title: e.title.clone(),
            release: e.release.clone(),
            magnet: e.magnet.clone(),
            info_hash: e.info_hash.clone(),
            file_size: e.file_size.clone(),
            article_url: e.article_url.clone(),
            install_kind: e.install_kind,
            addons: e.addons.clone(),
            addons_applied: false,
            addon_applied: None,
            status: Status::Downloading,
            source: e.source.clone(),
            fix_detected: false,
            exe: None,
            launch_args: String::new(),
            env: String::new(),
            dll_overrides: String::new(),
            spacewar: true,
            proton: None,
            playtime_secs: 0,
            last_played: None,
            added_at: now(),
            last_error: None,
            install_started: None,
            upload_date: e.upload_date.clone(),
            catalog_title: e.title.clone(),
            update_from: None,
            favorite: false,
            paused: false,
            paused_bytes: None,
            skipped_update: None,
            download_only: false,
            revision: 0,
            previous: None,
            update_exes: Vec::new(),
            release_files: Vec::new(),
            prefix_dir: None,
            install_dir: None,
        }
    }
    pub fn payload_dir(&self) -> PathBuf {
        if self.revision == 0 { self.dir.clone() }
        else { self.dir.join("versions").join(self.revision.to_string()) }
    }
    pub fn begin_update(&mut self, e: CatalogEntry) {
        let mut old = self.clone();
        old.previous = None;
        self.previous = Some(Box::new(old));
        self.revision = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_millis() as u64;
        while self.revision == 0 || self.payload_dir().exists() { self.revision += 1; }
        self.update_from = Some(std::mem::replace(&mut self.release, e.release));
        self.magnet = e.magnet;
        self.info_hash = e.info_hash;
        self.file_size = e.file_size;
        self.upload_date = e.upload_date;
        if e.article_url.is_some() { self.article_url = e.article_url; }
        self.install_kind = e.install_kind;
        self.addons = e.addons;
        self.addons_applied = false;
        self.update_exes.clear();
        self.release_files.clear();
        self.install_dir = None;
        self.install_started = None;
        self.exe = None;
        self.status = Status::Downloading;
        self.paused = false;
        self.paused_bytes = None;
        self.skipped_update = None;
        self.last_error = None;
    }
    pub fn rollback(&mut self) -> Result<(), String> {
        let old = self.previous.as_deref().ok_or("Нет предыдущей версии")?;
        if old.status == Status::Installed && !old.exe.as_deref().is_some_and(Path::is_file) {
            return Err("Не найден файл предыдущей версии".into());
        }
        let mut restored = *self.previous.take().unwrap();
        restored.skipped_update = Some(self.magnet.clone());
        restored.favorite = self.favorite;
        restored.title = self.title.clone();
        restored.playtime_secs = self.playtime_secs;
        restored.last_played = self.last_played;
        restored.launch_args = self.launch_args.clone();
        restored.env = self.env.clone();
        restored.proton = self.proton.clone();
        restored.spacewar = self.spacewar;
        restored.dll_overrides = self.dll_overrides.clone();
        restored.download_only = self.download_only;
        *self = restored;
        Ok(())
    }
    pub fn download_dir(&self) -> PathBuf {
        self.payload_dir().join("download")
    }
    pub fn extracted_dir(&self) -> PathBuf {
        self.payload_dir().join("extracted")
    }
    pub fn compat_dir(&self) -> PathBuf {
        self.prefix_dir.clone().unwrap_or_else(|| self.dir.join("prefix"))
    }
    /// Папка, в которую лаунчер просит установщик поставить игру.
    pub fn target_install_dir(&self) -> PathBuf {
        self.payload_dir().join("game")
    }
    pub fn drive_c(&self) -> PathBuf {
        self.compat_dir().join("pfx/drive_c")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub games_dir: PathBuf,
    /// "arachnel" (по умолчанию, с фиксами и ссылками на статьи) или "hydra".
    pub source: String,
    /// Имя версии Proton по умолчанию; None — первая найденная.
    pub proton: Option<String>,
    /// Запускать через umu-run, если установлен.
    pub use_umu: bool,
    /// Ограничение скорости загрузки, МБ/с (0 — без лимита). Меняется на ходу.
    #[serde(default)]
    pub download_limit_mbps: u32,
    /// Писать логи Proton в <игра>/proton.log (по умолчанию выключено).
    #[serde(default)]
    pub proton_log: bool,
    /// Подключать оверлей Steam (Shift+Tab) к игре, как это делает сам Steam.
    #[serde(default = "yes")]
    pub steam_overlay: bool,
    /// Общая папка для префиксов Proton (внутри — папка на каждую игру).
    /// None — префикс лежит в папке игры.
    #[serde(default)]
    pub prefixes_dir: Option<PathBuf>,
    /// Запускать игры через Wayland-драйвер Wine (PROTON_ENABLE_WAYLAND=1).
    #[serde(default)]
    pub wayland: bool,
    /// Автоматически проверять обновления игр при старте и каждые 5 минут и скачивать их.
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default = "default_parallel")]
    pub parallel_downloads: usize,
    /// Версия формата настроек — для однократных миграций.
    #[serde(default)]
    pub rev: u32,
}

/// Текущая версия формата настроек.
pub const SETTINGS_REV: u32 = 1;

impl Settings {
    /// Однократные исправления старых настроек.
    pub fn migrate(&mut self) {
        if self.rev < 1 {
            // Раньше логи Proton писались всегда — теперь по умолчанию выключены.
            self.proton_log = false;
        }
        self.rev = SETTINGS_REV;
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            games_dir: dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join("Games/OnlineFix-Launcher"),
            source: "arachnel".into(),
            proton: None,
            use_umu: false,
            download_limit_mbps: 0,
            steam_overlay: true,
            proton_log: false,
            prefixes_dir: None,
            wayland: false,
            auto_update: false,
            parallel_downloads: default_parallel(),
            rev: SETTINGS_REV,
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn load_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read(path)
        .ok()
        .and_then(|b| {
            // Блокнот / PowerShell 5 пишут UTF-8 с BOM — пропускаем его.
            let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
            serde_json::from_slice(b).ok()
        })
        .unwrap_or_default()
}

/// Читает JSON, различая «файла нет» (Ok(None)) и «файл битый» (Err).
pub fn try_load_json<T: for<'de> Deserialize<'de>>(path: &Path) -> anyhow::Result<Option<T>> {
    let b = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
    Ok(Some(serde_json::from_slice(b)?))
}

/// Все записи JSON идут по очереди: несколько потоков могут сохранять один файл.
static SAVE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    let data = serde_json::to_vec_pretty(value)?;
    let _guard = SAVE_LOCK.lock();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}-{n}.tmp", std::process::id()));
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Сохраняет с резервной копией прошлой версии (`<file>.bak`).
pub fn save_json_with_backup<T: Serialize + serde::de::DeserializeOwned>(path: &Path, value: &T) -> anyhow::Result<()> {
    if let Ok(Some(previous)) = try_load_json::<T>(path) {
        save_json(&path.with_extension("json.bak"), &previous)?;
    }
    save_json(path, value)
}

#[cfg(test)]
mod tests {
    #[test]
    fn corrupt_primary_does_not_replace_backup() {
        let dir = std::env::temp_dir().join(format!("ofl-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.json");
        let backup = file.with_extension("json.bak");
        std::fs::write(&file, b"broken").unwrap();
        std::fs::write(&backup, b"[42]").unwrap();
        super::save_json_with_backup(&file, &vec![7]).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), b"[42]");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wrong_schema_cannot_replace_backup() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("library.json");
        let bak = file.with_extension("json.bak");
        std::fs::write(&file, br#"[{"title":"Sample"}]"#).unwrap();
        std::fs::write(&bak, b"[]").unwrap();
        super::save_json_with_backup(&file, &Vec::<super::Game>::new()).unwrap();
        assert!(super::try_load_json::<Vec<super::Game>>(&bak).unwrap().unwrap().is_empty());
    }

    #[test]
    fn concurrent_saves_stay_valid() {
        let dir = std::env::temp_dir().join(format!("ofl-save-{}", std::process::id()));
        let file = dir.join("x.json");
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let f = file.clone();
                std::thread::spawn(move || {
                    for j in 0..50 {
                        super::save_json(&f, &vec![i * 1000 + j; 200]).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let v: Option<Vec<u32>> = super::try_load_json(&file).unwrap();
        assert_eq!(v.unwrap().len(), 200);
        let _ = std::fs::remove_dir_all(dir);
    }
}
