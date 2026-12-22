mod config;
mod engine;
mod io;

use clap::Parser;
use config::{build_adhoc_rule, load_rule_file, TimestampFormat};
use engine::{run, RunOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

/// Full troff man page embedded directly in the binary for `rg-chain --man`.
const MAN_PAGE: &str = include_str!("../man/rg-chain.1");

/// Fast, rule-driven transitive log correlation tool built on ripgrep's core crates.
///
/// Matches seed patterns (literal SIMD or regex), extracts linked identifiers
/// (CallID, smppId, Obj ID, trace_id, worker threads, ...) only from matched lines,
/// and re-searches them either globally across the time window (fixed-point rounds)
/// or inside a bounded sliding time window (ring buffer with stop_when).
///
/// Plain files and .gz archives are read strictly read-only in pure Rust.
#[derive(Parser, Debug)]
#[command(
    name = "rg-chain",
    version,
    about = "Fast, rule-driven transitive log correlation built on ripgrep's core crates",
    long_about = None,
    after_help = "EXAMPLES:\n  \
      # Run with a TOML rule file on compressed traces\n  \
      rg-chain --rule rules/telecom-binary.toml --seed 123456789012 \\\n    \
        --from \"2026-12-20 12:04:00\" --to \"2026-12-20 12:06:00\" trace*.log.gz\n\n  \
      # Quick ad-hoc MSISDN -> Obj ID bounded window correlation\n  \
      rg-chain --seed 123456789012 --extract 'Obj ID\\s*=\\s*(\\d+)' \\\n    \
        --window 2s --stop-when 'St:\\s*0\\s+NUL' trace*.log.gz\n\n  \
      # View the embedded man page (Linux)\n  \
      rg-chain --man | man -l -"
)]
struct Cli {
    /// Path to a TOML correlation rule file (overrides ad-hoc flags)
    #[arg(short = 'r', long = "rule", value_name = "FILE")]
    rule: Option<PathBuf>,

    /// Initial seed pattern to search for (repeatable)
    #[arg(short = 's', long = "seed", value_name = "PATTERN")]
    seeds: Vec<String>,

    /// Interpret --seed values as regular expressions instead of SIMD literals
    #[arg(short = 'E', long = "seed-regex")]
    seed_regex: bool,

    /// Ad-hoc extraction regex with capture group 1 (repeatable; ignored with --rule)
    #[arg(short = 'e', long = "extract", value_name = "REGEX")]
    extract: Vec<String>,

    /// Bounded look-back/look-forward window for ad-hoc --extract (e.g. 2s, 1m)
    #[arg(short = 'w', long = "window", value_name = "DUR")]
    window: Option<String>,

    /// Stop tracking ad-hoc windowed tokens when a line matches this regex
    #[arg(long = "stop-when", value_name = "REGEX")]
    stop_when: Option<String>,

    /// Maximum transitive expansion rounds for ad-hoc global rules
    #[arg(long = "max-rounds", default_value_t = 3, value_name = "N")]
    max_rounds: usize,

    /// Start timestamp inclusive (e.g. "2026-12-20 12:04:00" or "20.12.2026 12:04:00")
    #[arg(long = "from", value_name = "TIMESTAMP")]
    from: Option<String>,

    /// End timestamp inclusive (e.g. "2026-12-20 12:06:00" or "20.12.2026 12:06:00")
    #[arg(long = "to", value_name = "TIMESTAMP")]
    to: Option<String>,

    /// Optional timestamp regex for ad-hoc mode (group 1 = timestamp)
    #[arg(long = "ts-regex", value_name = "REGEX")]
    ts_regex: Option<String>,

    /// Timestamp format for --from/--to & windows: "YYYY-MM-DD HH:MM:SS" or "DD.MM.YYYY HH:MM:SS"
    #[arg(long = "ts-format", value_name = "FMT")]
    ts_format: Option<String>,

    /// Treat multi-line trace blocks (e.g. SMPP PDUs, stack traces) as a single record
    /// bounded by --record-start or [window].timestamp_regex
    #[arg(short = 'M', long = "multiline")]
    multiline: bool,

    /// Regex marking the start of a new multi-line trace record (implies --multiline)
    #[arg(long = "record-start", value_name = "REGEX")]
    record_start: Option<String>,

    /// Write matched lines (deduplicated, original order) to a file instead of stdout
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    output: Option<PathBuf>,

    /// Print the embedded troff man page to stdout (pipe to `man -l -`)
    #[arg(long = "man")]
    man: bool,

    /// Input log files (plain text or .gz, read strictly read-only)
    #[arg(value_name = "FILES")]
    files: Vec<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if cli.man {
        if let Err(e) = std::io::stdout().write_all(MAN_PAGE.as_bytes()) {
            if e.kind() != std::io::ErrorKind::BrokenPipe {
                eprintln!("rg-chain: {}", e);
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }

    let rule_file = match cli.rule {
        Some(ref path) => match load_rule_file(path) {
            Ok(rf) => rf,
            Err(e) => {
                eprintln!("rg-chain: {}", e);
                return ExitCode::FAILURE;
            }
        },
        None => match build_adhoc_rule(
            !cli.seed_regex,
            &cli.extract,
            cli.window.as_deref(),
            cli.stop_when.as_deref(),
            cli.max_rounds,
            cli.ts_regex.as_deref(),
            cli.ts_format.as_deref(),
            cli.multiline,
            cli.record_start.as_deref(),
        ) {
            Ok(rf) => rf,
            Err(e) => {
                eprintln!("rg-chain: {}", e);
                return ExitCode::FAILURE;
            }
        },
    };

    let ts_fmt = TimestampFormat::from_opt(
        cli.ts_format
            .as_deref()
            .or(rule_file.window.timestamp_format.as_deref()),
    );

    let from_epoch = match cli.from.as_deref() {
        Some(s) => match ts_fmt.parse_epoch_secs(s.as_bytes()) {
            Some(v) => Some(v),
            None => {
                eprintln!("rg-chain: invalid --from timestamp '{}'", s);
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };
    let to_epoch = match cli.to.as_deref() {
        Some(s) => match ts_fmt.parse_epoch_secs(s.as_bytes()) {
            Some(v) => Some(v),
            None => {
                eprintln!("rg-chain: invalid --to timestamp '{}'", s);
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let opts = RunOptions {
        files: cli.files,
        seeds: cli.seeds,
        from_epoch,
        to_epoch,
        output: cli.output,
        multiline: cli.multiline,
        record_start: cli.record_start,
    };

    if let Err(e) = run(&rule_file, &opts) {
        eprintln!("rg-chain: {}", e);
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
