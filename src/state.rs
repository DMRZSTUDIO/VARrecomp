//! Versioned local settings and folder history. No archive operations.
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const SCHEMA_VERSION: u64 = 1;
pub const HISTORY_LIMIT: usize = 200;
pub const MAX_STATE_BYTES: u64 = 32 * 1024 * 1024;

mod reset;
pub use reset::{ResetError, ResetIssue, ResetStage, ResetTarget};

fn previous(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".previous");
    PathBuf::from(name)
}

fn try_read_json(path: &Path) -> Result<Option<Value>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    read_json_file(&file).with_context(|| format!("Read {}", path.display()))
}

fn read_json_file(file: &File) -> Result<Option<Value>> {
    if file.metadata()?.len() > MAX_STATE_BYTES {
        bail!("State exceeds the supported size limit");
    }
    let mut encoded = Vec::new();
    file.take(MAX_STATE_BYTES + 1).read_to_end(&mut encoded)?;
    if encoded.len() as u64 > MAX_STATE_BYTES {
        bail!("State exceeds the supported size limit");
    }
    Ok(serde_json::from_slice::<Value>(&encoded)
        .ok()
        .filter(Value::is_object))
}

// Don't mistake an inaccessible primary file for a missing/corrupt one. A
// fallback loaded during a temporary sharing violation could replace newer
// preferences or calculations as soon as the lock is released.
fn load_checked(path: &Path, valid: impl Fn(&Value) -> bool) -> Result<Value> {
    let prior = previous(path);
    for candidate in [path, &prior] {
        if let Some(data) = try_read_json(candidate)
            .with_context(|| format!("Cannot read {}", candidate.display()))?
            .filter(&valid)
        {
            return Ok(data);
        }
    }
    if path.try_exists()? || prior.try_exists()? {
        bail!("No valid copy of {} could be loaded", path.display());
    }
    Ok(json!({}))
}

pub fn load_json(path: &Path) -> Value {
    load_checked(path, |_| true).unwrap_or_else(|_| json!({}))
}

