// Config block: MAX_CONFIG_NAME_BYTES bounds profile names; default_dir() resolves
// %LOCALAPPDATA%\yandere\configs with a portable fallback.

use std::fs;
use std::io::Write;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::constants::{CONFIG_EXTENSION, MAX_CONFIG_NAME_BYTES};
use crate::Settings;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Filesystem-backed storage for named config profiles.
///
/// Profiles contain compact JSON but use the `.yd` extension so they are not
/// confused with ordinary JSON files.
#[derive(Clone, Debug)]
pub struct Storage {
    dir: PathBuf,
}

impl Storage {
    /// Creates a storage rooted at `dir` (the directory itself is not created yet).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Creates the config directory, including missing parents.
    pub fn ensure_dir(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)
    }

    /// Lists valid profile names (without the `.yd` extension), sorted.
    pub fn list(&self) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };

        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some(CONFIG_EXTENSION) {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                if Self::validate_name(stem) {
                    names.push(stem.to_owned());
                }
            }
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// True when a profile file exists on disk.
    pub fn exists(&self, name: &str) -> bool {
        self.path_for(name).map(|p| p.is_file()).unwrap_or(false)
    }

    /// Loads a profile; missing files and broken JSON leave callers' settings intact.
    pub fn load(&self, name: &str) -> io::Result<Settings> {
        let mut settings = self.load_raw(name)?;
        settings.active_profile = name.to_owned();
        Ok(settings)
    }

    /// Serializes settings exactly as `save` writes them, for change detection
    /// before committing a disk write.
    pub fn serialize(settings: &Settings) -> io::Result<Vec<u8>> {
        serde_json::to_vec(settings).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
    }

    /// Atomically writes a compact JSON profile to `<dir>/<name>.yd`.
    pub fn save(&self, name: &str, settings: &Settings) -> io::Result<()> {
        let path = self.path_for(name)?;
        self.ensure_dir()?;
        let json = Self::serialize(settings)?;
        atomic_write(&path, &json)
    }

    /// Loads a profile while preserving its stored `active_profile` value.
    /// Unlike `load`, which names every profile after its own file, this is
    /// for reading the boot pointer stored inside `default.yd`.
    pub fn load_raw(&self, name: &str) -> io::Result<Settings> {
        let path = self.path_for(name)?;
        let bytes = read_bounded(&path, 16 * 1024 * 1024)?;
        let mut settings: Settings = serde_json::from_slice(&bytes)
            .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
        settings.combat.normalize_groups();
        crate::hotkeys::finalize_binds(&mut settings);
        Ok(settings)
    }

    /// Removes a profile file.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        fs::remove_file(self.path_for(name)?)
    }

    /// Rejects empty names, `.`/`..`, illegal filename characters and oversized names.
    pub fn validate_name(name: &str) -> bool {
        if name.is_empty() || name.len() > MAX_CONFIG_NAME_BYTES {
            return false;
        }
        if name == "."
            || name == ".."
            || name.ends_with([' ', '.'])
            || name.chars().any(char::is_control)
        {
            return false;
        }
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        {
            return false;
        }
        !name
            .chars()
            .any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    }

    fn path_for(&self, name: &str) -> io::Result<PathBuf> {
        if !Self::validate_name(name) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid config profile name",
            ));
        }
        Ok(self.dir.join(format!("{name}.{CONFIG_EXTENSION}")))
    }
}

/// Reads at most limit bytes, including when a file grows after metadata was read.
pub fn read_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > limit as u64 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "file size limit exceeded",
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "file size limit exceeded",
        ));
    }
    Ok(bytes)
}

