//! What runs in the process group of a command, and whether it listens on a TCP port: what tells a server, which
//! never ends, from work that does.

/// Whether the group `pgid` is a server nexo knows, listens on a TCP port and runs nothing else. Any other program may
/// open a port for work that ends, and what it finds must not be lost.
pub fn serves(pgid: u32) -> bool {
    #[cfg(target_os = "linux")]
    let procs = from_proc(pgid);
    #[cfg(not(target_os = "linux"))]
    let procs = from_lsof(pgid);
    only_a_server(&procs)
}

#[derive(Debug)]
struct Proc {
    pid: u32,
    parent: u32,
    words: Vec<String>,
    ports: Vec<u16>,
}

/// Servers by the name of their program, each with the word that makes it one where it does other work too.
const SERVERS: &[(&str, &str)] = &[
    ("astro", "dev"),
    ("astro", "preview"),
    ("caddy", "run"),
    ("daphne", ""),
    ("flask", "run"),
    ("gunicorn", ""),
    ("http-server", ""),
    ("http.server", ""),
    ("hugo", "server"),
    ("hypercorn", ""),
    ("jekyll", "serve"),
    ("live-server", ""),
    ("llama-server", ""),
    ("manage.py", "runserver"),
    ("mkdocs", "serve"),
    ("mongod", ""),
    ("mysqld", ""),
    ("next", "dev"),
    ("next", "start"),
    ("ng", "serve"),
    ("nginx", ""),
    ("nuxt", "dev"),
    ("ollama", "serve"),
    ("php", "-S"),
    ("postgres", ""),
    ("puma", ""),
    ("rails", "server"),
    ("redis-server", ""),
    ("serve", ""),
    ("tensorboard", ""),
    ("uvicorn", ""),
    ("vite", ""),
    ("webpack", "serve"),
    ("webpack-dev-server", ""),
];
/// What starts a server and only waits for it.
const STARTERS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ksh", "fish", "make", "gmake", "npm", "npx", "pnpm", "yarn", "bun", "bunx", "uv",
    "uvx", "poetry", "pipenv", "bundle",
];
/// What a server is piped into.
const FILTERS: &[&str] = &["cat", "head", "tail", "tee"];

fn only_a_server(procs: &[Proc]) -> bool {
    let known: Vec<&Proc> = procs.iter().filter(|p| is_server(&p.words)).collect();
    let part_of_it = |p: &Proc| {
        let program = program(&p.words);
        let starts = STARTERS.contains(&program);
        FILTERS.contains(&program) || known.iter().any(|s| under(p, s.pid, procs) || (starts && under(s, p.pid, procs)))
    };
    !known.is_empty() && procs.iter().any(|p| !p.ports.is_empty()) && procs.iter().all(part_of_it)
}

/// Whether `p` is the process `pid` or runs below it.
fn under(p: &Proc, pid: u32, procs: &[Proc]) -> bool {
    let mut at = Some(p);
    // as many steps as there are processes: a list read while they change could hold a circle
    for _ in 0..procs.len() {
        let Some(q) = at else { return false };
        if q.pid == pid {
            return true;
        }
        at = procs.iter().find(|r| r.pid == q.parent);
    }
    false
}

/// The name of a program's file, as called or as it titles itself (`nginx: master process`).
fn file(word: &str) -> &str {
    let file = word.rsplit('/').next().unwrap_or(word).trim_end_matches(':');
    [".js", ".mjs", ".cjs"].iter().find_map(|e| file.strip_suffix(e)).unwrap_or(file)
}

/// The words of a command. npm and others write all of theirs as one.
fn split(words: &[String]) -> Vec<&str> {
    match words {
        [one] => one.split(' ').collect(),
        _ => words.iter().map(String::as_str).collect(),
    }
}

fn program(words: &[String]) -> &str {
    words.first().map_or("", |w| file(w.split(' ').next().unwrap_or(w)))
}

fn is_server(words: &[String]) -> bool {
    let words = split(words);
    let mut rest = words.iter().copied();
    let mut program = rest.next().map_or("", file);
    // `python3 -m http.server`, `node /w/node_modules/.bin/vite`
    // the Python of a macOS framework runs as `.../MacOS/Python`
    if program.to_ascii_lowercase().starts_with("python") || matches!(program, "node" | "ruby") {
        // what follows `-c` or `-e` is code, not the name of a program
        program = rest.find(|w| !w.starts_with('-') || matches!(*w, "-c" | "-e")).map_or("", file);
    }
    SERVERS.iter().any(|(p, word)| *p == program && (word.is_empty() || words.contains(word)))
}