fn atomic_bytes(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .context("State path has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".state-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    temporary.write_all(content)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn save_json(path: &Path, value: &Value) -> Result<()> {
    save_checked(path, value, Value::is_object, false)
}

fn save_checked(
    path: &Path,
    value: &Value,
    valid: impl Fn(&Value) -> bool,
    versioned: bool,
) -> Result<()> {
    if !value.is_object() || !valid(value) {
        bail!("Invalid state record");
    }
    let encoded = serde_json::to_vec(value)?;
    if encoded.len() as u64 > MAX_STATE_BYTES {
        bail!("State exceeds the supported size limit");
    }
    let prior_path = previous(path);
    let old = try_read_json(path)?;
    // Redundant saves should not rotate away the last *different* valid state.
    if old.as_ref() == Some(value) {
        return Ok(());
    }
    if versioned {
        for item in [old.as_ref(), try_read_json(&prior_path)?.as_ref()]
            .into_iter()
            .flatten()
        {
            if item["schema_version"]
                .as_u64()
                .is_some_and(|v| v > SCHEMA_VERSION)
            {
                bail!(
                    "A newer settings format was found. The existing data was not overwritten: {}",
                    path.display()
                );
            }
        }
    }
    if let Some(old) = old.filter(&valid) {
        atomic_bytes(&prior_path, &serde_json::to_vec(&old)?)?;
    }
    atomic_bytes(path, &encoded)
}

/// Use one case-normalized key for equivalent local folder paths.
pub fn folder_key(folder: &Path) -> Result<String> {
    let resolved = if folder.exists() {
        crate::platform::normalized_path(folder)?
    } else {
        let absolute = std::path::absolute(folder)?;
        // Resolve the nearest existing ancestor, retaining only lexical suffixes.
        let mut ancestor = absolute.as_path();
        let mut suffix = Vec::new();
        while !ancestor.exists() {
            suffix.push(
                ancestor
                    .file_name()
                    .context("Cannot normalize folder path")?
                    .to_os_string(),
            );
            ancestor = ancestor
                .parent()
                .context("Cannot normalize folder parent")?;
        }
        let mut result = crate::platform::normalized_path(ancestor)?;
        for component in suffix.iter().rev() {
            result.push(component);
        }
        result
    };
    key_for_normalized_path(&resolved)
}

/// No filesystem access: the folder reader has already resolved this path.
pub fn key_for_normalized_path(resolved: &Path) -> Result<String> {
    let text = resolved
        .to_str()
        .context("Folder path cannot be encoded as Unicode")?;
    #[cfg(windows)]
    {
        Ok(text.replace('/', "\\").to_lowercase())
    }
    #[cfg(not(windows))]
    {
        Ok(text.to_owned())
    }
}

#[derive(Debug, Clone)]
pub struct StateStore {
    pub directory: PathBuf,
}

impl StateStore {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }
    pub fn default_directory() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("VARRECOMP_STATE_DIR").filter(|p| !p.is_empty()) {
            return Ok(std::path::absolute(path)?);
        }
        let base = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
        Ok(PathBuf::from(base).join("VARrecomp"))
    }
    pub fn app_path(&self) -> PathBuf {
        self.directory.join("app_state.json")
    }
    pub fn folder_path(&self, folder: &Path) -> Result<PathBuf> {
        Ok(self.path_for_key(&folder_key(folder)?))
    }
    fn path_for_key(&self, key: &str) -> PathBuf {
        let digest = format!("{:x}", Sha256::digest(key.as_bytes()));
        self.directory
            .join("folders")
            .join(format!("{digest}.json"))
    }
    pub fn load_app(&self) -> Value {
        self.try_load_app().unwrap_or_else(|_| json!({}))
    }
    pub fn try_load_app(&self) -> Result<Value> {
        load_checked(&self.app_path(), valid_app)
    }
    pub fn save_app(&self, value: &Value) -> Result<()> {
        let mut data = value
            .as_object()
            .context("App state must be an object")?
            .clone();
        data.insert("schema_version".into(), json!(SCHEMA_VERSION));
        save_checked(&self.app_path(), &Value::Object(data), valid_app, true)
    }
    pub fn load_folder(&self, folder: &Path) -> Value {
        let Ok(key) = folder_key(folder) else {
            return json!({});
        };
        self.load_folder_by_key(&key)
    }
    pub fn load_folder_by_key(&self, key: &str) -> Value {
        self.try_load_folder_by_key(key)
            .unwrap_or_else(|_| json!({}))
    }
    pub fn try_load_folder_by_key(&self, key: &str) -> Result<Value> {
        load_checked(&self.path_for_key(key), |v| valid_folder(v, key))
    }
    pub fn save_folder(&self, folder: &Path, value: &Value) -> Result<()> {
        self.save_folder_by_key(&folder_key(folder)?, value)
    }
    pub fn save_folder_by_key(&self, key: &str, value: &Value) -> Result<()> {
        self.save_folder_snapshot(key, value.clone())
    }
    pub(crate) fn save_folder_snapshot(&self, key: &str, mut value: Value) -> Result<()> {
        let data = value
            .as_object_mut()
            .context("Folder state must be an object")?;
        data.insert("schema_version".into(), json!(SCHEMA_VERSION));
        data.insert("folder_key".into(), json!(key));
        save_checked(
            &self.path_for_key(key),
            &value,
            |v| valid_folder(v, key),
            true,
        )
    }
    /// Only patch the active primary snapshot. A prior copy might describe a
    /// different job and must never be used as a checkpoint base.
    pub(crate) fn checkpoint_folder(
        &self,
        key: &str,
        mutator: impl FnOnce(&mut Value) -> Result<()>,
    ) -> Result<()> {
        let path = self.path_for_key(key);
        let mut data = try_read_json(&path)?
            .filter(|v| valid_folder(v, key))
            .context("The active folder checkpoint is unavailable")?;
        mutator(&mut data)?;
        self.save_folder_snapshot(key, data)
    }
}

