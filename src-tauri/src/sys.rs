// SPDX-License-Identifier: GPL-3.0-or-later
//! Платформенные мелочи: запуск процессов без консоли, поиск программ.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;

pub const IS_WINDOWS: bool = cfg!(target_os = "windows");

/// `Command` без всплывающего окна консоли на Windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    clean_appimage_env(&mut c);
    c
}

/// Из AppImage дочерним процессам (скрипт `proton` на системном python3, Wine, игры)
/// достаются PYTHONHOME/PYTHONPATH, LD_LIBRARY_PATH и прочее с путями внутри AppImage —
/// из-за них python падает с «No module named 'encodings'». Убираем всё это.
#[cfg(not(target_os = "windows"))]
fn clean_appimage_env(c: &mut Command) {
    let Some(appdir) = std::env::var_os("APPDIR").filter(|d| !d.is_empty()) else {
        return;
    };
    let appdir = std::path::PathBuf::from(appdir);
    for k in [
        "PYTHONHOME", "PYTHONPATH", "PERLLIB", "PERL5LIB", "GSETTINGS_SCHEMA_DIR",
        "GDK_PIXBUF_MODULE_FILE", "GDK_PIXBUF_MODULEDIR", "GTK_PATH", "GTK_EXE_PREFIX",
        "GTK_DATA_PREFIX", "GTK_IM_MODULE_FILE", "QT_PLUGIN_PATH", "GST_PLUGIN_SYSTEM_PATH",
        "GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_PATH", "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_SCANNER",
        "GST_PLUGIN_SCANNER_1_0", "APPDIR", "APPIMAGE", "ARGV0", "OWD",
    ] {
        c.env_remove(k);
    }
    // Списки путей: выкидываем только элементы внутри AppImage.
    for k in ["LD_LIBRARY_PATH", "PATH", "XDG_DATA_DIRS", "XDG_CONFIG_DIRS"] {
        if let Some(v) = std::env::var_os(k) {
            let kept: Vec<_> = std::env::split_paths(&v).filter(|p| !p.starts_with(&appdir)).collect();
            if kept.is_empty() {
                c.env_remove(k);
            } else if let Ok(j) = std::env::join_paths(kept) {
                c.env(k, j);
            }
        }
    }
}

/// Ищет исполняемый файл в PATH.
pub fn which(bin: &str) -> Option<PathBuf> {
    let names: Vec<String> = if IS_WINDOWS {
        vec![format!("{bin}.exe"), bin.to_string()]
    } else {
        vec![bin.to_string()]
    };
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .flat_map(|p| names.iter().map(move |n| p.join(n)))
        .find(|p| p.is_file())
}

/// Тип файловой системы, на которой лежит путь (Linux, `stat -f`). Путь может
/// ещё не существовать — тогда смотрим ближайшую существующую папку выше.
pub fn fs_type(path: &std::path::Path) -> Option<String> {
    if IS_WINDOWS {
        return None;
    }
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    let out = command("stat").args(["-f", "-c", "%T"]).arg(p).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_lowercase())
}

/// Префикс Wine/Proton не работает на файловых системах без симлинков и прав Unix
/// (разделы Windows: NTFS через ntfs-3g/ntfs3, exFAT, FAT).
pub fn fs_unsuitable_for_prefix(fs: &str) -> bool {
    matches!(fs, "vfat" | "msdos" | "exfat" | "fuseblk" | "ntfs" | "ntfs3" | "fat" | "fat32")
}

fn program_files() -> Vec<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .iter()
        .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
        .chain([
            PathBuf::from(r"C:\Program Files"),
            PathBuf::from(r"C:\Program Files (x86)"),
        ])
        .collect()
}

/// The Windows executable includes the official 7-Zip console program and codecs.
/// Materialize them in the user's cache, verifying the bytes on every app start.
#[cfg(all(windows, target_arch = "x86_64"))]
fn bundled_seven_zip() -> Option<PathBuf> {
    use std::io::Write;
    static PROGRAM: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    PROGRAM.get_or_init(|| {
        let dir = dirs::cache_dir()?.join("OnlineFix-Launcher").join("7zip-26.06-x64");
        std::fs::create_dir_all(&dir).ok()?;
        for (name, bytes) in [
            ("7z.exe", &include_bytes!("../vendor/7zip/7z.exe")[..]),
            ("7z.dll", &include_bytes!("../vendor/7zip/7z.dll")[..]),
            ("License.txt", &include_bytes!("../vendor/7zip/License.txt")[..]),
        ] {
            let path = dir.join(name);
            if std::fs::read(&path).ok().as_deref() == Some(bytes) { continue; }
            let mut temp = tempfile::NamedTempFile::new_in(&dir).ok()?;
            temp.write_all(bytes).ok()?;
            temp.persist(&path).ok()?;
        }
        Some(dir.join("7z.exe"))
    }).clone()
}