/// Commits a fully written sibling file without ever deleting the previous value.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "missing filename"))?;
    let temp = path.with_file_name(format!(
        ".{}.{}.{sequence}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut created = false;
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        created = true;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp, path)
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(source: *const u16, destination: *const u16, flags: u32) -> i32;
    }
    const MOVEFILE_REPLACE_EXISTING: u32 = 1;
    const MOVEFILE_WRITE_THROUGH: u32 = 8;
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Platform-specific default config directory.
pub fn default_dir() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(local_app_data) if !local_app_data.is_empty() => PathBuf::from(local_app_data)
            .join("yandere")
            .join("configs"),
        _ => PathBuf::from("yandere").join("configs"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_broken_profile_is_an_error_not_a_default_reset() {
        let dir = std::env::temp_dir().join(format!(
            "yandere-invalid-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let storage = Storage::new(&dir);
        assert_eq!(
            storage.load("missing").unwrap_err().kind(),
            ErrorKind::NotFound
        );
        storage.ensure_dir().unwrap();
        fs::write(dir.join("broken.yd"), b"{broken").unwrap();
        assert_eq!(
            storage.load("broken").unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn loaded_profile_uses_its_filename_and_repairs_binds() {
        let dir = std::env::temp_dir().join(format!(
            "yandere-identity-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let storage = Storage::new(&dir);
        let mut settings = Settings::default();
        settings.active_profile = "stale".into();
        settings.menu.toggle_key = u32::MAX;
        storage.save("actual", &settings).unwrap();
        let loaded = storage.load("actual").unwrap();
        assert_eq!(loaded.active_profile, "actual");
        assert_eq!(loaded.menu.toggle_key, Settings::default().menu.toggle_key);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn serialize_is_byte_stable_for_clones_and_repeats() {
        // The autosave cache compares serialized bytes between intervals, so
        // repeated and cloned serializations must stay identical.
        let mut settings = Settings::default();
        settings.skins.applied.push(crate::settings::AppliedSkin {
            def_index: 7,
            paint_index: 3,
            ..crate::settings::AppliedSkin::default()
        });
        let first = Storage::serialize(&settings).unwrap();
        assert_eq!(Storage::serialize(&settings).unwrap(), first);
        assert_eq!(Storage::serialize(&settings.clone()).unwrap(), first);
        // Changing anything still produces different bytes.
        settings.active_profile = "other".into();
        assert_ne!(Storage::serialize(&settings).unwrap(), first);
    }

    #[test]
    fn load_raw_preserves_the_stored_boot_pointer() {
        let dir = std::env::temp_dir().join(format!(
            "yandere-boot-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let storage = Storage::new(&dir);
        let mut settings = Settings::default();
        settings.active_profile = "work".into();
        storage.save("default", &settings).unwrap();
        // Raw load keeps the pointer recorded inside the file, while `load`
        // names the profile after its own file.
        let boot = storage.load_raw("default").unwrap();
        assert_eq!(boot.active_profile, "work");
        let named = storage.load("default").unwrap();
        assert_eq!(named.active_profile, "default");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn validation_rules() {
        assert!(Storage::validate_name("default"));
        assert!(!Storage::validate_name(""));
        assert!(!Storage::validate_name("."));
        assert!(!Storage::validate_name(".."));
        assert!(!Storage::validate_name("bad/name"));
        assert!(!Storage::validate_name("bad:name"));
        assert!(!Storage::validate_name(
            &"x".repeat(MAX_CONFIG_NAME_BYTES + 1)
        ));
    }

    #[test]
    fn atomic_replace_preserves_old_data_on_failure_and_supports_updates() {
        let dir = std::env::temp_dir().join(format!("yandere-atomic-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profile");
        atomic_write(&path, b"old").unwrap();
        atomic_write(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let destination = dir.join("blocked");
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("original"), b"keep").unwrap();
        assert!(atomic_write(&destination, b"replacement").is_err());
        assert_eq!(fs::read(destination.join("original")).unwrap(), b"keep");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_short_combat_groups_repairs_indices_and_preserves_saved_values() {
        let dir = std::env::temp_dir().join(format!(
            "yandere-combat-profile-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let storage = Storage::new(&dir);
        let mut settings = Settings::default();
        settings.combat.ragebot.groups.clear();
        settings.combat.ragebot.weapon_group = usize::MAX;
        settings.combat.legit.groups.truncate(1);
        settings.combat.legit.groups[0].fov = 7.5;
        settings.combat.legit.weapons = usize::MAX;
        storage.save("short", &settings).unwrap();
        let loaded = storage.load("short").unwrap();
        let count = crate::settings::WEAPON_GROUP_COUNT;
        assert_eq!(loaded.combat.ragebot.groups.len(), count);
        assert_eq!(loaded.combat.legit.groups.len(), count);
        assert_eq!(loaded.combat.ragebot.weapon_group, count - 1);
        assert_eq!(loaded.combat.legit.weapons, count - 1);
        assert_eq!(loaded.combat.legit.groups[0].fov, 7.5);
        assert_eq!(
            loaded.combat.legit.groups[1].fov,
            crate::settings::LegitGroup::default().fov
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profiles_use_profile_extension() {
        let dir = std::env::temp_dir().join(format!(
            "yandere_storage_test_{}_{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let storage = Storage::new(&dir);
        let mut settings = Settings::default();
        settings.esp.enabled = true;
        settings.misc.bhop = true;
        settings.misc.motion_blur.enabled = true;
        settings.ui.hit_logs = true;
        settings.ui.hud_pos[1] = [0.25, 0.75];
        settings.ui.hud_pos[2] = [0.6, 0.4];
        settings.ui.spotify_pos = [0.4, 0.8];
        settings.visual.tracers.tracer_style = 1;
        settings.esp.weapon = true;
        settings.esp.ammo = true;
        settings.visual.chams.enemy.enabled = true;

        storage.save("test", &settings).expect("save must work");
        assert!(dir.join("test.yd").is_file());
        assert!(storage.exists("test"));
        assert_eq!(
            storage.list().expect("list must work"),
            vec!["test".to_string()]
        );

        let loaded = storage.load("test").expect("load must work");
        assert!(loaded.esp.enabled);
        assert!(loaded.misc.bhop);
        assert!(loaded.misc.motion_blur.enabled);
        assert!(loaded.ui.hit_logs);
        assert_eq!(loaded.ui.hud_pos, settings.ui.hud_pos);
        assert_eq!(loaded.ui.spotify_pos, settings.ui.spotify_pos);
        assert_eq!(loaded.visual.tracers.tracer_style, 1);
        assert!(loaded.esp.weapon);
        assert!(loaded.esp.ammo);
        assert!(loaded.visual.chams.enemy.enabled);

        let _ = fs::remove_dir_all(&dir);
    }
}
