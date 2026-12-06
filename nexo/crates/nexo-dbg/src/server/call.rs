//! The caller's side: sending a request, listing sessions and spawning a server.

use super::*;

pub struct Reply {
    pub out: Output,
    pub state: String,
    /// The last stop (its number, event, place and address), and whether this very call produced it.
    pub stop: Option<crate::engine::StopInfo>,
    pub fresh: bool,
    /// The program's path and the file address of the pc, for a fresh stop in the program's own code.
    pub bridge: Option<(String, u64)>,
}

pub(super) struct Entry {
    pub(super) port: u16,
    pub(super) token: String,
}

pub(super) fn read_entry(dir: &Path, id: &str) -> Result<Entry> {
    let text = std::fs::read_to_string(session_file(dir, id))
        .map_err(|_| Error::Fail(format!("no debug session {id:?}: `nexo dbg sessions` lists the live ones")))?;
    let v: Value = serde_json::from_str(&text).map_err(|_| Error::Fail("the session file is damaged".into()))?;
    if let Some(e) = v["error"].as_str() {
        let _ = std::fs::remove_file(session_file(dir, id));
        return fail(e.to_string());
    }
    Ok(Entry { port: v["port"].as_u64().unwrap_or(0) as u16, token: v["token"].as_str().unwrap_or("").to_string() })
}

/// Send one command to a session and wait for its answer (the server holds long commands at most their `--wait`).
pub fn request(dir: &Path, id: &str, words: &[String]) -> Result<Reply> {
    let e = read_entry(dir, id)?;
    let mut s = match TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], e.port)),
        Duration::from_secs(3),
    ) {
        Ok(s) => s,
        Err(_) => {
            let _ = std::fs::remove_file(session_file(dir, id));
            return fail(format!(
                "session {id} is gone (its server ended). If the shell tool runs commands in a sandbox that ends background processes with the command, start and use the session inside one command with `do`"
            ));
        }
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(crate::cmds::MAX_WAIT + 60)));
    let req = json!({"token": e.token, "words": words});
    s.write_all(format!("{req}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line)?;
    let v: Value = serde_json::from_str(&line).map_err(|_| Error::Fail("the session did not answer".into()))?;
    let state = v["state"].as_str().unwrap_or("").to_string();
    if v["ok"].as_bool() == Some(true) {
        let stop = v["stop"].as_object().map(|_| crate::engine::StopInfo {
            n: v["stop"]["n"].as_u64().unwrap_or(0),
            event: v["stop"]["event"].as_str().unwrap_or("").to_string(),
            place: v["stop"]["place"].as_str().unwrap_or("").to_string(),
            addr: v["stop"]["addr"].as_u64().unwrap_or(0),
        });
        let bridge = match (v["bridge"][0].as_str(), v["bridge"][1].as_u64()) {
            (Some(exe), Some(addr)) => Some((exe.to_string(), addr)),
            _ => None,
        };
        Ok(Reply { out: out_from_json(&v["out"]), state, stop, fresh: v["fresh"].as_bool() == Some(true), bridge })
    } else {
        let msg = v["error"].as_str().unwrap_or("failed").to_string();
        Err(if v["code"].as_i64() == Some(2) { Error::Usage(msg) } else { Error::Fail(msg) })
    }
}

/// Live sessions: id, program, pid.
pub fn sessions(dir: &Path) -> Vec<(String, String, u64)> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return v };
    for e in rd.flatten() {
        let p = e.path();
        let (Some("json"), Some(id)) = (p.extension().and_then(|x| x.to_str()), p.file_stem().and_then(|x| x.to_str()))
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let Ok(j) = serde_json::from_str::<Value>(&text) else { continue };
        if j["port"].is_null() {
            continue;
        }
        // a server that is gone (its nexo ended) left its file behind: it is no session
        if j["server"].as_u64().is_some_and(|s| !alive(s as u32)) {
            let _ = std::fs::remove_file(&p);
            continue;
        }
        v.push((id.to_string(), j["exe"].as_str().unwrap_or("").to_string(), j["pid"].as_u64().unwrap_or(0)));
    }
    v.sort();
    v
}

/// The launch environment as one line of hex per `K=V`, for the pipe to the server (hex keeps newlines and
/// any byte of a value intact).
pub fn encode_env(env: &[(String, String)]) -> String {
    let mut s = String::new();
    for (k, v) in env {
        for b in format!("{k}={v}").bytes() {
            s.push_str(&format!("{b:02x}"));
        }
        s.push('\n');
    }
    s
}

