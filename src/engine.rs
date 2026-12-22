use crate::config::{parse_duration_secs, ExtractRule, RuleFile, RuleScope, TimestampFormat};
use crate::io::for_each_record;
use aho_corasick::AhoCorasick;
use memchr::memmem;
use regex::bytes::Regex;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{self, Write};
use std::path::PathBuf;

/// Maximum lines retained in a sliding ring buffer when timestamps are unavailable.
const FALLBACK_RING_LINES: usize = 50_000;

/// Options passed into the correlation engine from the CLI.
pub struct RunOptions {
    pub files: Vec<PathBuf>,
    pub seeds: Vec<String>,
    pub from_epoch: Option<i64>,
    pub to_epoch: Option<i64>,
    pub output: Option<PathBuf>,
    pub multiline: bool,
    pub record_start: Option<String>,
}

/// Compiled timestamp parser (optional).
struct TimestampExtractor {
    regex: Option<Regex>,
    format: TimestampFormat,
}

impl TimestampExtractor {
    fn new(rule: &RuleFile) -> Result<Self, String> {
        let format = TimestampFormat::from_opt(rule.window.timestamp_format.as_deref());
        let regex = match rule.window.timestamp_regex.as_deref() {
            Some(pat) => {
                let re = Regex::new(pat)
                    .map_err(|e| format!("invalid timestamp_regex '{}': {}", pat, e))?;
                Some(re)
            }
            None => None,
        };
        Ok(Self { regex, format })
    }

    /// Extract epoch seconds from a line if possible.
    fn extract(&self, line: &[u8]) -> Option<i64> {
        if let Some(ref re) = self.regex {
            let caps = re.captures(line)?;
            let m = caps.get(1).or_else(|| caps.get(0))?;
            self.format.parse_epoch_secs(m.as_bytes())
        } else {
            // Fast fallback: try parsing the leading 19 bytes directly.
            self.format.parse_epoch_secs(line)
        }
    }

    fn in_range(&self, ts: Option<i64>, from: Option<i64>, to: Option<i64>) -> bool {
        if from.is_none() && to.is_none() {
            return true;
        }
        match ts {
            Some(t) => {
                if let Some(f) = from {
                    if t < f {
                        return false;
                    }
                }
                if let Some(end) = to {
                    if t > end {
                        return false;
                    }
                }
                true
            }
            // Keep continuation lines (e.g. stack traces / multi-line payloads) inside window
            None => true,
        }
    }
}

/// Compiled seed matcher: SIMD literal finders or regexes.
enum SeedMatcher {
    Literals(Vec<memmem::Finder<'static>>),
    Regexes(Vec<Regex>),
}

impl SeedMatcher {
    fn build(seeds: &[String], literal: bool) -> Result<Self, String> {
        if literal {
            let finders = seeds
                .iter()
                .map(|s| memmem::Finder::new(s.as_bytes()).into_owned())
                .collect();
            Ok(Self::Literals(finders))
        } else {
            let mut regexes = Vec::with_capacity(seeds.len());
            for s in seeds {
                let re =
                    Regex::new(s).map_err(|e| format!("invalid seed regex '{}': {}", s, e))?;
                regexes.push(re);
            }
            Ok(Self::Regexes(regexes))
        }
    }

    fn is_match(&self, line: &[u8]) -> bool {
        match self {
            Self::Literals(finders) => finders.iter().any(|f| f.find(line).is_some()),
            Self::Regexes(regexes) => regexes.iter().any(|r| r.is_match(line)),
        }
    }
}

/// Compiled extract rule ready for high-speed scanning.
struct CompiledRule {
    name: String,
    regex: Regex,
    scope: RuleScope,
    max_rounds: usize,
    literal: bool,
    before_secs: i64,
    after_secs: i64,
    stop_when: Option<Regex>,
    match_template: Option<String>,
}

impl CompiledRule {
    fn compile(rule: &ExtractRule) -> Result<Self, String> {
        let regex = Regex::new(&rule.regex)
            .map_err(|e| format!("invalid extract regex for '{}': {}", rule.name, e))?;
        let before_secs = match rule.before.as_deref() {
            Some(s) => parse_duration_secs(s)?,
            None => 0,
        };
        let after_secs = match rule.after.as_deref() {
            Some(s) => parse_duration_secs(s)?,
            None => 0,
        };
        let stop_when = match rule.stop_when.as_deref() {
            Some(pat) => Some(
                Regex::new(pat)
                    .map_err(|e| format!("invalid stop_when regex for '{}': {}", rule.name, e))?,
            ),
            None => None,
        };
        Ok(Self {
            name: rule.name.clone(),
            regex,
            scope: rule.scope,
            max_rounds: rule.max_rounds,
            literal: rule.literal,
            before_secs,
            after_secs,
            stop_when,
            match_template: rule.match_template.clone(),
        })
    }

