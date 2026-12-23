//! Dictation (`/voice`): a recorder of the system takes the microphone, and whisper.cpp (or a command of the
//! person's own) turns the recording into text. All of it on this computer.
//!
//! One worker thread does the work; the interface only sets a flag and reads what the worker says, so drawing
//! and typing never wait. The recorder writes raw samples to a pipe and the worker writes the file: a recorder
//! whose nexo is gone ends at its next write, and the microphone is never left open.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use nexo_core::config::VoiceConfig;
use nexo_core::shell::find_program_in;

use crate::app::kill_tree;

/// 16-bit mono samples a second: what whisper.cpp reads.
const RATE: u32 = 16_000;
/// How often the worker looks at the flag and at its child.
const POLL: Duration = Duration::from_millis(20);
/// What a recorder asked to stop may take to hand over its last samples.
const GRACE: Duration = Duration::from_secs(1);
/// The longest a transcription may run.
const WRITE_WAIT: Duration = Duration::from_secs(30 * 60);
/// A recording file older than this was left by a nexo that was killed: none in use gets this old.
const STALE: Duration = Duration::from_secs(60 * 60);
/// The loudest sample (of 32768) of a microphone that is muted. Whisper invents words from silence.
const MUTED: u16 = 32;
/// The variable that names the recording to a command of the person's own.
pub const FILE_VAR: &str = "NEXO_VOICE_FILE";

/// A recorder and the arguments that make it write raw 16 kHz mono samples to its output until it is stopped.
struct Recorder {
    program: &'static str,
    args: &'static [&'static str],
}

/// The recorders of this system, in the order tried: the next one when a program is missing or cannot record.
#[cfg(all(unix, not(target_os = "macos")))]
const RECORDERS: &[Recorder] = &[
    Recorder { program: "pw-record", args: &["--raw", "--rate", "16000", "--channels", "1", "--format", "s16", "-"] },
    Recorder { program: "arecord", args: &["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"] },
    Recorder {
        program: "sox",
        args: &["-q", "-d", "-t", "raw", "-r", "16000", "-c", "1", "-b", "16", "-e", "signed-integer", "-L", "-"],
    },
    Recorder {
        program: "ffmpeg",
        args: &[
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "pulse",
            "-i",
            "default",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-f",
            "s16le",
            "-",
        ],
    },
    Recorder {
        program: "ffmpeg",
        args: &[
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "alsa",
            "-i",
            "default",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-f",
            "s16le",
            "-",
        ],
    },
];
#[cfg(target_os = "macos")]
const RECORDERS: &[Recorder] = &[
    Recorder {
        program: "sox",
        args: &["-q", "-d", "-t", "raw", "-r", "16000", "-c", "1", "-b", "16", "-e", "signed-integer", "-L", "-"],
    },
    Recorder {
        program: "ffmpeg",
        args: &[
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "avfoundation",
            "-i",
            ":default",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-f",
            "s16le",
            "-",
        ],
    },
];
// ffmpeg is left out on Windows: DirectShow has no default microphone, only names
#[cfg(windows)]
const RECORDERS: &[Recorder] = &[Recorder {
    program: "sox",
    args: &[
        "-q",
        "-t",
        "waveaudio",
        "default",
        "-t",
        "raw",
        "-r",
        "16000",
        "-c",
        "1",
        "-b",
        "16",
        "-e",
        "signed-integer",
        "-L",
        "-",
    ],
}];

const GET_RECORDER: &str = if cfg!(target_os = "macos") {
    "run `brew install sox`"
} else if cfg!(windows) {
    "run `winget install ChrisBagwell.SoX` and add its folder to PATH"
} else {
    "install `alsa-utils` (arecord), `sox` or `ffmpeg`"
};

const GET_WHISPER: &str = if cfg!(target_os = "macos") {
    "run `brew install whisper.cpp`"
} else if cfg!(windows) {
    "get whisper.cpp from github.com/ggml-org/whisper.cpp/releases and add its folder to PATH"
} else {
    "install whisper.cpp (package `whisper-cpp` or `whisper.cpp`)"
};

/// What `/voice` works with.
#[derive(Debug, Clone)]
pub struct Setup {
    pub config: VoiceConfig,
    /// Where the programs are looked for: PATH.
    pub path: OsString,
    /// Where the recording is kept while it is needed: the temporary folder.
    pub dir: PathBuf,
    /// How long a recorder may give no sound before the next one is tried.
    pub open_wait: Duration,
    /// The longest recording; there it stops and is written.
    pub longest: Duration,
}