/// 7-Zip: PATH или стандартные папки установки на Windows.
pub fn seven_zip() -> Option<PathBuf> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Some(path) = bundled_seven_zip() { return Some(path); }
    for b in ["7z", "7zz", "7za"] {
        if let Some(p) = which(b) {
            return Some(p);
        }
    }
    if IS_WINDOWS {
        for pf in program_files() {
            let p = pf.join("7-Zip").join("7z.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// WinRAR (умеет rar/zip/7z/iso) — только Windows.
#[cfg(test)]
pub fn winrar() -> Option<PathBuf> {
    if !IS_WINDOWS {
        return None;
    }
    which("WinRAR").or_else(|| {
        program_files()
            .into_iter()
            .map(|pf| pf.join("WinRAR").join("WinRAR.exe"))
            .find(|p| p.is_file())
    })
}

/// Установленные программы из реестра Windows: ключ удаления → папка установки.
/// Снимок до и после установщика показывает, куда пользователь поставил игру.
pub fn uninstall_locations() -> std::collections::HashMap<String, PathBuf> {
    let mut out = std::collections::HashMap::new();
    if !IS_WINDOWS {
        return out;
    }
    // PowerShell, а не reg.exe: reg выводит в OEM-кодировке и портит кириллицу.
    let script = r#"[Console]::OutputEncoding = [Text.Encoding]::UTF8
$roots = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*',
         'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*',
         'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
foreach ($r in $roots) {
  Get-ItemProperty $r -ErrorAction SilentlyContinue | ForEach-Object {
    $loc = $_.'Inno Setup: App Path'
    if (-not $loc) { $loc = $_.InstallLocation }
    if ($loc) { $_.PSPath + [char]9 + $loc }
  }
}"#;
    let Ok(o) = command("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
    else {
        return out;
    };
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        if let Some((key, loc)) = line.split_once('\t') {
            let loc = loc.trim().trim_matches('"');
            if !loc.is_empty() {
                out.insert(key.trim().to_string(), PathBuf::from(loc));
            }
        }
    }
    out
}

/// Pid процессов, чей exe лежит внутри `dir` (Windows). Нужен для игр, которые
/// перезапускают сами себя: исходный процесс выходит, а игра продолжает работать.
/// На Linux — пусто (там ждём wineserver через `proton waitforexitandrun`).
#[cfg(windows)]
pub fn processes_under(dir: &std::path::Path) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    let want = dir.to_string_lossy().to_lowercase().trim_end_matches('\\').to_string() + "\\";
    let me = std::process::id();
    let mut out = vec![];
    // SAFETY: стандартный обход снимка процессов; все хэндлы закрываются.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let pid = e.th32ProcessID;
            if pid != 0 && pid != me {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !h.is_null() {
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0 {
                        let path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
                        if path.starts_with(&want) {
                            out.push(pid);
                        }
                    }
                    CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    out
}

#[cfg(not(windows))]
pub fn processes_under(_dir: &std::path::Path) -> Vec<u32> {
    vec![]
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(windows)]
    fn finds_own_cargo_processes() {
        // Тест запущен из target\debug\deps — там лежит и наш exe (но себя мы исключаем),
        // главное — функция отрабатывает без паники и не находит чужое.
        let exe = std::env::current_exe().unwrap();
        let none = super::processes_under(&exe.parent().unwrap().join("no-such-dir"));
        assert!(none.is_empty());
        let win = super::processes_under(std::path::Path::new(r"C:\Windows\System32"));
        assert!(!win.is_empty(), "svchost и т.п. должны найтись");
    }

    #[test]
    #[ignore]
    fn uninstall_snapshot() {
        let m = super::uninstall_locations();
        for (k, v) in m.iter().take(5) {
            println!("{k} -> {}", v.display());
        }
        println!("total {}", m.len());
        assert!(!super::IS_WINDOWS || !m.is_empty());
    }
}
