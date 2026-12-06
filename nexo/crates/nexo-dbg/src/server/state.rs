//! The session state files on disk, ids, and the JSON form of an output.

use super::*;

/// Where session files live. Inside nexo's scratch folder (`$NEXO_TMP`, removed with the session) when there
/// is one, so the debugger goes away with the conversation that started it.
pub fn state_dir() -> PathBuf {
    if let Some(t) = std::env::var_os("NEXO_TMP").filter(|t| !t.is_empty()) {
        return PathBuf::from(t).join("dbg");
    }
    if let Some(r) = std::env::var_os("XDG_RUNTIME_DIR").filter(|t| !t.is_empty()) {
        return PathBuf::from(r).join("nexo-dbg");
    }
    std::env::temp_dir().join("nexo-dbg")
}

/// The pid in a `nexo-tmp-<digits>-<rest>` folder name, which is the nexo that owns the folder.
pub fn owner_of(dir: &Path) -> Option<u32> {
    let name = dir.parent()?.file_name()?.to_str()?;
    name.strip_prefix("nexo-tmp-")?.split_once('-')?.0.parse().ok()
}

pub(super) fn random_hex() -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.write_u32(std::process::id());
    format!("{:016x}", h.finish())
}

pub fn new_id() -> String {
    random_hex()[..6].to_string()
}

pub(crate) fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only asks whether the process exists.
        let r = unsafe { libc::kill(pid as i32, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

pub(super) fn session_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

pub(super) fn write_state(dir: &Path, id: &str, v: &Value) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let tmp = dir.join(format!("{id}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(v).unwrap_or_default())?;
    std::fs::rename(&tmp, session_file(dir, id))?;
    Ok(())
}

pub fn out_to_json(o: &Output) -> Value {
    json!({
        "op": o.op,
        "meta": o.meta,
        "tail": o.tail,
        "rows": o.rows.iter().map(|r| json!({"k": r.key, "t": r.text, "j": r.json})).collect::<Vec<_>>(),
    })
}

pub fn out_from_json(v: &Value) -> Output {
    let op: &'static str = match v["op"].as_str().unwrap_or("") {
        "stop" => "stop",
        "mem" => "mem",
        "running" => "running",
        "exit" => "exit",
        _ => "dbg",
    };
    Output {
        op,
        meta: v["meta"].clone(),
        tail: v["tail"].as_u64().unwrap_or(0) as usize,
        command: String::new(),
        rows: v["rows"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|r| Row {
                        key: r["k"].as_u64().unwrap_or(0),
                        text: r["t"].as_str().unwrap_or("").to_string(),
                        json: (!r["j"].is_null()).then(|| r["j"].clone()),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}