impl Setup {
    pub fn new(config: VoiceConfig) -> Setup {
        Setup {
            config,
            path: std::env::var_os("PATH").unwrap_or_default(),
            dir: std::env::temp_dir(),
            open_wait: Duration::from_secs(5),
            longest: Duration::from_secs(10 * 60),
        }
    }

    /// Everything a recording needs, or one message with all that is missing: known before the microphone opens.
    fn ready(&self) -> Result<Ready, String> {
        let mut needs = Vec::new();
        let set = |v: &Option<String>| v.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(String::from);
        let writer = if let Some(command) = set(&self.config.command) {
            Some(Writer::Own(command))
        } else {
            let program = find_program_in(&self.path, "whisper-cli");
            if program.is_none() {
                needs.push(format!("whisper-cli: {GET_WHISPER}"));
            }
            let model = set(&self.config.model).map(|m| nexo_core::team::expand_home(&m));
            let config = nexo_core::shell::slashed(&nexo_core::paths::user_config_file());
            match &model {
                None => needs.push(format!(
                    "a speech model: download ggml-small-q5_1.bin from huggingface.co/ggerganov/whisper.cpp, set \
                     `model = \"/path/to/it\"` under [voice] in {config} and start nexo again"
                )),
                Some(m) if !m.is_file() => needs.push(format!(
                    "its speech model: there is no file {}; correct `model` under [voice] in {config}",
                    nexo_core::shell::slashed(m)
                )),
                Some(_) => {}
            }
            program.zip(model).map(|(program, model)| Writer::Whisper { program, model })
        };
        let recorders: Vec<_> =
            RECORDERS.iter().filter_map(|r| Some((r, find_program_in(&self.path, r.program)?))).collect();
        if recorders.is_empty() {
            needs.push(format!("a recorder: {GET_RECORDER}"));
        }
        match (writer, needs.as_slice()) {
            (Some(writer), []) => Ok(Ready { recorders, writer }),
            (_, [one]) => Err(format!("/voice needs {one}")),
            _ => Err(format!("/voice needs:\n- {}", needs.join("\n- "))),
        }
    }
}

struct Ready {
    recorders: Vec<(&'static Recorder, PathBuf)>,
    writer: Writer,
}

/// What turns the recording into text.
enum Writer {
    Own(String),
    Whisper { program: PathBuf, model: PathBuf },
}

impl Writer {
    fn name(&self) -> &'static str {
        match self {
            Writer::Own(_) => "the [voice] command",
            Writer::Whisper { .. } => "whisper-cli",
        }
    }

    fn command(&self, file: &Path) -> Command {
        match self {
            Writer::Own(line) => {
                let mut c = crate::status_cmd::shell(line);
                c.env(FILE_VAR, file);
                c
            }
            Writer::Whisper { program, model } => {
                let mut c = Command::new(program);
                c.arg("-m").arg(model).args(["-l", "auto", "-nt", "-np", "-f"]).arg(file);
                c
            }
        }
    }
}

/// Where a dictation is, as the status bar says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The recorder runs and no sound has come yet.
    Opening,
    Recording,
    Writing,
}

/// What the worker tells the interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// The first sound came.
    Recording,
    /// The recording ended by itself: its limit, or the recorder stopped.
    Writing,
    /// The text (empty when nothing was understood), or what went wrong. Nothing comes after it.
    Done(Result<String, String>),
}

const GO: u8 = 0;
const STOP: u8 = 1;
const DISCARD: u8 = 2;

/// A dictation under way. Dropping it discards it.
pub struct Voice {
    pub stage: Stage,
    /// When this stage began.
    pub since: Instant,
    said: tokio::sync::mpsc::UnboundedReceiver<Said>,
    flag: Arc<AtomicU8>,
    /// The second the status bar shows.
    shown: u64,
    file: PathBuf,
    worker: std::thread::JoinHandle<()>,
}

impl Voice {
    pub fn start(setup: &Setup, now: Instant) -> Voice {
        let (tx, said) = tokio::sync::mpsc::unbounded_channel();
        let flag = Arc::new(AtomicU8::new(GO));
        let file = setup.dir.join(format!("nexo-voice-{}.wav", uuid::Uuid::new_v4().simple()));
        let (setup, file_, flag_) = (setup.clone(), file.clone(), flag.clone());
        let worker = std::thread::spawn(move || {
            let done = work(&setup, &file_, &flag_, &tx);
            let _ = tx.send(Said::Done(done));
        });
        Voice { stage: Stage::Opening, since: now, said, flag, shown: 0, file, worker }
    }