/// The inverse of [`encode_env`]; a line that is not hex or has no `=` is an error naming its number.
pub fn decode_env(text: &str) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.is_empty()) {
        let bad = || Error::Usage(format!("environment line {} from the starter is not NAME=VALUE in hex", n + 1));
        if line.len() % 2 != 0 {
            return Err(bad());
        }
        let bytes: Option<Vec<u8>> = (0..line.len())
            .step_by(2)
            .map(|i| line.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()))
            .collect();
        let s = String::from_utf8(bytes.ok_or_else(bad)?).map_err(|_| bad())?;
        let (k, v) = s.split_once('=').ok_or_else(bad)?;
        out.push((k.to_string(), v.to_string()));
    }
    Ok(out)
}

/// Start a server for a new session by running `exe dbg __serve ...`; returns the id once the program is
/// loaded (or the server's own reason for failing).
pub fn spawn(nexo: &Path, dir: &Path, kind: &Kind) -> Result<String> {
    let id = new_id();
    std::fs::create_dir_all(dir)?;
    let mut env_text: Option<String> = None;
    let mut cmd = std::process::Command::new(nexo);
    cmd.arg("dbg").arg("__serve").arg("--id").arg(&id).arg("--dir").arg(dir);
    if let Some(o) = owner_of(dir) {
        cmd.arg("--owner").arg(o.to_string());
    }
    match kind {
        Kind::Run { exe, args } => {
            cmd.arg("--run").arg(exe);
            for a in args {
                cmd.arg("--arg").arg(a);
            }
        }
        Kind::RunWith { exe, args, opts } => {
            cmd.arg("--run").arg(exe);
            for a in args {
                cmd.arg("--arg").arg(a);
            }
            if !opts.env.is_empty() {
                // The values go down a pipe, never the command line: a command line is readable by every local user.
                cmd.arg("--env-stdin").arg("on");
                env_text = Some(encode_env(&opts.env));
            }
            for k in &opts.unset {
                cmd.arg("--unset").arg(k);
            }
            if let Some(d) = &opts.cwd {
                cmd.arg("--cwd").arg(d);
            }
            if opts.aslr {
                cmd.arg("--aslr").arg("on");
            }
            if let Some(a) = &opts.argv0 {
                cmd.arg("--argv0").arg(a);
            }
        }
        Kind::Attach(pid) => {
            cmd.arg("--attach").arg(pid.to_string());
        }
        Kind::Core { file, exe } => {
            cmd.arg("--core").arg(file);
            if let Some(e) = exe {
                cmd.arg("--exe").arg(e);
            }
        }
        Kind::Remote { addr, exe } => {
            cmd.arg("--remote").arg(addr);
            if let Some(e) = exe {
                cmd.arg("--exe").arg(e);
            }
        }
    }
    cmd.stdin(if env_text.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() })
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe; the server must outlive the command that started it and
        // must not die with that command's process group.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn().map_err(|e| Error::Fail(format!("cannot start the debug server: {e}")))?;
    if let (Some(text), Some(mut pipe)) = (env_text, child.stdin.take()) {
        use std::io::Write;
        // Closing the pipe (the drop) is what tells the server the list is complete.
        pipe.write_all(text.as_bytes())
            .map_err(|e| Error::Fail(format!("cannot hand the environment to the debug server: {e}")))?;
    }
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        if session_file(dir, &id).exists() {
            return match read_entry(dir, &id) {
                Ok(_) => Ok(id),
                Err(e) => Err(e),
            };
        }
        if let Ok(Some(st)) = child.try_wait() {
            if session_file(dir, &id).exists() {
                continue;
            }
            return fail(format!("the debug server ended at once ({st}) without a word"));
        }
        if Instant::now() > deadline {
            return fail("the debug server did not come up in 40 seconds");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Start a server for a new session on a thread of this process; returns the id once the program is
/// loaded (or the server's own reason for failing). The program ends with the process (it is killed when
/// nexo exits, by the kernel if need be), so nothing outlives the run.
pub fn spawn_thread(dir: &Path, kind: &Kind) -> Result<String> {
    let id = new_id();
    std::fs::create_dir_all(dir)?;
    let start = Start { id: id.clone(), dir: dir.to_path_buf(), kind: kind.clone(), owner: None, idle: IDLE };
    let handle = std::thread::Builder::new()
        .name(format!("dbg-{id}"))
        .spawn(move || serve(&start))
        .map_err(|e| Error::Fail(format!("cannot start the debug server: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        if session_file(dir, &id).exists() {
            return read_entry(dir, &id).map(|_| id);
        }
        if handle.is_finished() {
            if session_file(dir, &id).exists() {
                continue;
            }
            return fail("the debug server ended at once without a word");
        }
        if Instant::now() > deadline {
            return fail("the debug server did not come up in 40 seconds");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
