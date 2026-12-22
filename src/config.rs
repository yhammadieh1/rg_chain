use serde::Deserialize;
use std::fs;
use std::path::Path;

/// Top-level declarative rule file (TOML).
#[derive(Debug, Clone, Deserialize)]
pub struct RuleFile {
    pub name: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub description: Option<String>,
    #[serde(default)]
    pub window: WindowConfig,
    #[serde(default)]
    pub seed: SeedConfig,
    #[serde(default)]
    pub extract: Vec<ExtractRule>,
}

/// Optional timestamp extraction & multi-line record settings.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WindowConfig {
    /// Regex whose first capture group (or full match) extracts the timestamp string.
    #[serde(default)]
    pub timestamp_regex: Option<String>,
    /// Supported formats: "YYYY-MM-DD HH:MM:SS" (default) or "DD.MM.YYYY HH:MM:SS".
    #[serde(default)]
    pub timestamp_format: Option<String>,
    /// Group continuation lines (stack traces, SMPP PDUs, JSON payloads) into the
    /// same logical trace record so matching, extraction, and output operate per record.
    #[serde(default)]
    pub multiline: bool,
    /// Optional regex marking the start of a new multi-line record.
    /// Defaults to `timestamp_regex` when `multiline = true` and this is omitted.
    #[serde(default)]
    pub record_start: Option<String>,
}

/// Initial seed search configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct SeedConfig {
    /// Use fast SIMD literal search (memchr) instead of regex when true.
    #[serde(default = "default_true")]
    pub literal: bool,
}

impl Default for SeedConfig {
    fn default() -> Self {
        Self { literal: true }
    }
}

/// How extracted tokens are re-searched against logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleScope {
    /// Re-search across the entire time window transitively (fixed-point rounds).
    Global,
    /// Track only within a bounded [before, after] time window around seed hits.
    Window,
}

impl Default for RuleScope {
    fn default() -> Self {
        Self::Global
    }
}

/// Single extraction + follow rule applied only to matched lines.
#[derive(Debug, Clone, Deserialize)]
pub struct ExtractRule {
    pub name: String,
    /// Regex with capture group 1 containing the token to extract.
    pub regex: String,
    #[serde(default)]
    pub scope: RuleScope,
    /// Maximum transitive expansion rounds for `global` rules.
    #[serde(default = "default_max_rounds")]
    pub max_rounds: usize,
    /// Match extracted tokens as fast SIMD literals in Aho-Corasick when true.
    #[serde(default = "default_true")]
    pub literal: bool,
    /// Look-back window for `window` rules (e.g. "2s", "500ms", "1m").
    #[serde(default)]
    pub before: Option<String>,
    /// Look-forward window for `window` rules (e.g. "2s", "500ms", "1m").
    #[serde(default)]
    pub after: Option<String>,
    /// Stop tracking a `window` token when a line matches this regex.
    #[serde(default)]
    pub stop_when: Option<String>,
    /// Optional regex template containing `{token}` for safer re-matching
    /// (e.g. `Obj ID\s*=\s*{token}\b`). Escapes regex metacharacters in `{token}`.
    #[serde(default)]
    pub match_template: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_max_rounds() -> usize {
    3
}

/// Load and validate a TOML rule file from disk.
pub fn load_rule_file(path: &Path) -> Result<RuleFile, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read rule file '{}': {}", path.display(), e))?;
    let rule: RuleFile = toml::from_str(&text)
        .map_err(|e| format!("failed to parse TOML rule file '{}': {}", path.display(), e))?;
    Ok(rule)
}