#[cfg(target_os = "linux")]
fn from_proc(pgid: u32) -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
    let mut procs: Vec<Proc> = dir
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // the name before the last `)` may hold anything; then: state, parent, group
            let mut rest = stat.rsplit_once(')')?.1.split_whitespace();
            // ended, and nobody asked how (a container may have no process that does)
            if rest.next()? == "Z" {
                return None;
            }
            let parent = rest.next()?.parse().ok()?;
            if rest.next()?.parse::<u32>().ok()? != pgid {
                return None;
            }
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let words = line.split(|b| *b == 0).filter(|w| !w.is_empty());
            let words = words.map(|w| String::from_utf8_lossy(w).into_owned()).collect();
            Some(Proc { pid, parent, words, ports: Vec::new() })
        })
        .collect();
    if procs.is_empty() {
        return procs;
    }
    let sockets: std::collections::HashMap<String, u16> = ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .flat_map(|t| t.lines().skip(1).filter_map(listener).collect::<Vec<_>>())
        .collect();
    for p in &mut procs {
        let Ok(fds) = std::fs::read_dir(format!("/proc/{}/fd", p.pid)) else { continue };
        p.ports = fds
            .flatten()
            .filter_map(|f| std::fs::read_link(f.path()).ok())
            .filter_map(|l| sockets.get(l.to_str()?).copied())
            .collect();
    }
    procs
}

/// A listening socket of a `/proc/net/tcp` line, as its link in `/proc/PID/fd` reads, and its port.
#[cfg(target_os = "linux")]
fn listener(line: &str) -> Option<(String, u16)> {
    let cols: Vec<&str> = line.split_whitespace().collect();
    if *cols.get(3)? != "0A" {
        return None;
    }
    let port = u16::from_str_radix(cols[1].rsplit_once(':')?.1, 16).ok()?;
    Some((format!("socket:[{}]", cols.get(9)?), port))
}

/// The longest `ps` or `lsof` may take: `lsof` can hang on a network folder that does not answer.
#[cfg(any(test, not(target_os = "linux")))]
const LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What `cmd` prints; nothing when it does not start or is not over within `limit`, and then it is ended.
#[cfg(any(test, not(target_os = "linux")))]
fn said(cmd: &mut std::process::Command, limit: std::time::Duration) -> String {
    use std::io::Read;
    use std::process::Stdio;
    let cmd = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else { return String::new() };
    let mut out = child.stdout.take().expect("piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = out.read_to_end(&mut text);
        let _ = tx.send(text);
    });
    let text = rx.recv_timeout(limit).unwrap_or_default();
    // over by now, unless it hangs
    let _ = child.kill();
    let _ = child.wait();
    String::from_utf8_lossy(&text).into_owned()
}

