//! The command line of a replay run (the bank has its own, in `bank.rs`).

/// What `replay FILE [options]` asked for.
pub(super) struct Opts {
    pub path: String,
    pub spec: String,
    pub every: usize,
    pub quiet: bool,
    pub census: bool,
    pub no_oracle: bool,
    pub window: u64,
    pub save: Option<(usize, String)>,
    pub life: f64,
    pub gap: Option<f64>,
    pub pause: Option<(usize, f64)>,
}

/// Reads the options; prints the usage and exits with 2 when no file is named.
pub(super) fn parse_args(args: &[String]) -> Opts {
    let mut path = None;
    let mut spec = String::new();
    let mut every = 1usize;
    let mut quiet = false;
    let mut census = false;
    let mut no_oracle = false;
    let mut window = 0u64;
    let mut save: Option<(usize, String)> = None;
    let (mut life, mut gap, mut pause): (f64, Option<f64>, Option<(usize, f64)>) = (0.0, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--spec" => spec = it.next().cloned().unwrap_or_default(),
            "--every" => every = it.next().and_then(|n| n.parse().ok()).unwrap_or(1).max(1),
            "--quiet" => quiet = true,
            "--census" => census = true,
            "--no-oracle" => no_oracle = true,
            "--window" => window = it.next().and_then(|n| n.parse().ok()).unwrap_or(0),
            "--save" => {
                let n = it.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                save = it.next().map(|f| (n, f.clone()));
            }
            "--life" => life = it.next().and_then(|n| n.parse().ok()).unwrap_or(0.0),
            "--gap" => gap = it.next().and_then(|n| n.parse().ok()),
            "--pause" => {
                pause = it
                    .next()
                    .and_then(|p| p.split_once(':'))
                    .and_then(|(n, s)| Some((n.parse::<usize>().ok()?.max(1), s.parse().ok()?)))
            }
            _ => path = Some(a.clone()),
        }
    }
    let Some(path) = path else {
        eprintln!("usage: replay FILE.jsonl [--spec SPEC] [--every N] [--quiet] [--census] [--no-oracle] [--window N] [--save N FILE] [--life S] [--gap S] [--pause N:S]");
        std::process::exit(2);
    };
    Opts { path, spec, every, quiet, census, no_oracle, window, save, life, gap, pause }
}