fn valid_app(data: &Value) -> bool {
    data["schema_version"].as_u64() == Some(SCHEMA_VERSION)
        && data.get("folder_key").is_none()
        && data.get("last_folder").is_none_or(Value::is_string)
        && (["language", "last_folder", "sort_column"]
            .iter()
            .any(|k| data.get(k).is_some_and(Value::is_string))
            || ["preserve_modified_time", "sort_reverse"]
                .iter()
                .any(|k| data.get(k).is_some_and(Value::is_boolean))
            || ["window_size", "window_position", "window_position_pixels"]
                .iter()
                .any(|k| data.get(k).is_some_and(Value::is_array)))
}

fn valid_folder(data: &Value, key: &str) -> bool {
    data["schema_version"].as_u64() == Some(SCHEMA_VERSION)
        && data["folder_key"].as_str() == Some(key)
        && data.get("records").is_none_or(Value::is_object)
        && data.get("history").is_none_or(Value::is_array)
        && data.get("selected").is_none_or(Value::is_array)
        && data
            .get("active_job")
            .is_none_or(|v| v.is_null() || v.is_object())
        && ["records", "history", "selected", "active_job"]
            .iter()
            .any(|k| data.get(k).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn app_and_folder_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        let folder = temp.path().join("한글😀");
        store
            .save_app(&json!({"preserve_modified_time": false}))
            .unwrap();
        store
            .save_folder(
                &folder,
                &json!({"records": {"x.var": {"changed_ns": 13438878000000000000u64}}}),
            )
            .unwrap();
        assert_eq!(store.load_app()["preserve_modified_time"], false);
        assert_eq!(
            store.load_folder(&folder)["records"]["x.var"]["changed_ns"].as_u64(),
            Some(13438878000000000000)
        );
        assert_eq!(store.load_folder(&temp.path().join("other")), json!({}));
    }
    #[test]
    fn recover_last_valid_previous() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("data.json");
        save_json(&path, &json!({"value": 1})).unwrap();
        save_json(&path, &json!({"value": 2})).unwrap();
        fs::write(&path, b"{broken").unwrap();
        assert_eq!(load_json(&path)["value"], 1);
        save_json(&path, &json!({"value": 3})).unwrap();
        assert_eq!(load_json(&previous(&path))["value"], 1);
    }
    #[test]
    fn invalid_input_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("data.json");
        for value in [
            b"[]".as_slice(),
            b"null",
            b"\xff",
            b"{\"v\":NaN}",
            b"{\"v\":Infinity}",
        ] {
            fs::write(&path, value).unwrap();
            assert_eq!(load_json(&path), json!({}));
        }
        fs::write(&path, "[".repeat(1000)).unwrap();
        assert_eq!(load_json(&path), json!({}));
        assert!(save_json(&path, &json!([])).is_err());
    }
    #[test]
    fn oversized_and_future_state_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        store
            .save_folder(temp.path(), &json!({"records": {}}))
            .unwrap();
        let path = store.folder_path(temp.path()).unwrap();
        let mut data = load_json(&path);
        data["schema_version"] = json!(999);
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        assert_eq!(store.load_folder(temp.path()), json!({}));
        let file = File::create(&path).unwrap();
        file.set_len(MAX_STATE_BYTES + 1).unwrap();
        assert_eq!(store.load_folder(temp.path()), json!({}));
    }
    #[test]
    fn wrong_folder_is_not_applied() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        store
            .save_folder(temp.path(), &json!({"records": {}}))
            .unwrap();
        let path = store.folder_path(temp.path()).unwrap();
        let mut data = load_json(&path);
        data["folder_key"] = json!("wrong");
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        assert_eq!(store.load_folder(temp.path()), json!({}));
    }
    #[test]
    fn isolated_store_never_imports_real_profile() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        assert_eq!(store.load_app(), json!({}));
    }
    #[test]
    fn unsupported_settings_do_not_reopen_a_folder_or_authorize_deletion() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().to_owned());
        for data in [
            json!({"last_folder":"Synthetic", "preserve_modified_time":false}),
            json!({"schema_version":1,"geometry":"1100x700+40+50"}),
            json!({"schema_version":1,"records":{}}),
        ] {
            let bytes = serde_json::to_vec(&data).unwrap();
            fs::write(store.app_path(), &bytes).unwrap();
            assert!(store.try_load_app().is_err());
            assert!(store.delete_local_data().is_err());
            assert_eq!(fs::read(store.app_path()).unwrap(), bytes);
        }
    }
    #[test]
    fn semantically_invalid_current_uses_and_preserves_last_valid_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        let folder = temp.path().join("packages");
        let path = store.folder_path(&folder).unwrap();
        store
            .save_folder(&folder, &json!({"records":{}, "selected":["first.var"]}))
            .unwrap();
        store
            .save_folder(&folder, &json!({"records":{}, "selected":["second.var"]}))
            .unwrap();
        let valid_previous = fs::read(previous(&path)).unwrap();
        let mut damaged = load_json(&path);
        damaged["folder_key"] = json!("unrelated");
        fs::write(&path, serde_json::to_vec(&damaged).unwrap()).unwrap();
        assert_eq!(store.load_folder(&folder)["selected"], json!(["first.var"]));
        store
            .save_folder(&folder, &json!({"records":{}, "selected":["third.var"]}))
            .unwrap();
        store
            .save_folder(&folder, &json!({"records":{}, "selected":["third.var"]}))
            .unwrap();
        assert_eq!(fs::read(previous(&path)).unwrap(), valid_previous);

        store.save_app(&json!({"language":"ko"})).unwrap();
        store.save_app(&json!({"language":"en"})).unwrap();
        let path = store.app_path();
        let valid_previous = fs::read(previous(&path)).unwrap();
        fs::write(&path, br#"{"schema_version":1,"folder_key":"wrong"}"#).unwrap();
        assert_eq!(store.load_app()["language"], "ko");
        store.save_app(&json!({"language":"en"})).unwrap();
        assert_eq!(fs::read(previous(&path)).unwrap(), valid_previous);
    }
    #[test]
    fn future_current_or_previous_is_never_overwritten() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        let folder = temp.path().join("packages");
        for is_app in [false, true] {
            for future_in_previous in [false, true] {
                let path = if is_app {
                    store.app_path()
                } else {
                    store.folder_path(&folder).unwrap()
                };
                let valid = if is_app {
                    json!({"schema_version":1,"language":"ko"})
                } else {
                    json!({"schema_version":1,"folder_key":folder_key(&folder).unwrap(),"history":[]})
                };
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                let supported = serde_json::to_vec(&valid).unwrap();
                let future = br#"{"schema_version":2,"unrecognized":true}"#.to_vec();
                let (current, prior) = if future_in_previous {
                    (&supported, &future)
                } else {
                    (&future, &supported)
                };
                fs::write(&path, current).unwrap();
                fs::write(previous(&path), prior).unwrap();
                assert_eq!(
                    if is_app {
                        store.load_app()
                    } else {
                        store.load_folder(&folder)
                    },
                    valid
                );
                assert!(
                    if is_app {
                        store.save_app(&json!({"language":"en"}))
                    } else {
                        store.save_folder(&folder, &json!({"records":{}}))
                    }
                    .is_err()
                );
                assert_eq!(&fs::read(&path).unwrap(), current);
                assert_eq!(&fs::read(previous(&path)).unwrap(), prior);
            }
        }
    }
}