    /// Build a matcher for a concrete extracted token (used by `window` rules).
    fn compile_token_matcher(&self, token: &str) -> Result<TokenMatcher, String> {
        if let Some(ref tmpl) = self.match_template {
            let escaped = regex::escape(token);
            let pat = tmpl.replace("{token}", &escaped);
            let re = Regex::new(&pat).map_err(|e| {
                format!(
                    "invalid match_template '{}' for rule '{}': {}",
                    tmpl, self.name, e
                )
            })?;
            Ok(TokenMatcher::Regex(re))
        } else if self.literal {
            Ok(TokenMatcher::Literal(
                memmem::Finder::new(token.as_bytes()).into_owned(),
            ))
        } else {
            let re = Regex::new(token).map_err(|e| {
                format!("invalid token regex '{}' for rule '{}': {}", token, self.name, e)
            })?;
            Ok(TokenMatcher::Regex(re))
        }
    }

    /// Extract capture group 1 (or full match) from a matched line.
    fn extract_tokens(&self, line: &[u8], out: &mut Vec<String>) {
        for caps in self.regex.captures_iter(line) {
            if let Some(m) = caps.get(1).or_else(|| caps.get(0)) {
                let tok = String::from_utf8_lossy(m.as_bytes()).into_owned();
                if !tok.is_empty() {
                    out.push(tok);
                }
            }
        }
    }
}

enum TokenMatcher {
    Literal(memmem::Finder<'static>),
    Regex(Regex),
}

impl TokenMatcher {
    fn is_match(&self, line: &[u8]) -> bool {
        match self {
            Self::Literal(f) => f.find(line).is_some(),
            Self::Regex(r) => r.is_match(line),
        }
    }
}

/// Active window token being tracked forward inside a single file.
struct ActiveToken {
    rule_idx: usize,
    matcher: TokenMatcher,
    expires_at: Option<i64>,
    remaining_lines: usize,
}

/// Buffered line stored inside the bounded sliding ring buffer.
struct RingLine {
    line_no: u64,
    ts: Option<i64>,
    bytes: Vec<u8>,
}

/// Run the full correlation pipeline:
///   1. Round 0 (seed): SIMD/regex scan across all files within [from, to].
///   2. Rounds 1..max_rounds (global): fixed-point Aho-Corasick expansion across all files.
///   3. Window enrichment (per file): bounded ring buffer (before/after + stop_when).
///   4. Emit matched lines in original file order (deduplicated per file).
pub fn run(rule_file: &RuleFile, opts: &RunOptions) -> Result<(), String> {
    if opts.seeds.is_empty() {
        return Err("at least one --seed value is required".to_string());
    }
    if opts.files.is_empty() {
        return Err("at least one input file is required".to_string());
    }

    let ts_ext = TimestampExtractor::new(rule_file)?;
    let seed_matcher = SeedMatcher::build(&opts.seeds, rule_file.seed.literal)?;

    // Compile optional multi-line record boundary regex.
    // CLI flags (--multiline / --record-start) override or enable the TOML [window] setting.
    let use_multiline = opts.multiline || opts.record_start.is_some() || rule_file.window.multiline;
    let record_start_re: Option<Regex> = if use_multiline {
        let pat = opts
            .record_start
            .as_deref()
            .or(rule_file.window.record_start.as_deref())
            .or(rule_file.window.timestamp_regex.as_deref())
            .ok_or_else(|| {
                "multiline mode requires --record-start, --ts-regex, or [window].timestamp_regex"
                    .to_string()
            })?;
        Some(
            Regex::new(pat)
                .map_err(|e| format!("invalid record_start regex '{}': {}", pat, e))?,
        )
    } else {
        None
    };

    let mut global_rules = Vec::new();
    let mut window_rules = Vec::new();
    for r in &rule_file.extract {
        let compiled = CompiledRule::compile(r)?;
        match compiled.scope {
            RuleScope::Global => global_rules.push(compiled),
            RuleScope::Window => window_rules.push(compiled),
        }
    }

    // Per-file deduplicated set of matched 1-based line numbers.
    let mut matched_per_file: Vec<BTreeSet<u64>> = vec![BTreeSet::new(); opts.files.len()];

    // Track all discovered global tokens to avoid redundant rounds.
    let mut seen_global: HashSet<String> = HashSet::new();
    let mut pending_global: HashSet<String> = HashSet::new();
    let mut tmp_tokens: Vec<String> = Vec::new();

    // --- Round 0: Seed scan ---
    for (file_idx, path) in opts.files.iter().enumerate() {
        for_each_record(path, record_start_re.as_ref(), |line_no, line| {
            let ts = ts_ext.extract(line);
            if !ts_ext.in_range(ts, opts.from_epoch, opts.to_epoch) {
                return Ok(true);
            }
            if seed_matcher.is_match(line) {
                matched_per_file[file_idx].insert(line_no);
                for gr in &global_rules {
                    tmp_tokens.clear();
                    gr.extract_tokens(line, &mut tmp_tokens);
                    for tok in tmp_tokens.drain(..) {
                        if seen_global.insert(tok.clone()) {
                            pending_global.insert(tok);
                        }
                    }
                }
            }
            Ok(true)
        })
        .map_err(|e| format!("error reading '{}': {}", path.display(), e))?;
    }

    // --- Rounds 1..max_rounds: Fixed-point global transitive expansion ---
    let max_rounds = global_rules
        .iter()
        .map(|r| r.max_rounds)
        .max()
        .unwrap_or(0);

    for _round in 1..=max_rounds {
        if pending_global.is_empty() {
            break;
        }
        let patterns: Vec<String> = pending_global.drain().collect();
        let ac = AhoCorasick::builder()
            .build(&patterns)
            .map_err(|e| format!("failed to build Aho-Corasick automaton: {}", e))?;

        let mut next_pending: HashSet<String> = HashSet::new();
        for (file_idx, path) in opts.files.iter().enumerate() {
            for_each_record(path, record_start_re.as_ref(), |line_no, line| {
                let ts = ts_ext.extract(line);
                if !ts_ext.in_range(ts, opts.from_epoch, opts.to_epoch) {
                    return Ok(true);
                }
                if matched_per_file[file_idx].contains(&line_no) {
                    return Ok(true);
                }
                if ac.is_match(line) {
                    matched_per_file[file_idx].insert(line_no);
                    for gr in &global_rules {
                        tmp_tokens.clear();
                        gr.extract_tokens(line, &mut tmp_tokens);
                        for tok in tmp_tokens.drain(..) {
                            if seen_global.insert(tok.clone()) {
                                next_pending.insert(tok);
                            }
                        }
                    }
                }
                Ok(true)
            })
            .map_err(|e| format!("error reading '{}': {}", path.display(), e))?;
        }
        pending_global = next_pending;
    }

    // --- Per-file bounded window enrichment (sliding ring buffer) ---
    if !window_rules.is_empty() {
        let max_before_secs = window_rules
            .iter()
            .map(|r| r.before_secs)
            .max()
            .unwrap_or(0);

        for (file_idx, path) in opts.files.iter().enumerate() {
            if matched_per_file[file_idx].is_empty() {
                continue;
            }
            enrich_file_window(
                path,
                record_start_re.as_ref(),
                &ts_ext,
                &window_rules,
                max_before_secs,
                opts.from_epoch,
                opts.to_epoch,
                &mut matched_per_file[file_idx],
            )?;
        }
    }

    // --- Final emit pass: original file order, deduplicated per file ---
    let mut writer: Box<dyn Write> = match opts.output {
        Some(ref out_path) => {
            let f = std::fs::File::create(out_path)
                .map_err(|e| format!("failed to create output '{}': {}", out_path.display(), e))?;
            Box::new(io::BufWriter::with_capacity(256 * 1024, f))
        }
        None => Box::new(io::BufWriter::with_capacity(256 * 1024, io::stdout().lock())),
    };

    for (file_idx, path) in opts.files.iter().enumerate() {
        let hits = &matched_per_file[file_idx];
        if hits.is_empty() {
            continue;
        }
        for_each_record(path, record_start_re.as_ref(), |line_no, line| {
            if hits.contains(&line_no) {
                writer.write_all(line)?;
                writer.write_all(b"\n")?;
            }
            Ok(true)
        })
        .map_err(|e| format!("error reading '{}': {}", path.display(), e))?;
    }
    writer
        .flush()
        .map_err(|e| format!("failed to flush output: {}", e))?;

    Ok(())
}

/// Single-pass per-file sliding ring buffer for bounded `window` rules.
/// Retroactively matches lines within `[t - before, t]` and tracks active tokens
/// forward until `t + after` or `stop_when`.
fn enrich_file_window(
    path: &PathBuf,
    record_start: Option<&Regex>,
    ts_ext: &TimestampExtractor,
    rules: &[CompiledRule],
    max_before_secs: i64,
    from_epoch: Option<i64>,
    to_epoch: Option<i64>,
    matched: &mut BTreeSet<u64>,
) -> Result<(), String> {
    let mut ring: VecDeque<RingLine> = VecDeque::new();
    let mut active: HashMap<(usize, String), ActiveToken> = HashMap::new();
    let mut tmp_tokens: Vec<String> = Vec::new();
    let mut to_remove: Vec<(usize, String)> = Vec::new();
    let mut extra_hits: Vec<u64> = Vec::new();

    for_each_record(path, record_start, |line_no, line| {
        let ts = ts_ext.extract(line);
        if !ts_ext.in_range(ts, from_epoch, to_epoch) {
            return Ok(true);
        }

        // 1. Check active forward-tracking tokens against the current line.
        to_remove.clear();
        for (key, state) in active.iter_mut() {
            if let (Some(exp), Some(now)) = (state.expires_at, ts) {
                if now > exp {
                    to_remove.push(key.clone());
                    continue;
                }
            } else if state.expires_at.is_none() {
                if state.remaining_lines == 0 {
                    to_remove.push(key.clone());
                    continue;
                }
                state.remaining_lines -= 1;
            }

            if state.matcher.is_match(line) {
                extra_hits.push(line_no);
                if let Some(ref stop_re) = rules[state.rule_idx].stop_when {
                    if stop_re.is_match(line) {
                        to_remove.push(key.clone());
                    }
                }
            }
        }
        for key in to_remove.drain(..) {
            active.remove(&key);
        }

        // 2. If this line was matched by seed or global rounds, extract window tokens.
        if matched.contains(&line_no) {
            for (rule_idx, rule) in rules.iter().enumerate() {
                tmp_tokens.clear();
                rule.extract_tokens(line, &mut tmp_tokens);
                for tok in tmp_tokens.drain(..) {
                    let matcher = match rule.compile_token_matcher(&tok) {
                        Ok(m) => m,
                        Err(_) => continue,
                    };

                    // Retroactive scan inside the ring buffer for [t - before, t].
                    if rule.before_secs > 0 {
                        for entry in ring.iter().rev() {
                            if let (Some(now), Some(prev)) = (ts, entry.ts) {
                                if now - prev > rule.before_secs {
                                    break;
                                }
                            }
                            if matcher.is_match(&entry.bytes) {
                                extra_hits.push(entry.line_no);
                            }
                        }
                    }

                    // Activate forward tracking for [t, t + after] unless this line already stops it.
                    let stopped_here = rule
                        .stop_when
                        .as_ref()
                        .map(|re| re.is_match(line))
                        .unwrap_or(false);
                    if !stopped_here && rule.after_secs > 0 {
                        let key = (rule_idx, tok);
                        let expires_at = ts.map(|now| now + rule.after_secs);
                        active.insert(
                            key,
                            ActiveToken {
                                rule_idx,
                                matcher,
                                expires_at,
                                remaining_lines: FALLBACK_RING_LINES,
                            },
                        );
                    }
                }
            }
        }

        // 3. Push current line into ring buffer and evict expired entries.
        if max_before_secs > 0 {
            ring.push_back(RingLine {
                line_no,
                ts,
                bytes: line.to_vec(),
            });
            if let Some(now) = ts {
                while let Some(front) = ring.front() {
                    if let Some(old_ts) = front.ts {
                        if now - old_ts > max_before_secs {
                            ring.pop_front();
                            continue;
                        }
                    }
                    break;
                }
            }
            while ring.len() > FALLBACK_RING_LINES {
                ring.pop_front();
            }
        }

        Ok(true)
    })
    .map_err(|e| format!("error reading '{}': {}", path.display(), e))?;

    for line_no in extra_hits {
        matched.insert(line_no);
    }
    Ok(())
}