/// Build an ad-hoc RuleFile from CLI flags when no --rule file is passed.
pub fn build_adhoc_rule(
    literal_seed: bool,
    extract_patterns: &[String],
    window: Option<&str>,
    stop_when: Option<&str>,
    max_rounds: usize,
    timestamp_regex: Option<&str>,
    timestamp_format: Option<&str>,
    multiline: bool,
    record_start: Option<&str>,
) -> Result<RuleFile, String> {
    let scope = if window.is_some() {
        RuleScope::Window
    } else {
        RuleScope::Global
    };

    let mut extract = Vec::with_capacity(extract_patterns.len());
    for (idx, pat) in extract_patterns.iter().enumerate() {
        extract.push(ExtractRule {
            name: format!("extract_{}", idx + 1),
            regex: pat.clone(),
            scope,
            max_rounds,
            literal: true,
            before: window.map(|s| s.to_string()),
            after: window.map(|s| s.to_string()),
            stop_when: stop_when.map(|s| s.to_string()),
            match_template: None,
        });
    }

    Ok(RuleFile {
        name: "adhoc".to_string(),
        description: None,
        window: WindowConfig {
            timestamp_regex: timestamp_regex.map(|s| s.to_string()),
            timestamp_format: timestamp_format.map(|s| s.to_string()),
            multiline: multiline || record_start.is_some(),
            record_start: record_start.map(|s| s.to_string()),
        },
        seed: SeedConfig {
            literal: literal_seed,
        },
        extract,
    })
}

/// Parse a simple duration string such as "2s", "15s", "1m", "500ms", or bare seconds "2".
/// Returns duration in seconds (sub-second values are rounded up to at least 1s for
/// second-resolution log timestamps).
pub fn parse_duration_secs(raw: &str) -> Result<i64, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty duration string".to_string());
    }
    if let Some(val) = s.strip_suffix("ms") {
        let ms: i64 = val
            .trim()
            .parse()
            .map_err(|_| format!("invalid millisecond duration '{}'", raw))?;
        return Ok(((ms + 999) / 1000).max(0));
    }
    if let Some(val) = s.strip_suffix('s') {
        return val
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid second duration '{}'", raw));
    }
    if let Some(val) = s.strip_suffix('m') {
        let mins: i64 = val
            .trim()
            .parse()
            .map_err(|_| format!("invalid minute duration '{}'", raw))?;
        return Ok(mins * 60);
    }
    if let Some(val) = s.strip_suffix('h') {
        let hrs: i64 = val
            .trim()
            .parse()
            .map_err(|_| format!("invalid hour duration '{}'", raw))?;
        return Ok(hrs * 3600);
    }
    s.parse::<i64>()
        .map_err(|_| format!("invalid duration '{}' (use e.g. 2s, 1m, 500ms)", raw))
}

/// Supported timestamp formats for converting log timestamps to comparable epoch seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampFormat {
    Iso,  // YYYY-MM-DD HH:MM:SS (also accepts 'T' separator)
    Dmy,  // DD.MM.YYYY HH:MM:SS
}

impl TimestampFormat {
    pub fn from_opt(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_uppercase()) {
            Some(ref v) if v == "DD.MM.YYYY HH:MM:SS" || v == "DMY" => Self::Dmy,
            _ => Self::Iso,
        }
    }

    /// Parse a timestamp byte slice into Unix-like monotonic epoch seconds (UTC).
    /// Returns None if the format does not match.
    pub fn parse_epoch_secs(self, bytes: &[u8]) -> Option<i64> {
        let s = std::str::from_utf8(bytes).ok()?.trim();
        if s.len() < 19 {
            return None;
        }
        let b = s.as_bytes();
        let (year, month, day) = match self {
            Self::Iso => {
                if b[4] != b'-' || b[7] != b'-' || (b[10] != b' ' && b[10] != b'T') {
                    return None;
                }
                let y = parse_digits(&s[0..4])?;
                let m = parse_digits(&s[5..7])?;
                let d = parse_digits(&s[8..10])?;
                (y, m, d)
            }
            Self::Dmy => {
                if b[2] != b'.' || b[5] != b'.' || b[10] != b' ' {
                    return None;
                }
                let d = parse_digits(&s[0..2])?;
                let m = parse_digits(&s[3..5])?;
                let y = parse_digits(&s[6..10])?;
                (y, m, d)
            }
        };
        if b[13] != b':' || b[16] != b':' {
            return None;
        }
        let hour = parse_digits(&s[11..13])?;
        let min = parse_digits(&s[14..16])?;
        let sec = parse_digits(&s[17..19])?;

        let days = days_from_civil(year, month, day);
        Some(days * 86_400 + hour * 3_600 + min * 60 + sec)
    }
}

fn parse_digits(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

/// Howard Hinnant's civil-from-days inverse: converts YYYY-MM-DD to days since 1970-01-01.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
