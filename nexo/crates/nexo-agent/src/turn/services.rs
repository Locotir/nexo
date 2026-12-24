//! Part of the agent loop; see the parent module.
//!
//! Servers in a run nobody watches (`nexo -p`). A server started as a background job never ends, and such a run waits for
//! the end of its jobs. One that is found is marked held ([`Jobs::hold`]): nothing waits for it, and it ends with the
//! session as every job does.

use std::collections::HashMap;

use super::runtime::Runtime;
use super::*;

/// How long a server has to print nothing before it is no longer waited for: something may still use it.
const QUIET: Duration = Duration::from_secs(10 * 60);

pub(super) struct Services {
    /// [`QUIET`], or what `NEXO_SERVER_QUIET_SECS` says; 0 there waits for servers too.
    quiet: Duration,
    /// The lines each job had when it last printed, and when that was, or when it was last looked at.
    printed: HashMap<u32, (usize, tokio::time::Instant)>,
    /// The look under way, on a thread of its own: it reads every process of the system.
    looking: Option<tokio::task::JoinHandle<Vec<u32>>>,
}

impl Default for Services {
    fn default() -> Services {
        let said = std::env::var("NEXO_SERVER_QUIET_SECS").ok().and_then(|v| v.trim().parse().ok());
        let quiet = match said {
            None => QUIET,
            Some(0) => Duration::MAX,
            Some(secs) => Duration::from_secs(secs),
        };
        Services { quiet, printed: HashMap::new(), looking: None }
    }
}

#[cfg(unix)]
use nexo_tools::bash::services::serves;

/// The ports of a process are not looked up here: every job is waited for.
#[cfg(not(unix))]
fn serves(_pgid: u32) -> bool {
    false
}

/// One look at the jobs the run waits for. It never waits itself: what a look found is taken at a later tick.
pub(super) async fn look(rt: &mut Runtime) {
    if !rt.headless || rt.turn.is_some() {
        return;
    }
    if let Some(l) = rt.services.looking.take_if(|l| l.is_finished()) {
        let found = l.await.unwrap_or_default();
        for id in &found {
            rt.jobs.hold(*id);
        }
        if !found.is_empty() {
            // a run that only waited for them ends on this list
            emit(&rt.events, AgentEvent::Jobs { jobs: rt.jobs.list() });
        }
    }
    let now = tokio::time::Instant::now();
    let groups = rt.jobs.groups();
    rt.services.printed.retain(|id, _| groups.iter().any(|g| g.0 == *id));
    let mut quiet = Vec::new();
    for (id, pgid, lines) in groups {
        let seen = rt.services.printed.entry(id).or_insert((lines, now));
        if seen.0 != lines {
            *seen = (lines, now);
        } else if rt.services.looking.is_none() && now.duration_since(seen.1) >= rt.services.quiet {
            // once in that time, whatever is found: a look reads every process of the system
            seen.1 = now;
            quiet.push((id, pgid));
        }
    }
    if !quiet.is_empty() {
        let serving = move || quiet.into_iter().filter(|(_, pgid)| serves(*pgid)).map(|(id, _)| id).collect();
        rt.services.looking = Some(tokio::task::spawn_blocking(serving));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use nexo_core::jobs::JobKind;

    /// A process group called `name` that serves a port: it inherits the listening socket as its standard input.
    fn sleeper(name: &str, socket: Option<&std::net::TcpListener>) -> std::process::Child {
        use std::os::fd::AsFd;
        use std::os::unix::process::CommandExt;
        let stdin = match socket {
            Some(s) => s.as_fd().try_clone_to_owned().unwrap().into(),
            None => std::process::Stdio::null(),
        };
        std::process::Command::new("sleep").arg0(name).arg("60").stdin(stdin).process_group(0).spawn().unwrap()
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn only_a_quiet_server_is_no_longer_waited_for() {
        let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let mut rt = context_record_tests::runtime_in(d.path()).await;
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (known, serving) = ("uvicorn", Some(&socket));
        let mut children =
            [sleeper(known, serving), sleeper(known, serving), sleeper(known, None), sleeper("sleep", serving)];
        let jobs = ["a quiet server", "one that prints", "one with no port", "work with a port"]
            .map(|l| rt.jobs.start(JobKind::Shell, l));
        for (j, c) in jobs.iter().zip(&children) {
            j.set_group(c.id());
        }
        let held = |rt: &Runtime| rt.jobs.list().iter().map(|j| j.held).collect::<Vec<_>>();
        for (headless, wants) in [(false, [false; 4]), (true, [true, false, false, false])] {
            rt.headless = headless;
            rt.services.quiet = QUIET;
            look(&mut rt).await;
            assert_eq!(held(&rt), [false; 4], "nothing was quiet for long yet");
            rt.services.quiet = Duration::ZERO;
            for _ in 0..200 {
                jobs[1].line("GET /");
                look(&mut rt).await;
                if held(&rt) == wants {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(held(&rt), wants, "headless: {headless}");
        }
        assert_eq!(rt.jobs.awaited(), 3);
        assert!(rt.jobs.list()[0].status.running(), "it runs until the session ends");
        // what is no server is not looked at again before the time has passed once more
        while rt.services.looking.as_ref().is_some_and(|l| !l.is_finished()) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let before = tokio::time::Instant::now();
        look(&mut rt).await;
        assert!(rt.services.printed.len() == 3 && rt.services.printed.values().all(|p| p.1 >= before));
        for c in &mut children {
            c.kill().unwrap();
            c.wait().unwrap();
        }
    }
}