/// Where there is no `/proc` (macOS): `ps` for the group, `lsof` for the ports.
#[cfg(any(test, not(target_os = "linux")))]
fn from_lsof(pgid: u32) -> Vec<Proc> {
    let run = |program: &str, args: &[&str]| said(std::process::Command::new(program).args(args), LIMIT);
    let mut procs: Vec<Proc> = run("ps", &["-axo", "pid=,ppid=,pgid=,command="])
        .lines()
        .filter_map(|l| {
            let mut cols = l.split_whitespace();
            let (pid, parent) = (cols.next()?.parse().ok()?, cols.next()?.parse().ok()?);
            (cols.next()?.parse::<u32>().ok()? == pgid).then(|| Proc {
                pid,
                parent,
                words: cols.map(String::from).collect(),
                ports: Vec::new(),
            })
        })
        .collect();
    if procs.is_empty() {
        return procs;
    }
    let mut pid = 0;
    // `p<pid>`, then `n<address>:<port>` for each socket of that process
    for l in run("lsof", &["-nP", "-a", "-g", &pgid.to_string(), "-iTCP", "-sTCP:LISTEN", "-Fpn"]).lines() {
        if let Some(p) = l.strip_prefix('p') {
            pid = p.parse().unwrap_or(0);
        } else if let Some(port) = l.strip_prefix('n').and_then(|n| n.rsplit_once(':')?.1.parse().ok()) {
            if let Some(p) = procs.iter_mut().find(|p| p.pid == pid) {
                p.ports.push(port);
            }
        }
    }
    procs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: u32, line: &str, ports: &[u16]) -> Proc {
        Proc { pid, parent, words: line.split(' ').map(String::from).collect(), ports: ports.to_vec() }
    }

    #[test]
    fn only_a_known_server_that_runs_alone_is_one() {
        let one = |line: &str| only_a_server(&[proc(7, 1, line, &[8080])]);
        for server in [
            "/usr/bin/python3 -u -m http.server 8080",
            "/opt/homebrew/Python.framework/Versions/3.14/Resources/Python.app/Contents/MacOS/Python -m http.server",
            "python3 manage.py runserver",
            "uvicorn app:api",
            "node /w/node_modules/.bin/vite --port 3000",
            "node /w/node_modules/vite/bin/vite.js",
            "node /w/node_modules/.bin/next dev",
            "php -S 127.0.0.1:8000",
            "ruby bin/rails server -e test",
            "nginx: master process nginx",
        ] {
            assert!(one(server), "{server}");
        }
        // each may open a port and end by itself, some with a result
        for other in [
            "python3 e2e.py",
            "python3 -c http.server",
            "node -e vite",
            "python3 manage.py test",
            "node --inspect work.js",
            "node server.js",
            "node /w/node_modules/.bin/vitest run",
            "ssh -N -L 8080:db:5432 host",
            "python3 /usr/bin/jupyter nbconvert --execute a.ipynb",
            "target/debug/api",
            "cargo test",
            "npm exec cypress run",
        ] {
            assert!(!one(other), "{other}");
        }
        assert!(!only_a_server(&[proc(7, 1, "uvicorn app:api", &[])]), "it does not listen");
        assert!(!only_a_server(&[]));
    }

    #[test]
    fn a_server_with_anything_else_in_its_group_is_waited_for() {
        // `npm run dev 2>&1 | tail -40`, npm with its command as one word
        let mut npm = proc(6, 5, "npm", &[]);
        npm.words = vec!["npm run dev".into()];
        let dev = || {
            vec![
                proc(5, 1, "bash -c x", &[]),
                proc(7, 6, "sh -c vite", &[]),
                proc(8, 7, "node /w/node_modules/.bin/vite", &[5173]),
                proc(9, 8, "/w/node_modules/esbuild/bin/esbuild --service", &[]),
                proc(10, 5, "tail -40", &[]),
            ]
        };
        let group =
            |more: Vec<Proc>| dev().into_iter().chain([proc(6, 5, "npm run dev", &[])]).chain(more).collect::<Vec<_>>();
        let titled: Vec<Proc> = dev().into_iter().chain([npm]).collect();
        assert!(only_a_server(&titled) && only_a_server(&group(vec![])));
        // a test beside the server it needs, one nobody listed, and a starter that does work of its own
        for beside in ["node /w/node_modules/.bin/cypress run", "./check-pages", "npm install"] {
            assert!(!only_a_server(&group(vec![proc(11, 5, beside, &[])])), "{beside}");
        }
        // the program that started the server is the work
        let e2e = [proc(5, 1, "python3 e2e.py", &[]), proc(6, 5, "python3 -m http.server", &[8000])];
        assert!(!only_a_server(&e2e));
        // the workers of a server share its port
        assert!(only_a_server(&[proc(9, 8, "gunicorn app", &[8000]), proc(8, 1, "gunicorn app", &[8000])]));
    }

    /// A process that listens, in a group of its own, and one that does not.
    #[test]
    fn the_port_of_a_process_group_is_found() {
        use std::os::fd::AsFd;
        use std::os::unix::process::CommandExt;
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let start = |stdin: std::process::Stdio| {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg0("uvicorn").arg("30").stdin(stdin).process_group(0).spawn().unwrap()
        };
        // the listening socket is its standard input
        let mut server = start(socket.as_fd().try_clone_to_owned().unwrap().into());
        let mut idle = start(std::process::Stdio::null());
        let got = (serves(server.id()), serves(idle.id()));
        let lsof = std::process::Command::new("lsof").arg("-v").output().is_ok();
        let other = lsof.then(|| from_lsof(server.id()).into_iter().flat_map(|p| p.ports).collect::<Vec<_>>());
        for c in [&mut server, &mut idle] {
            c.kill().unwrap();
            c.wait().unwrap();
        }
        assert_eq!(got, (true, false));
        if let Some(other) = other {
            assert_eq!(other, [port], "through ps and lsof");
        }
    }

    #[test]
    fn a_program_that_hangs_is_ended_at_the_limit() {
        let t = std::time::Instant::now();
        let limit = std::time::Duration::from_millis(200);
        assert_eq!(said(std::process::Command::new("sleep").arg("30"), limit), "");
        assert!(t.elapsed().as_secs() < 10);
        assert_eq!(said(std::process::Command::new("echo").arg("ok"), LIMIT), "ok\n");
    }
}