    /// The next thing the worker says.
    pub async fn next(&mut self) -> Said {
        self.said.recv().await.unwrap_or_else(|| Said::Done(Err("/voice stopped unexpectedly".into())))
    }

    /// What the worker has said already, if anything (tests, which have no run loop).
    pub fn try_next(&mut self) -> Option<Said> {
        self.said.try_recv().ok()
    }

    /// What the status bar says: the stage and how long it has taken.
    pub fn label(&self, now: Instant) -> String {
        let what = match self.stage {
            Stage::Opening => "● opening mic",
            Stage::Recording => "● recording",
            Stage::Writing => "transcribing",
        };
        let s = now.saturating_duration_since(self.since).as_secs();
        format!("{what} {}:{:02}", s / 60, s % 60)
    }

    /// Whether the second shown has changed since the last call.
    pub fn clock_moved(&mut self, now: Instant) -> bool {
        let s = now.saturating_duration_since(self.since).as_secs();
        std::mem::replace(&mut self.shown, s) != s
    }

    /// Ends the recording; its text follows.
    pub fn stop(&mut self, now: Instant) {
        let _ = self.flag.compare_exchange(GO, STOP, Ordering::SeqCst, Ordering::SeqCst);
        (self.stage, self.since) = (Stage::Writing, now);
    }

    /// Discards it and waits, a moment at most, until its programs are gone: for the end of nexo.
    pub fn close(self) {
        self.flag.store(DISCARD, Ordering::SeqCst);
        let until = Instant::now() + GRACE;
        while !self.worker.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.flag.store(DISCARD, Ordering::SeqCst);
        // the worker removes it too; here as well, for a nexo that ends before the worker has looked
        let _ = std::fs::remove_file(&self.file);
    }
}

/// The recording's file: only this user reads it, and it goes when the worker is done with it, however it ends.
struct Audio {
    path: PathBuf,
    file: File,
}

