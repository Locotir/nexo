//! The program under test must live between two calls of an agent, so one small server per session owns
//! it (every system call on the program comes from the server's one thread). A call is one JSON line to
//! `127.0.0.1:<port>` with a token, and one JSON line back. The server ends the program when the
//! session's owner is gone, when its state file is removed, or after 30 idle minutes.

use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nexo_bin::{Image, Output, Row};
use serde_json::{json, Value};

use crate::engine::{rows, Session, State};
use crate::platform::{self, LaunchOpts};
use crate::{fail, Error, Result};

mod state;
pub use state::*;
mod session;
pub use session::*;
mod serve;
pub use serve::*;
mod call;
pub use call::*;

/// A session with no call for this long ends (the program is killed, or let go if it was attached).
pub const IDLE: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone)]
pub enum Kind {
    Run {
        exe: PathBuf,
        args: Vec<String>,
    },
    /// A program started with its own environment, working folder, address randomisation or `argv[0]`.
    RunWith {
        exe: PathBuf,
        args: Vec<String>,
        opts: LaunchOpts,
    },
    Attach(u32),
    /// A core file, and the program's file when the dump's own record of it is not the one to use.
    Core {
        file: PathBuf,
        exe: Option<PathBuf>,
    },
    /// A GDB remote stub at `host:port`, and the program's file here when the stub's own path is not one to open.
    Remote {
        addr: String,
        exe: Option<PathBuf>,
    },
}

impl Kind {
    /// The program a `run` starts, its arguments and how it is started (`None` for the other kinds).
    pub fn program(&self) -> Option<(&Path, &[String], LaunchOpts)> {
        match self {
            Kind::Run { exe, args } => Some((exe, args, LaunchOpts::default())),
            Kind::RunWith { exe, args, opts } => Some((exe, args, opts.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Start {
    pub id: String,
    pub dir: PathBuf,
    pub kind: Kind,
    /// The process whose end ends the session.
    pub owner: Option<u32>,
    pub idle: Duration,
}