impl Audio {
    fn create(path: &Path) -> std::io::Result<Audio> {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        Ok(Audio { path: path.to_path_buf(), file: o.open(path)? })
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Removes the recordings that a killed nexo left in `dir`.
fn sweep(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let ours = name.to_str().is_some_and(|n| n.starts_with("nexo-voice-") && n.ends_with(".wav"));
        let age = || e.metadata().ok()?.modified().ok()?.elapsed().ok();
        if ours && age().is_some_and(|a| a > STALE) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

type Tell = tokio::sync::mpsc::UnboundedSender<Said>;

fn work(setup: &Setup, file: &Path, flag: &AtomicU8, tell: &Tell) -> Result<String, String> {
    let ready = setup.ready()?;
    sweep(&setup.dir);
    let audio = Audio::create(file).map_err(|e| format!("/voice could not keep the recording: {e}"))?;
    record(&ready.recorders, setup, &audio.file, flag, tell)?;
    if flag.load(Ordering::SeqCst) == DISCARD {
        return Err("/voice was discarded".into());
    }
    let _ = tell.send(Said::Writing);
    write(&ready.writer, &audio.path, flag)
}

/// Records with the first recorder that gives sound.
fn record(
    recorders: &[(&Recorder, PathBuf)],
    setup: &Setup,
    file: &File,
    flag: &AtomicU8,
    tell: &Tell,
) -> Result<(), String> {
    let mut why = String::new();
    for (r, program) in recorders {
        let (heard, said) = listen(Command::new(program).args(r.args), setup, file, flag, tell)
            .unwrap_or_else(|e| (None, format!("cannot start: {e}")));
        match heard {
            Some(peak) if peak <= MUTED => {
                return Err("/voice heard only silence: check that the microphone is on and not muted".into())
            }
            Some(_) => return Ok(()),
            None if flag.load(Ordering::SeqCst) != GO => {
                return Err("/voice was stopped before any sound came from the microphone".into())
            }
            None => why = format!("{}: {said}", r.program),
        }
    }
    Err(format!("/voice could not record from the microphone\n{why}"))
}

/// Runs one recorder until the flag, the limit or its own end. The loudest sample, None when no sound came; and
/// what the recorder complained of.
fn listen(
    command: &mut Command,
    setup: &Setup,
    file: &File,
    flag: &AtomicU8,
    tell: &Tell,
) -> std::io::Result<(Option<u16>, String)> {
    let mut child = spawn(command)?;
    let complaint = aside(child.stderr.take());
    let sounding = Arc::new(AtomicBool::new(false));
    let (tx, copied) = mpsc::channel();
    {
        let mut out = child.stdout.take().expect("piped");
        let (mut file, tell, sounding) = (file.try_clone()?, tell.clone(), sounding.clone());
        let most = setup.longest.as_millis() as u64 * u64::from(RATE) * 2 / 1000;
        std::thread::spawn(move || {
            let first = || {
                sounding.store(true, Ordering::SeqCst);
                let _ = tell.send(Said::Recording);
            };
            let _ = tx.send(copy_wav(&mut out, &mut file, most, first));
        });
    }
    let begun = Instant::now();
    let mut asked: Option<Instant> = None;
    let mut end = None;
    loop {
        match copied.recv_timeout(POLL) {
            Ok(e) => {
                end = Some(e);
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match (flag.load(Ordering::SeqCst), asked) {
            (GO, _) if !sounding.load(Ordering::SeqCst) && begun.elapsed() >= setup.open_wait => break,
            (GO, _) => {}
            // asked first, so that it hands over the sound it still holds
            (STOP, None) => {
                ask_to_end(&mut child);
                asked = Some(Instant::now());
            }
            (STOP, Some(t)) if t.elapsed() < GRACE => {}
            _ => break,
        }
    }
    kill_tree(&mut child);
    // killed, its pipe is closed and the copy ends
    let end = end.or_else(|| copied.recv_timeout(GRACE).ok()).unwrap_or(Ok(None))?;
    let said = complaint.recv_timeout(GRACE).unwrap_or_default();
    Ok((end, reason(&said).unwrap_or_else(|| "no sound came".into())))
}

/// Copies raw samples from `from` into `file` as a WAV of at most `most` bytes. The loudest sample, None for none.
fn copy_wav(from: &mut impl Read, file: &mut File, most: u64, first: impl FnOnce()) -> std::io::Result<Option<u16>> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&wav_header(0))?;
    let (mut size, mut peak, mut low, mut first) = (0u64, 0u16, None, Some(first));
    let mut buf = [0u8; 4096];
    while size < most {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if let Some(f) = first.take() {
            f();
        }
        file.write_all(&buf[..n])?;
        size += n as u64;
        for &b in &buf[..n] {
            match low.take() {
                Some(l) => peak = peak.max(i16::from_le_bytes([l, b]).unsigned_abs()),
                None => low = Some(b),
            }
        }
    }
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&wav_header((size & !1) as u32))?;
    Ok((size >= 2).then_some(peak))
}

/// The header of a 16-bit mono WAV with `size` bytes of samples.
fn wav_header(size: u32) -> [u8; 44] {
    let mut h = [0; 44];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + size).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    // PCM, one channel
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..].copy_from_slice(&size.to_le_bytes());
    h
}

/// Runs the transcriber on `file`: what it printed, on one line.
fn write(writer: &Writer, file: &Path, flag: &AtomicU8) -> Result<String, String> {
    let name = writer.name();
    let mut child = spawn(&mut writer.command(file)).map_err(|e| format!("/voice: {name} cannot start: {e}"))?;
    let (text, complaint) = (aside(child.stdout.take()), aside(child.stderr.take()));
    let until = Instant::now() + WRITE_WAIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if flag.load(Ordering::SeqCst) != DISCARD && Instant::now() < until => std::thread::sleep(POLL),
            _ => {
                kill_tree(&mut child);
                return Err(format!("/voice: {name} did not finish"));
            }
        }
    };
    if !status.success() {
        let said = complaint.recv_timeout(GRACE).unwrap_or_default();
        return Err(format!("/voice: {name} failed\n{}", reason(&said).unwrap_or_else(|| status.to_string())));
    }
    Ok(spoken(&text.recv_timeout(GRACE).unwrap_or_default()))
}

/// The words of a transcription: one line, without whisper's mark for silence.
fn spoken(text: &str) -> String {
    text.split_whitespace().filter(|w| *w != "[BLANK_AUDIO]").collect::<Vec<_>>().join(" ")
}

/// The line of a program's complaint that says most: the first that names an error, else the last.
fn reason(complaint: &str) -> Option<String> {
    let mut lines = complaint.lines().map(str::trim).filter(|l| !l.is_empty());
    let line = lines.clone().find(|l| l.to_ascii_lowercase().contains("error")).or_else(|| lines.next_back())?;
    Some(line.chars().take(200).collect())
}

/// Starts a child with no input, its output and errors in pipes, and its own process group to end it whole.
fn spawn(command: &mut Command) -> std::io::Result<Child> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    command.spawn()
}

/// Asks a recorder to finish. Windows has no such request for a program without a window: it is ended.
fn ask_to_end(child: &mut Child) {
    #[cfg(unix)]
    // SAFETY: a plain signal to the process group the recorder leads; it has not been waited for, so its id is its own.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = child.kill();
}

/// Reads a pipe to its end on a thread, so that a full one never holds the child. Keeps the first 256 KB.
fn aside(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let _ = (&mut pipe).take(256 * 1024).read_to_end(&mut kept);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            let _ = tx.send(String::from_utf8_lossy(&kept).into_owned());
        });
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_a_wav_cut_at_the_limit_with_its_loudest_sample_known() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("a.wav");
        let samples: Vec<u8> = [0i16, 5, -900, 7, 8000, 1].iter().flat_map(|s| s.to_le_bytes()).collect();
        // one byte a read: a sample cut between two reads still counts
        struct Slow<'a>(&'a [u8]);
        impl Read for Slow<'_> {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.len().min(1);
                b[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let mut file = File::create(&path).unwrap();
        let mut begun = 0;
        assert_eq!(copy_wav(&mut Slow(&samples), &mut file, 8, || begun += 1).unwrap(), Some(900));
        assert_eq!(begun, 1);
        let got = std::fs::read(&path).unwrap();
        assert_eq!(&got[..44], &wav_header(8));
        assert_eq!(&got[44..], &samples[..8], "cut at the limit");
        assert_eq!((&got[..4], &got[8..16], &got[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
        assert_eq!(u32::from_le_bytes(got[24..28].try_into().unwrap()), 16_000);
        assert_eq!(copy_wav(&mut Slow(&[]), &mut file, 8, || panic!("no sound came")).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_discarded_recording_is_not_transcribed() {
        let d = tempfile::tempdir().unwrap();
        let program = d.path().join(RECORDERS[0].program);
        let talk = "#!/bin/sh\nPATH=/usr/bin:/bin\nwhile printf 0123456789abcdef; do sleep 0.01; done\n";
        std::fs::write(&program, talk).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let mut setup = Setup::new(VoiceConfig { model: None, command: Some("true".into()) });
        (setup.path, setup.dir) = (d.path().into(), d.path().into());
        let mut v = Voice::start(&setup, Instant::now());
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < end, "the worker never ended");
            match v.try_next() {
                Some(Said::Recording) => v.flag.store(DISCARD, Ordering::SeqCst),
                Some(Said::Writing) => panic!("the transcriber was started"),
                Some(Said::Done(done)) => {
                    assert_eq!(done, Err("/voice was discarded".to_string()));
                    break;
                }
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    }

    #[test]
    fn a_transcription_is_one_line_without_the_mark_of_silence() {
        assert_eq!(spoken("\n Fix the test,\n then run it. \n"), "Fix the test, then run it.");
        assert_eq!(spoken("\n [BLANK_AUDIO]\n"), "");
    }

    #[test]
    fn the_reason_is_the_line_with_the_error_not_the_usage_after_it() {
        let whisper = "read_audio_data: trying\nerror: model file not found 'x'\n\nusage: whisper-cli\n  -h help\n";
        assert_eq!(reason(whisper).as_deref(), Some("error: model file not found 'x'"));
        assert_eq!(reason("a\nlast words\n\n").as_deref(), Some("last words"));
        assert_eq!(reason(" \n"), None);
    }

    #[test]
    fn a_recording_left_by_a_killed_nexo_goes_and_one_in_use_stays() {
        let d = tempfile::tempdir().unwrap();
        let [old, new, other] = ["nexo-voice-old.wav", "nexo-voice-new.wav", "song.wav"].map(|n| d.path().join(n));
        for f in [&old, &new, &other] {
            File::create(f).unwrap();
        }
        let past = std::time::SystemTime::now() - STALE * 2;
        for f in [&old, &other] {
            File::options().write(true).open(f).unwrap().set_modified(past).unwrap();
        }
        sweep(d.path());
        assert_eq!((old.exists(), new.exists(), other.exists()), (false, true, true));
    }
}
